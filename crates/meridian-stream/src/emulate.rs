//! Input that came over the network, handed to the compositor as if the hands
//! were here, onto the display being streamed.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::net::UnixStream,
    },
};

use reis::{
    PendingRequestResult,
    ei::{self, handshake::ContextType},
    enumflags2::BitFlags,
    event::{Device, DeviceCapability, EiEvent, EiEventConverter},
    handshake::EiHandshaker,
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry::{self, WlRegistry},
};

use crate::{net::input::Input, serve::clock_us};

mod protocol {
    #![allow(
        clippy::wildcard_imports,
        clippy::single_component_path_imports,
        reason = "wayland-scanner's code needs these in scope, where an expect is never fulfilled"
    )]

    use wayland_client;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-eis-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-eis-v1.xml");
}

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
    #[error("the compositor sent what could not be read")]
    Unreadable,
    #[error(transparent)]
    Handshake(#[from] reis::handshake::HandshakeError),
    #[error(transparent)]
    Event(#[from] reis::event::EventError),
    #[error("the connection to emulate input with is over")]
    Disconnected,
}

#[derive(Default)]
struct Session {
    connection: Option<OwnedFd>,
    failed: bool,
}

#[derive(Debug, Clone, Copy)]
struct Area {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
}

pub struct Emulation {
    connection: Connection,
    held: MeridianEisSessionV1,
    context: ei::Context,
    handshaker: Option<EiHandshaker<'static>>,
    converter: Option<EiEventConverter>,
    devices: Vec<Device>,
    touches: HashMap<u32, Device>,
    keys: HashSet<u32>,
    buttons: HashSet<u32>,
    waiting: VecDeque<Input>,
    sequence: u32,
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
        let context = ei::Context::new(UnixStream::from(fd))?;
        Ok(Self {
            connection,
            held,
            context,
            handshaker: Some(EiHandshaker::new(NAME, ContextType::Sender)),
            converter: None,
            devices: Vec::new(),
            touches: HashMap::new(),
            keys: HashSet::new(),
            buttons: HashSet::new(),
            waiting: VecDeque::new(),
            sequence: 0,
        })
    }

    /// What to wait on for it to have something to read.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.context.as_fd()
    }

    /// Reads what came.
    ///
    /// # Errors
    /// When the connection is over.
    pub fn heard(&mut self) -> Result<(), EmulateError> {
        let context = &self.context;
        match context.read() {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error.into()),
        }
        while let Some(result) = context.pending_event() {
            let PendingRequestResult::Request(event) = result else {
                return Err(EmulateError::Unreadable);
            };
            if let Some(handshaker) = &mut self.handshaker {
                if let Some(done) = handshaker.handle_event(event)? {
                    self.converter = Some(EiEventConverter::new(context, done));
                    self.handshaker = None;
                }
            } else if let Some(converter) = &mut self.converter {
                converter.handle_event(event)?;
            }
        }
        while let Some(event) = self
            .converter
            .as_mut()
            .and_then(EiEventConverter::next_event)
        {
            match event {
                EiEvent::SeatAdded(added) => added.seat.bind_capabilities(BitFlags::all()),
                EiEvent::DeviceResumed(resumed) => {
                    self.sequence += 1;
                    resumed
                        .device
                        .device()
                        .start_emulating(self.serial(), self.sequence);
                    self.devices.push(resumed.device);
                }
                EiEvent::DevicePaused(paused) => self.forget(&paused.device),
                EiEvent::DeviceRemoved(removed) => self.forget(&removed.device),
                EiEvent::Disconnected(_) => return Err(EmulateError::Disconnected),
                _ => {}
            }
        }
        self.flush_waiting();
        self.flush();
        Ok(())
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

    fn frame(&self, device: &Device) {
        device.device().frame(self.serial(), clock_us());
    }

    /// Hands the compositor `inputs`, in order, as soon as the devices they
    /// need are there.
    pub fn apply(&mut self, inputs: &[Input]) {
        self.waiting.extend(inputs);
        while self.waiting.len() > MOST_WAITING {
            self.waiting.pop_front();
        }
        self.flush_waiting();
        self.flush();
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
                self.emulate(DeviceCapability::Keyboard, |device| {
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
                self.emulate(DeviceCapability::Button, |device| {
                    device
                        .interface::<ei::Button>()?
                        .button(code, button_state(pressed));
                    Some(())
                })
            }
            Input::PointerTo { x, y } => {
                self.emulate_at(DeviceCapability::PointerAbsolute, |device, area| {
                    device
                        .interface::<ei::PointerAbsolute>()?
                        .motion_absolute(area.left + x * area.width, area.top + y * area.height);
                    Some(())
                })
            }
            Input::PointerBy { x, y } => self.emulate(DeviceCapability::Pointer, |device| {
                device.interface::<ei::Pointer>()?.motion_relative(x, y);
                Some(())
            }),
            Input::Scroll { x, y } => self.emulate(DeviceCapability::Scroll, |device| {
                device.interface::<ei::Scroll>()?.scroll(x, y);
                Some(())
            }),
            Input::ScrollSteps { x, y } => self.emulate(DeviceCapability::Scroll, |device| {
                device.interface::<ei::Scroll>()?.scroll_discrete(x, y);
                Some(())
            }),
            Input::ScrollStop { x, y } => self.emulate(DeviceCapability::Scroll, |device| {
                device
                    .interface::<ei::Scroll>()?
                    .scroll_stop(u32::from(x), u32::from(y), 0);
                Some(())
            }),
            Input::TouchDown { finger, x, y } => {
                if self.touches.contains_key(&finger) {
                    return true;
                }
                let Some((device, area)) = self.mapped(DeviceCapability::Touch) else {
                    return false;
                };
                if let Some(touchscreen) = device.interface::<ei::Touchscreen>() {
                    touchscreen.down(
                        finger,
                        area.left + x * area.width,
                        area.top + y * area.height,
                    );
                }
                self.frame(device);
                let device = device.clone();
                self.touches.insert(finger, device);
                true
            }
            Input::TouchMove { finger, x, y } => {
                if let Some(device) = self.touches.get(&finger)
                    && let (Some(area), Some(touchscreen)) =
                        (area_of(device), device.interface::<ei::Touchscreen>())
                {
                    touchscreen.motion(
                        finger,
                        area.left + x * area.width,
                        area.top + y * area.height,
                    );
                    self.frame(device);
                }
                true
            }
            Input::TouchUp { finger } => {
                self.lift(finger);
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

    fn lift(&mut self, finger: u32) {
        if let Some(device) = self.touches.remove(&finger) {
            if let Some(touchscreen) = device.interface::<ei::Touchscreen>() {
                touchscreen.up(finger);
            }
            self.frame(&device);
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
        let fingers: Vec<u32> = self.touches.keys().copied().collect();
        for finger in fingers {
            self.lift(finger);
        }
    }

    fn mapped(&self, capability: DeviceCapability) -> Option<(&Device, Area)> {
        self.devices.iter().find_map(|device| {
            if !device.has_capability(capability) {
                return None;
            }
            Some((device, area_of(device)?))
        })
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

    fn emulate_at(
        &self,
        capability: DeviceCapability,
        send: impl FnOnce(&Device, Area) -> Option<()>,
    ) -> bool {
        let Some((device, area)) = self.mapped(capability) else {
            return false;
        };
        send(device, area);
        self.frame(device);
        true
    }
}

impl Drop for Emulation {
    fn drop(&mut self) {
        // Lets go of whatever its devices held.
        self.held.destroy();
        let _ = self.connection.flush();
    }
}

fn key_state(pressed: bool) -> ei::keyboard::KeyState {
    if pressed {
        ei::keyboard::KeyState::Press
    } else {
        ei::keyboard::KeyState::Released
    }
}

fn button_state(pressed: bool) -> ei::button::ButtonState {
    if pressed {
        ei::button::ButtonState::Press
    } else {
        ei::button::ButtonState::Released
    }
}

fn area_of(device: &Device) -> Option<Area> {
    device
        .regions()
        .iter()
        .find(|region| region.mapping_id.as_deref() == Some(MAPPING))
        .map(|region| Area {
            left: region.x as f32,
            top: region.y as f32,
            width: region.width as f32,
            height: region.height as f32,
        })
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
