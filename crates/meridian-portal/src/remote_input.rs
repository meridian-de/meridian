//! The input half of a remote desktop session: a session of the
//! compositor's input emulation, holding only what the user granted. An app
//! either takes connections to it for itself, or has its Notify calls sent
//! through one the portal keeps.

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    io,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    rc::{Rc, Weak},
    time::Duration,
};

use futures_channel::oneshot;
use futures_util::StreamExt;
use reis::{
    PendingRequestResult,
    ei::{self, handshake::ContextType},
    enumflags2::BitFlags,
    event::{Device, DeviceCapability, EiEvent, EiEventConverter},
    handshake::EiHandshaker,
};

use crate::{
    LOG_DOMAIN,
    protocols::eis::{
        meridian_eis_session_v1::{self, MeridianEisSessionV1},
        meridian_eis_v1::Capability,
    },
    session::{DEVICE_KEYBOARD, DEVICE_POINTER, DEVICE_TOUCHSCREEN},
    wayland::{Sink, Wayland},
};

#[derive(Debug, thiserror::Error)]
enum DispatchError {
    #[error(transparent)]
    Read(std::io::Error),
    #[error("the compositor sent what could not be read")]
    Unreadable,
    #[error(transparent)]
    Handshake(#[from] reis::handshake::HandshakeError),
    #[error(transparent)]
    Event(#[from] reis::event::EventError),
    #[error("disconnected")]
    Disconnected,
}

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
    give_up: Option<glib::SourceId>,
    weak: Weak<RefCell<Inner>>,
}

pub struct RemoteInput {
    inner: Rc<RefCell<Inner>>,
    task: Option<glib::JoinHandle<()>>,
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
        let task = glib::spawn_future_local(async move {
            while let Some(event) = heard.next().await {
                let Some(inner) = hearing.upgrade() else {
                    return;
                };
                let fd = match event {
                    meridian_eis_session_v1::Event::Connection { fd } => Some(fd),
                    meridian_eis_session_v1::Event::Failed => {
                        glib::g_warning!(
                            LOG_DOMAIN,
                            "the compositor gave no connection to emulate input with"
                        );
                        None
                    }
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
            glib::spawn_future_local(async move {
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
        if let Some(task) = self.task.take() {
            task.abort();
        }
        let mut inner = self.inner.borrow_mut();
        if let Some(give_up) = inner.give_up.take() {
            give_up.remove();
        }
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
                glib::g_warning!(
                    LOG_DOMAIN,
                    "cannot set up the connection to emulate input with: {error}"
                );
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
        self.give_up = Some(glib::timeout_add_local_once(DEVICE_WAIT, move || {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let mut inner = inner.borrow_mut();
            inner.give_up = None;
            if inner.pending.pop_front().is_some() {
                glib::g_debug!(LOG_DOMAIN, "no device came for an emulated input event");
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
                if let Some(give_up) = self.give_up.take() {
                    give_up.remove();
                }
            }
            Err(error) => {
                glib::g_warning!(
                    LOG_DOMAIN,
                    "the connection to emulate input with is over: {error}"
                );
                self.sending = Sending::Failed;
                self.pending.clear();
                return;
            }
        }
        self.flush();
    }
}

struct Emulator {
    context: ei::Context,
    handshaker: Option<EiHandshaker<'static>>,
    converter: Option<EiEventConverter>,
    devices: Vec<Device>,
    touches: HashMap<u32, Device>,
    sequence: u32,
    watch: Option<glib::SourceId>,
}

impl Emulator {
    fn new(fd: OwnedFd, inner: Weak<RefCell<Inner>>) -> io::Result<Self> {
        let context = ei::Context::new(UnixStream::from(fd))?;
        let watch = glib_unix::unix_fd_add_local(
            context.as_raw_fd(),
            glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR,
            move |_, _| {
                let Some(inner) = inner.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                inner.borrow_mut().heard();
                if matches!(inner.borrow().sending, Sending::Up(_)) {
                    glib::ControlFlow::Continue
                } else {
                    glib::ControlFlow::Break
                }
            },
        );
        Ok(Self {
            context,
            handshaker: Some(EiHandshaker::new(NAME, ContextType::Sender)),
            converter: None,
            devices: Vec::new(),
            touches: HashMap::new(),
            sequence: 0,
            watch: Some(watch),
        })
    }

    fn dispatch(&mut self) -> Result<bool, DispatchError> {
        match self.context.read() {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(DispatchError::Read(error)),
        }
        while let Some(result) = self.context.pending_event() {
            let PendingRequestResult::Request(event) = result else {
                return Err(DispatchError::Unreadable);
            };
            if let Some(handshaker) = &mut self.handshaker {
                if let Some(done) = handshaker.handle_event(event)? {
                    self.converter = Some(EiEventConverter::new(&self.context, done));
                    self.handshaker = None;
                }
            } else if let Some(converter) = &mut self.converter {
                converter.handle_event(event)?;
            }
        }
        let mut resumed = false;
        while let Some(event) = self
            .converter
            .as_mut()
            .and_then(EiEventConverter::next_event)
        {
            match event {
                EiEvent::SeatAdded(added) => added.seat.bind_capabilities(BitFlags::all()),
                EiEvent::DeviceResumed(device) => {
                    self.sequence += 1;
                    let serial = self.serial();
                    device
                        .device
                        .device()
                        .start_emulating(serial, self.sequence);
                    self.devices.push(device.device);
                    resumed = true;
                }
                EiEvent::DevicePaused(paused) => self.forget(&paused.device),
                EiEvent::DeviceRemoved(removed) => self.forget(&removed.device),
                EiEvent::Disconnected(_) => return Err(DispatchError::Disconnected),
                _ => {}
            }
        }
        self.flush();
        Ok(resumed)
    }

    fn forget(&mut self, device: &Device) {
        self.devices.retain(|held| held != device);
        self.touches.retain(|_, held| held != device);
    }

    fn flush(&self) {
        let _ = self.context.flush();
    }

    fn serial(&self) -> u32 {
        self.converter
            .as_ref()
            .map_or(0, |converter| converter.connection().serial())
    }

    fn with(&self, capability: DeviceCapability) -> Option<&Device> {
        self.devices
            .iter()
            .find(|device| device.has_capability(capability))
    }

    fn mapped(&self, capability: DeviceCapability, mapping: &str) -> Option<(&Device, f32, f32)> {
        self.devices.iter().find_map(|device| {
            if !device.has_capability(capability) {
                return None;
            }
            let region = region(device, mapping)?;
            Some((device, region.0, region.1))
        })
    }

    fn frame(&self, device: &Device) {
        let time = u64::try_from(glib::monotonic_time()).unwrap_or(0);
        device.device().frame(self.serial(), time);
    }

    fn send(&mut self, notify: &Notify) -> bool {
        match notify {
            Notify::Motion { dx, dy } => self.emulate(DeviceCapability::Pointer, |device| {
                let pointer = device.interface::<ei::Pointer>()?;
                pointer.motion_relative(*dx as f32, *dy as f32);
                Some(())
            }),
            Notify::MotionAbsolute { mapping, x, y } => self.move_to(mapping, *x, *y),
            Notify::Button { button, pressed } => {
                self.emulate(DeviceCapability::Button, |device| {
                    let state = if *pressed {
                        ei::button::ButtonState::Press
                    } else {
                        ei::button::ButtonState::Released
                    };
                    device.interface::<ei::Button>()?.button(*button, state);
                    Some(())
                })
            }
            Notify::Axis { dx, dy, finish } => self.emulate(DeviceCapability::Scroll, |device| {
                let scroll = device.interface::<ei::Scroll>()?;
                if *dx != 0.0 || *dy != 0.0 {
                    scroll.scroll(*dx as f32, *dy as f32);
                }
                if *finish {
                    scroll.scroll_stop(1, 1, 0);
                }
                Some(())
            }),
            Notify::AxisDiscrete { vertical, steps } => {
                self.emulate(DeviceCapability::Scroll, |device| {
                    let value = steps * DETENT;
                    let (x, y) = if *vertical { (0, value) } else { (value, 0) };
                    device.interface::<ei::Scroll>()?.scroll_discrete(x, y);
                    Some(())
                })
            }
            Notify::Key { code, pressed } => self.emulate(DeviceCapability::Keyboard, |device| {
                device
                    .interface::<ei::Keyboard>()?
                    .key(*code, key_state(*pressed));
                Some(())
            }),
            Notify::Keysym { keysym, pressed } => self.emulate(DeviceCapability::Text, |device| {
                device
                    .interface::<ei::Text>()?
                    .keysym(*keysym, key_state(*pressed));
                Some(())
            }),
            Notify::TouchDown { .. } | Notify::TouchMotion { .. } | Notify::TouchUp { .. } => {
                self.touch(notify)
            }
        }
    }

    fn move_to(&self, mapping: &str, x: f64, y: f64) -> bool {
        let Some((device, left, top)) = self.mapped(DeviceCapability::PointerAbsolute, mapping)
        else {
            return false;
        };
        if let Some(pointer) = device.interface::<ei::PointerAbsolute>() {
            pointer.motion_absolute(left + x as f32, top + y as f32);
        }
        self.frame(device);
        true
    }

    fn touch(&mut self, notify: &Notify) -> bool {
        match notify {
            Notify::TouchDown {
                mapping,
                slot,
                x,
                y,
            } => {
                if self.touches.contains_key(slot) {
                    return true;
                }
                let Some((device, left, top)) = self.mapped(DeviceCapability::Touch, mapping)
                else {
                    return false;
                };
                if let Some(touchscreen) = device.interface::<ei::Touchscreen>() {
                    touchscreen.down(*slot, left + *x as f32, top + *y as f32);
                }
                self.frame(device);
                let device = device.clone();
                self.touches.insert(*slot, device);
            }
            Notify::TouchMotion {
                mapping,
                slot,
                x,
                y,
            } => {
                if let Some(device) = self.touches.get(slot)
                    && let (Some((left, top)), Some(touchscreen)) = (
                        region(device, mapping),
                        device.interface::<ei::Touchscreen>(),
                    )
                {
                    touchscreen.motion(*slot, left + *x as f32, top + *y as f32);
                    self.frame(device);
                }
            }
            Notify::TouchUp { slot } => {
                if let Some(device) = self.touches.remove(slot) {
                    if let Some(touchscreen) = device.interface::<ei::Touchscreen>() {
                        touchscreen.up(*slot);
                    }
                    self.frame(&device);
                }
            }
            _ => {}
        }
        true
    }

    fn emulate(
        &self,
        capability: DeviceCapability,
        send: impl FnOnce(&Device) -> Option<()>,
    ) -> bool {
        let Some(device) = self.with(capability) else {
            return false;
        };
        send(device);
        self.frame(device);
        true
    }
}

impl Drop for Emulator {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.take() {
            watch.remove();
        }
    }
}

fn key_state(pressed: bool) -> ei::keyboard::KeyState {
    if pressed {
        ei::keyboard::KeyState::Press
    } else {
        ei::keyboard::KeyState::Released
    }
}

fn region(device: &Device, mapping: &str) -> Option<(f32, f32)> {
    device
        .regions()
        .iter()
        .find(|region| region.mapping_id.as_deref() == Some(mapping))
        .map(|region| (region.x as f32, region.y as f32))
}
