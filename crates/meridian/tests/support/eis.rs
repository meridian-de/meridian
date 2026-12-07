//! A client emulating input over EIS, the way remote desktops do through the
//! portal: it asks `meridian_eis_v1` for a session and a connection, and sends
//! what it is told to over libei's protocol.

use std::{
    cell::Cell,
    os::unix::net::UnixStream,
    rc::Rc,
    time::{Duration, Instant},
};

use reis::{
    PendingRequestResult,
    ei::{self, handshake::ContextType},
    enumflags2::BitFlags,
    event::{DeviceCapability, EiEvent, EiEventConverter},
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry,
};

use meridian_protocols::eis::client as protocol;

use protocol::{
    meridian_eis_session_v1::{self, MeridianEisSessionV1},
    meridian_eis_v1::{Capability, MeridianEisV1},
};

pub use protocol::meridian_eis_v1::Capability as Granted;

/// What absolute positions go to.
pub enum Target<'a> {
    /// An output by connector, with a mapping ID.
    Output(&'a str, &'a str),
    /// A window by its ext-foreign-toplevel-list identifier.
    Toplevel(&'a str, &'a str),
}

/// A device's region: offset, size and mapping ID.
pub type Region = ((u32, u32), (u32, u32), Option<String>);

/// A device as the compositor described it.
#[derive(Debug, Clone, PartialEq)]
pub struct Described {
    pub name: String,
    pub capabilities: Vec<DeviceCapability>,
    pub regions: Vec<Region>,
    pub keymap: bool,
}

pub struct Emulator {
    context: ei::Context,
    converter: EiEventConverter,
    devices: Vec<reis::event::Device>,
    bound: bool,
    sequence: u32,
    touching: Option<reis::event::Device>,
    _session: (Connection, MeridianEisSessionV1),
}

impl Emulator {
    /// Connects with a session granted these, sharing these, and binds all
    /// it is offered.
    pub fn connect(stream: UnixStream, granted: Capability, targets: &[Target]) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, mut queue) = registry_queue_init::<Asking>(&connection).expect("the globals");
        let handle = queue.handle();
        let manager: MeridianEisV1 = globals.bind(&handle, 1..=1, ()).expect("meridian_eis_v1");
        let session = manager.create_session(granted, &handle, ());
        for target in targets {
            match target {
                Target::Output(name, mapping) => {
                    session.add_output((*name).to_owned(), (*mapping).to_owned());
                }
                Target::Toplevel(identifier, mapping) => {
                    session.add_toplevel((*identifier).to_owned(), (*mapping).to_owned());
                }
            }
        }
        session.connect();
        let mut asking = Asking::Waiting;
        while matches!(asking, Asking::Waiting) {
            queue
                .blocking_dispatch(&mut asking)
                .expect("the connection");
        }
        let Asking::Given(fd) = asking else {
            panic!("the connection failed");
        };
        let stream = UnixStream::from(fd);
        let context = ei::Context::new(stream).expect("an EI context");
        let handshake =
            reis::handshake::ei_handshake_blocking(&context, "meridian-test", ContextType::Sender)
                .expect("the handshake");
        let converter = EiEventConverter::new(&context, handshake);
        let mut emulator = Self {
            context,
            converter,
            devices: Vec::new(),
            bound: false,
            sequence: 0,
            touching: None,
            _session: (connection, session),
        };
        while !emulator.bound {
            emulator.settle();
        }
        emulator.settle();
        emulator
    }

    /// Takes in what the compositor sent, until it has answered a sync.
    pub fn settle(&mut self) {
        let done = Rc::new(Cell::new(false));
        let callback = self.converter.connection().connection().sync(1);
        let told = Rc::clone(&done);
        self.converter
            .add_callback_handler(callback, move |_| told.set(true));
        let _ = self.context.flush();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done.get() {
            assert!(Instant::now() < deadline, "the compositor never answered");
            self.read(Duration::from_millis(50));
        }
    }

    fn read(&mut self, wait: Duration) {
        let mut fds = [PollFd::new(&self.context, PollFlags::IN)];
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: i64::try_from(wait.as_nanos()).unwrap(),
        };
        if poll(&mut fds, Some(&timeout)).unwrap_or(0) == 0 {
            return;
        }
        if self.context.read().is_err() {
            return;
        }
        while let Some(result) = self.context.pending_event() {
            let PendingRequestResult::Request(event) = result else {
                continue;
            };
            self.converter.handle_event(event).expect("a valid event");
        }
        while let Some(event) = self.converter.next_event() {
            match event {
                EiEvent::SeatAdded(added) => {
                    added.seat.bind_capabilities(BitFlags::all());
                    self.bound = true;
                }
                EiEvent::DeviceAdded(added) => self.devices.push(added.device),
                EiEvent::DeviceRemoved(removed) => {
                    self.devices.retain(|device| *device != removed.device);
                }
                _ => {}
            }
        }
        let _ = self.context.flush();
    }

    pub fn devices(&self) -> Vec<Described> {
        self.devices
            .iter()
            .map(|device| Described {
                name: device.name().unwrap_or_default().to_owned(),
                capabilities: BitFlags::<DeviceCapability>::all()
                    .iter()
                    .filter(|&capability| device.has_capability(capability))
                    .collect(),
                regions: device
                    .regions()
                    .iter()
                    .map(|region| {
                        (
                            (region.x, region.y),
                            (region.width, region.height),
                            region.mapping_id.clone(),
                        )
                    })
                    .collect(),
                keymap: device.keymap().is_some(),
            })
            .collect()
    }

    fn find(
        &self,
        capability: DeviceCapability,
        name: Option<&str>,
    ) -> Option<reis::event::Device> {
        self.devices
            .iter()
            .find(|device| {
                device.has_capability(capability)
                    && name.is_none_or(|name| {
                        device
                            .regions()
                            .iter()
                            .any(|region| region.mapping_id.as_deref() == Some(name))
                    })
            })
            .cloned()
    }

    fn start(&mut self, device: &reis::event::Device) {
        let serial = self.converter.connection().serial();
        self.sequence += 1;
        device.device().start_emulating(serial, self.sequence);
    }

    fn frame(&mut self, device: &reis::event::Device) {
        let serial = self.converter.connection().serial();
        let now = u64::try_from(Instant::now().elapsed().as_micros()).unwrap_or(0);
        device.device().frame(serial, now);
    }

    fn emulate(
        &mut self,
        capability: DeviceCapability,
        name: Option<&str>,
        send: impl FnOnce(&reis::event::Device),
    ) -> bool {
        let Some(device) = self.find(capability, name) else {
            return false;
        };
        self.start(&device);
        send(&device);
        self.frame(&device);
        let serial = self.converter.connection().serial();
        device.device().stop_emulating(serial);
        self.settle();
        true
    }

    fn touch(&mut self, send: impl FnOnce(&ei::Touchscreen)) -> bool {
        let Some(device) = self.touching.clone() else {
            return false;
        };
        if let Some(touchscreen) = device.interface::<ei::Touchscreen>() {
            send(&touchscreen);
        }
        self.frame(&device);
        self.settle();
        true
    }

    /// Puts a finger down, on the device mapped to `mapping` if one is
    /// given; its fingers go on the same one until the last lifts.
    pub fn touch_down(&mut self, id: u32, x: f32, y: f32, mapping: Option<&str>) -> bool {
        if self.touching.is_none() {
            let Some(device) = self.find(DeviceCapability::Touch, mapping) else {
                return false;
            };
            self.start(&device);
            self.touching = Some(device);
        }
        self.touch(|touchscreen| touchscreen.down(id, x, y))
    }

    pub fn touch_move(&mut self, id: u32, x: f32, y: f32) -> bool {
        self.touch(|touchscreen| touchscreen.motion(id, x, y))
    }

    pub fn touch_up(&mut self, id: u32) -> bool {
        self.touch(|touchscreen| touchscreen.up(id))
    }

    pub fn touch_cancel(&mut self, id: u32) -> bool {
        self.touch(|touchscreen| touchscreen.cancel(id))
    }

    pub fn move_to(&mut self, x: f32, y: f32, mapping: Option<&str>) -> bool {
        self.emulate(DeviceCapability::PointerAbsolute, mapping, |device| {
            if let Some(pointer) = device.interface::<ei::PointerAbsolute>() {
                pointer.motion_absolute(x, y);
            }
        })
    }

    pub fn move_by(&mut self, dx: f32, dy: f32) -> bool {
        self.emulate(DeviceCapability::Pointer, None, |device| {
            if let Some(pointer) = device.interface::<ei::Pointer>() {
                pointer.motion_relative(dx, dy);
            }
        })
    }

    pub fn button(&mut self, button: u32, pressed: bool) -> bool {
        self.button_sequence(&[(button, pressed)])
    }

    pub fn button_sequence(&mut self, events: &[(u32, bool)]) -> bool {
        self.emulate(DeviceCapability::Button, None, |device| {
            if let Some(buttons) = device.interface::<ei::Button>() {
                for &(button, pressed) in events {
                    let state = if pressed {
                        ei::button::ButtonState::Press
                    } else {
                        ei::button::ButtonState::Released
                    };
                    buttons.button(button, state);
                }
            }
        })
    }

    pub fn click(&mut self, button: u32) -> bool {
        self.button(button, true) && self.button(button, false)
    }

    /// Presses or lets go of a key by its evdev code.
    pub fn key(&mut self, key: u32, pressed: bool) -> bool {
        self.key_sequence(&[(key, pressed)])
    }

    pub fn key_sequence(&mut self, events: &[(u32, bool)]) -> bool {
        self.emulate(DeviceCapability::Keyboard, None, |device| {
            if let Some(keyboard) = device.interface::<ei::Keyboard>() {
                for &(key, pressed) in events {
                    let state = if pressed {
                        ei::keyboard::KeyState::Press
                    } else {
                        ei::keyboard::KeyState::Released
                    };
                    keyboard.key(key, state);
                }
            }
        })
    }

    /// Presses `keys` in order and lets go of them the other way round,
    /// all in one emulation.
    pub fn chord(&mut self, keys: &[u32]) -> bool {
        self.emulate(DeviceCapability::Keyboard, None, |device| {
            if let Some(keyboard) = device.interface::<ei::Keyboard>() {
                for &key in keys {
                    keyboard.key(key, ei::keyboard::KeyState::Press);
                }
                for &key in keys.iter().rev() {
                    keyboard.key(key, ei::keyboard::KeyState::Released);
                }
            }
        })
    }

    pub fn tap(&mut self, key: u32) -> bool {
        self.key(key, true) && self.key(key, false)
    }

    pub fn keysym_state(&mut self, keysym: u32, pressed: bool) -> bool {
        self.keysym_sequence(&[(keysym, pressed)])
    }

    pub fn keysym_sequence(&mut self, events: &[(u32, bool)]) -> bool {
        self.emulate(DeviceCapability::Text, None, |device| {
            if let Some(text) = device.interface::<ei::Text>() {
                for &(keysym, pressed) in events {
                    let state = if pressed {
                        ei::keyboard::KeyState::Press
                    } else {
                        ei::keyboard::KeyState::Released
                    };
                    text.keysym(keysym, state);
                }
            }
        })
    }

    pub fn keysym(&mut self, keysym: u32) -> bool {
        self.keysym_state(keysym, true) && self.keysym_state(keysym, false)
    }

    pub fn text(&mut self, text: &str) -> bool {
        self.emulate(DeviceCapability::Text, None, |device| {
            if let Some(typed) = device.interface::<ei::Text>() {
                typed.utf8(text);
            }
        })
    }

    pub fn scroll(&mut self, dx: f32, dy: f32) -> bool {
        self.emulate(DeviceCapability::Scroll, None, |device| {
            if let Some(scroll) = device.interface::<ei::Scroll>() {
                scroll.scroll(dx, dy);
                scroll.scroll_stop(u32::from(dx != 0.0), u32::from(dy != 0.0), 0);
            }
        })
    }

    pub fn scroll_discrete(&mut self, dx: i32, dy: i32) -> bool {
        self.emulate(DeviceCapability::Scroll, None, |device| {
            if let Some(scroll) = device.interface::<ei::Scroll>() {
                scroll.scroll_discrete(dx, dy);
            }
        })
    }
}

enum Asking {
    Waiting,
    Given(std::os::fd::OwnedFd),
    Failed,
}

impl Dispatch<MeridianEisSessionV1, ()> for Asking {
    fn event(
        asking: &mut Self,
        _: &MeridianEisSessionV1,
        event: meridian_eis_session_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            meridian_eis_session_v1::Event::Connection { fd } => *asking = Asking::Given(fd),
            meridian_eis_session_v1::Event::Failed => *asking = Asking::Failed,
            _ => {}
        }
    }
}

impl Dispatch<MeridianEisV1, ()> for Asking {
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

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Asking {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
