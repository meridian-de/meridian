//! Input that came over the network, handed to the compositor as if the hands
//! were here, onto the display being streamed.

use std::{
    collections::{HashSet, VecDeque},
    io,
    os::fd::{BorrowedFd, OwnedFd},
};

use meridian_eis::{DispatchError, Sender as EisSender, button_state, key_state};
use reis::{ei, event::DeviceCapability};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry::{self, WlRegistry},
};

use crate::net::input::Input;

use meridian_protocols::eis::client as protocol;

use protocol::{
    meridian_eis_session_v1::{self, MeridianEisSessionV1},
    meridian_eis_v1::{Capability, MeridianEisV1},
};

const NAME: &str = "meridian-stream";
const MAPPING: &str = "stream";
const MOST_WAITING: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum EmulateError {
    #[error("cannot reach the compositor: {0}")]
    Connect(String),
    #[error("the compositor lacks meridian_eis_v1")]
    Missing,
    #[error("lost the compositor")]
    Lost,
    #[error("the compositor gave no connection to emulate input with")]
    Refused,
    #[error("input cannot be emulated: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Dispatch(#[from] DispatchError),
}

#[derive(Default)]
struct Session {
    connection: Option<OwnedFd>,
    failed: bool,
}

pub struct Emulation {
    connection: Connection,
    held: MeridianEisSessionV1,
    sender: EisSender,
    keys: HashSet<u32>,
    buttons: HashSet<u32>,
    waiting: VecDeque<Input>,
}

impl Emulation {
    /// Starts emulating input on the display named `output`.
    ///
    /// # Errors
    /// When the compositor cannot be reached, or gives no way to.
    pub fn new(output: &str) -> Result<Self, EmulateError> {
        let connection = Connection::connect_to_env()
            .map_err(|error| EmulateError::Connect(error.to_string()))?;
        let (globals, mut queue) = registry_queue_init::<Session>(&connection)
            .map_err(|error| EmulateError::Connect(error.to_string()))?;
        let handle = queue.handle();
        let manager: MeridianEisV1 = globals
            .bind(&handle, 1..=1, ())
            .map_err(|_| EmulateError::Missing)?;
        let capabilities = Capability::Keyboard | Capability::Pointer | Capability::Touchscreen;
        let held = manager.create_session(capabilities, &handle, ());
        held.add_output(output.to_owned(), MAPPING.to_owned());
        held.connect();
        let mut session = Session::default();
        queue
            .roundtrip(&mut session)
            .map_err(|_| EmulateError::Lost)?;
        if session.failed {
            return Err(EmulateError::Refused);
        }
        let fd = session.connection.take().ok_or(EmulateError::Refused)?;
        let sender = EisSender::new(fd, NAME)?;
        Ok(Self {
            connection,
            held,
            sender,
            keys: HashSet::new(),
            buttons: HashSet::new(),
            waiting: VecDeque::new(),
        })
    }

    /// What to wait on for it to have something to read.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.sender.fd()
    }

    /// Reads what came.
    ///
    /// # Errors
    /// When the connection is over.
    pub fn heard(&mut self) -> Result<(), EmulateError> {
        self.sender.dispatch()?;
        self.flush_waiting();
        self.sender.flush();
        Ok(())
    }

    /// Hands the compositor `inputs`, in order, as soon as the devices they
    /// need are there.
    pub fn apply(&mut self, inputs: &[Input]) {
        self.waiting.extend(inputs);
        while self.waiting.len() > MOST_WAITING {
            self.waiting.pop_front();
        }
        self.flush_waiting();
        self.sender.flush();
    }

    fn flush_waiting(&mut self) {
        while let Some(&input) = self.waiting.front() {
            if !self.send(input) {
                return;
            }
            self.waiting.pop_front();
        }
    }

    fn send(&mut self, input: Input) -> bool {
        match input {
            Input::Key { code, pressed } => {
                if pressed {
                    self.keys.insert(code);
                } else {
                    self.keys.remove(&code);
                }
                self.sender.emulate(DeviceCapability::Keyboard, |device| {
                    device
                        .interface::<ei::Keyboard>()?
                        .key(code, key_state(pressed));
                    Some(())
                })
            }
            Input::Button { code, pressed } => {
                if pressed {
                    self.buttons.insert(code);
                } else {
                    self.buttons.remove(&code);
                }
                self.sender.emulate(DeviceCapability::Button, |device| {
                    device
                        .interface::<ei::Button>()?
                        .button(code, button_state(pressed));
                    Some(())
                })
            }
            Input::PointerTo { x, y } => self.sender.emulate_at(
                DeviceCapability::PointerAbsolute,
                MAPPING,
                |device, area| {
                    device
                        .interface::<ei::PointerAbsolute>()?
                        .motion_absolute(area.left + x * area.width, area.top + y * area.height);
                    Some(())
                },
            ),
            Input::PointerBy { x, y } => self.sender.emulate(DeviceCapability::Pointer, |device| {
                device.interface::<ei::Pointer>()?.motion_relative(x, y);
                Some(())
            }),
            Input::Scroll { x, y } => self.sender.emulate(DeviceCapability::Scroll, |device| {
                device.interface::<ei::Scroll>()?.scroll(x, y);
                Some(())
            }),
            Input::ScrollSteps { x, y } => {
                self.sender.emulate(DeviceCapability::Scroll, |device| {
                    device.interface::<ei::Scroll>()?.scroll_discrete(x, y);
                    Some(())
                })
            }
            Input::ScrollStop { x, y } => self.sender.emulate(DeviceCapability::Scroll, |device| {
                device
                    .interface::<ei::Scroll>()?
                    .scroll_stop(u32::from(x), u32::from(y), 0);
                Some(())
            }),
            Input::TouchDown { finger, x, y } => self.sender.touch_down(MAPPING, finger, |area| {
                (area.left + x * area.width, area.top + y * area.height)
            }),
            Input::TouchMove { finger, x, y } => {
                self.sender.touch_motion(MAPPING, finger, |area| {
                    (area.left + x * area.width, area.top + y * area.height)
                });
                true
            }
            Input::TouchUp { finger } => {
                self.sender.touch_up(finger);
                true
            }
            Input::LetGo => {
                self.let_go();
                true
            }
            // The kernel's to tell of, not the compositor's.
            Input::Pad { .. } => true,
        }
    }

    fn let_go(&mut self) {
        for code in std::mem::take(&mut self.keys) {
            self.send(Input::Key {
                code,
                pressed: false,
            });
        }
        for code in std::mem::take(&mut self.buttons) {
            self.send(Input::Button {
                code,
                pressed: false,
            });
        }
        self.sender.lift_all_touches();
    }
}

impl Drop for Emulation {
    fn drop(&mut self) {
        // Lets go of whatever its devices held.
        self.held.destroy();
        let _ = self.connection.flush();
    }
}

impl Dispatch<MeridianEisSessionV1, ()> for Session {
    fn event(
        session: &mut Self,
        _: &MeridianEisSessionV1,
        event: meridian_eis_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            meridian_eis_session_v1::Event::Connection { fd } => session.connection = Some(fd),
            meridian_eis_session_v1::Event::Failed => session.failed = true,
            _ => {}
        }
    }
}

impl Dispatch<MeridianEisV1, ()> for Session {
    fn event(
        _: &mut Self,
        _: &MeridianEisV1,
        _: <MeridianEisV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Session {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
