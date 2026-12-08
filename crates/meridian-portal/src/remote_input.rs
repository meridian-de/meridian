//! The input half of a remote desktop session: a session of the
//! compositor's input emulation, holding only what the user granted. An app
//! either takes connections to it for itself, or has its Notify calls sent
//! through one the portal keeps.

use std::{
    cell::RefCell,
    collections::VecDeque,
    io,
    os::fd::OwnedFd,
    rc::{Rc, Weak},
    time::Duration,
};

use futures_channel::oneshot;
use futures_util::StreamExt;
use meridian_eis::{DispatchError, Sender as EisSender, button_state, key_state};
use reis::{ei, event::DeviceCapability};

use crate::{
    protocols::eis::{
        meridian_eis_session_v1::{self, MeridianEisSessionV1},
        meridian_eis_v1::Capability,
    },
    session::{DEVICE_KEYBOARD, DEVICE_POINTER, DEVICE_TOUCHSCREEN},
    wayland::{Sink, Wayland},
};

/// How long a Notify call waits for a device it needs. Devices come one by
/// one, with nothing to say the last has, so a call is only given up on
/// once none has come for a while.
const DEVICE_WAIT: Duration = Duration::from_secs(1);
const DETENT: i32 = 120;
const NAME: &str = "xdg-desktop-portal-meridian";

/// What absolute positions of a stream go to.
pub struct Target {
    pub window: bool,
    /// A connector for a monitor, an identifier for a window.
    pub key: String,
    pub mapping_id: String,
}

/// An app's Notify call, with positions in the region of the stream they
/// are on.
#[derive(Debug, Clone)]
pub enum Notify {
    Motion {
        dx: f64,
        dy: f64,
    },
    MotionAbsolute {
        mapping: String,
        x: f64,
        y: f64,
    },
    Button {
        button: u32,
        pressed: bool,
    },
    Axis {
        dx: f64,
        dy: f64,
        finish: bool,
    },
    AxisDiscrete {
        vertical: bool,
        steps: i32,
    },
    Key {
        code: u32,
        pressed: bool,
    },
    Keysym {
        keysym: u32,
        pressed: bool,
    },
    TouchDown {
        mapping: String,
        slot: u32,
        x: f64,
        y: f64,
    },
    TouchMotion {
        mapping: String,
        slot: u32,
        x: f64,
        y: f64,
    },
    TouchUp {
        slot: u32,
    },
}

enum Sending {
    Unasked,
    Connecting,
    Up(Box<Emulator>),
    Failed,
}

struct Inner {
    wayland: Rc<Wayland>,
    session: MeridianEisSessionV1,
    connecting: VecDeque<oneshot::Sender<Option<OwnedFd>>>,
    sending: Sending,
    pending: VecDeque<Notify>,
    give_up: Option<meridian_loop::Source>,
    weak: Weak<RefCell<Inner>>,
}

pub struct RemoteInput {
    inner: Rc<RefCell<Inner>>,
    task: Option<meridian_loop::Task>,
}

impl RemoteInput {
    /// A session granted `devices`, the portal's device type mask, with
    /// absolute positions going to `targets`.
    pub fn new(wayland: &Rc<Wayland>, devices: u32, targets: &[Target]) -> Option<Self> {
        let manager = wayland.globals.eis.as_ref()?;
        let mut capabilities = Capability::empty();
        for (device, capability) in [
            (DEVICE_KEYBOARD, Capability::Keyboard),
            (DEVICE_POINTER, Capability::Pointer),
            (DEVICE_TOUCHSCREEN, Capability::Touchscreen),
        ] {
            if devices & device != 0 {
                capabilities |= capability;
            }
        }
        let (sink, mut heard) = Sink::channel();
        let session = manager.create_session(capabilities, &wayland.handle(), sink);
        for target in targets {
            if target.window {
                session.add_toplevel(target.key.clone(), target.mapping_id.clone());
            } else {
                session.add_output(target.key.clone(), target.mapping_id.clone());
            }
        }
        wayland.flush();
        let inner = Rc::new_cyclic(|weak| {
            RefCell::new(Inner {
                wayland: Rc::clone(wayland),
                session,
                connecting: VecDeque::new(),
                sending: Sending::Unasked,
                pending: VecDeque::new(),
                give_up: None,
                weak: weak.clone(),
            })
        });
        let hearing = Rc::downgrade(&inner);
        let task = meridian_loop::Task::start(async move {
            while let Some(event) = heard.next().await {
                let Some(inner) = hearing.upgrade() else {
                    return;
                };
                let fd = match event {
                    meridian_eis_session_v1::Event::Connection { fd } => Some(fd),
                    meridian_eis_session_v1::Event::Failed => {
                        tracing::warn!("the compositor gave no connection to emulate input with");
                        None
                    }
                    _ => return,
                };
                let waiting = inner.borrow_mut().connecting.pop_front();
                if let Some(waiting) = waiting {
                    let _ = waiting.send(fd);
                }
            }
        });
        Some(Self {
            inner,
            task: Some(task),
        })
    }

    /// The client end of a new connection, if the compositor gives one.
    pub fn connect(&self) -> impl Future<Output = Option<OwnedFd>> + use<> {
        let answer = self.inner.borrow_mut().connect();
        async move { answer.await.ok().flatten() }
    }

    /// Sends `notify` through the portal's own connection, once it and the
    /// device it needs are there.
    pub fn notify(&self, notify: Notify) {
        let mut inner = self.inner.borrow_mut();
        if matches!(inner.sending, Sending::Failed) {
            return;
        }
        inner.pending.push_back(notify);
        if matches!(inner.sending, Sending::Unasked) {
            inner.sending = Sending::Connecting;
            let answer = inner.connect();
            let weak = inner.weak.clone();
            meridian_loop::spawn(async move {
                let fd = answer.await.ok().flatten();
                if let Some(inner) = weak.upgrade() {
                    inner.borrow_mut().start_sending(fd);
                }
            });
        }
        inner.flush();
    }
}

impl Drop for RemoteInput {
    fn drop(&mut self) {
        self.task.take();
        let mut inner = self.inner.borrow_mut();
        inner.give_up.take();
        inner.sending = Sending::Failed;
        // Ends every connection made from it, the app's included, and lets
        // go of whatever they held pressed.
        inner.session.destroy();
        inner.wayland.flush();
    }
}

impl Inner {
    fn connect(&mut self) -> oneshot::Receiver<Option<OwnedFd>> {
        let (answer, answered) = oneshot::channel();
        self.connecting.push_back(answer);
        self.session.connect();
        self.wayland.flush();
        answered
    }

    fn start_sending(&mut self, fd: Option<OwnedFd>) {
        let emulator = fd.and_then(|fd| match Emulator::new(fd, self.weak.clone()) {
            Ok(emulator) => Some(emulator),
            Err(error) => {
                tracing::warn!("cannot set up the connection to emulate input with: {error}");
                None
            }
        });
        if let Some(emulator) = emulator {
            self.sending = Sending::Up(Box::new(emulator));
        } else {
            self.sending = Sending::Failed;
            self.pending.clear();
        }
    }

    fn flush(&mut self) {
        let Sending::Up(emulator) = &mut self.sending else {
            return;
        };
        while let Some(notify) = self.pending.front() {
            if !emulator.send(notify) {
                break;
            }
            self.pending.pop_front();
        }
        emulator.flush();
        if self.pending.is_empty() || self.give_up.is_some() {
            return;
        }
        let weak = self.weak.clone();
        self.give_up = Some(meridian_loop::after(DEVICE_WAIT, move || {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let mut inner = inner.borrow_mut();
            inner.give_up = None;
            if inner.pending.pop_front().is_some() {
                tracing::debug!("no device came for an emulated input event");
                inner.flush();
            }
        }));
    }

    fn heard(&mut self) {
        let Sending::Up(emulator) = &mut self.sending else {
            return;
        };
        match emulator.dispatch() {
            Ok(false) => {}
            Ok(true) => {
                // A device came: whatever waits gets the full time again.
                self.give_up.take();
            }
            Err(error) => {
                tracing::warn!("the connection to emulate input with is over: {error}");
                self.sending = Sending::Failed;
                self.pending.clear();
                return;
            }
        }
        self.flush();
    }
}

struct Emulator {
    sender: EisSender,
    _watch: meridian_loop::Source,
}

impl Emulator {
    fn new(fd: OwnedFd, inner: Weak<RefCell<Inner>>) -> io::Result<Self> {
        let sender = EisSender::new(fd, NAME)?;
        let watch = meridian_loop::readable(sender.fd().try_clone_to_owned()?, move || {
            let Some(inner) = inner.upgrade() else {
                return false;
            };
            inner.borrow_mut().heard();
            matches!(inner.borrow().sending, Sending::Up(_))
        })?;
        Ok(Self {
            sender,
            _watch: watch,
        })
    }

    fn dispatch(&mut self) -> Result<bool, DispatchError> {
        let resumed = self.sender.dispatch()?;
        self.sender.flush();
        Ok(resumed)
    }

    fn flush(&self) {
        self.sender.flush();
    }

    fn send(&mut self, notify: &Notify) -> bool {
        match notify {
            Notify::Motion { dx, dy } => self.sender.emulate(DeviceCapability::Pointer, |device| {
                let pointer = device.interface::<ei::Pointer>()?;
                pointer.motion_relative(*dx as f32, *dy as f32);
                Some(())
            }),
            Notify::MotionAbsolute { mapping, x, y } => self.sender.emulate_at(
                DeviceCapability::PointerAbsolute,
                mapping,
                |device, area| {
                    device
                        .interface::<ei::PointerAbsolute>()?
                        .motion_absolute(area.left + *x as f32, area.top + *y as f32);
                    Some(())
                },
            ),
            Notify::Button { button, pressed } => {
                self.sender.emulate(DeviceCapability::Button, |device| {
                    device
                        .interface::<ei::Button>()?
                        .button(*button, button_state(*pressed));
                    Some(())
                })
            }
            Notify::Axis { dx, dy, finish } => {
                self.sender.emulate(DeviceCapability::Scroll, |device| {
                    let scroll = device.interface::<ei::Scroll>()?;
                    if *dx != 0.0 || *dy != 0.0 {
                        scroll.scroll(*dx as f32, *dy as f32);
                    }
                    if *finish {
                        scroll.scroll_stop(1, 1, 0);
                    }
                    Some(())
                })
            }
            Notify::AxisDiscrete { vertical, steps } => {
                self.sender.emulate(DeviceCapability::Scroll, |device| {
                    let value = steps.saturating_mul(DETENT);
                    let (x, y) = if *vertical { (0, value) } else { (value, 0) };
                    device.interface::<ei::Scroll>()?.scroll_discrete(x, y);
                    Some(())
                })
            }
            Notify::Key { code, pressed } => {
                self.sender.emulate(DeviceCapability::Keyboard, |device| {
                    device
                        .interface::<ei::Keyboard>()?
                        .key(*code, key_state(*pressed));
                    Some(())
                })
            }
            Notify::Keysym { keysym, pressed } => {
                self.sender.emulate(DeviceCapability::Text, |device| {
                    device
                        .interface::<ei::Text>()?
                        .keysym(*keysym, key_state(*pressed));
                    Some(())
                })
            }
            Notify::TouchDown {
                mapping,
                slot,
                x,
                y,
            } => self.sender.touch_down(mapping, *slot, |area| {
                (area.left + *x as f32, area.top + *y as f32)
            }),
            Notify::TouchMotion {
                mapping,
                slot,
                x,
                y,
            } => {
                self.sender.touch_motion(mapping, *slot, |area| {
                    (area.left + *x as f32, area.top + *y as f32)
                });
                true
            }
            Notify::TouchUp { slot } => {
                self.sender.touch_up(*slot);
                true
            }
        }
    }
}
