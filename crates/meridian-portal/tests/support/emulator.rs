//! An app emulating input over a connection the portal handed it, the way
//! apps with a remote desktop session do after `ConnectToEIS`.

use std::{
    cell::Cell,
    os::{fd::OwnedFd, unix::net::UnixStream},
    rc::Rc,
    time::{Duration, Instant},
};

use meridian_testing::PATIENCE;
use reis::{
    PendingRequestResult,
    ei::{self, handshake::ContextType},
    enumflags2::BitFlags,
    event::{Device, DeviceCapability, EiEvent, EiEventConverter},
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

/// A device's region: where it starts, its size and its mapping.
pub type Region = ((u32, u32), (u32, u32), Option<String>);

pub struct Emulator {
    context: ei::Context,
    converter: EiEventConverter,
    devices: Vec<Device>,
    bound: bool,
    sequence: u32,
    disconnected: bool,
}

impl Emulator {
    /// Connects over `fd` and binds all the seat offers.
    pub fn connect(fd: OwnedFd) -> Self {
        let context = ei::Context::new(UnixStream::from(fd)).expect("an EI context");
        let handshake =
            reis::handshake::ei_handshake_blocking(&context, "portal-test", ContextType::Sender)
                .expect("the handshake");
        let converter = EiEventConverter::new(&context, handshake);
        let mut emulator = Self {
            context,
            converter,
            devices: Vec::new(),
            bound: false,
            sequence: 0,
            disconnected: false,
        };
        let deadline = Instant::now() + PATIENCE;
        while !emulator.bound {
            assert!(Instant::now() < deadline, "no seat came");
            emulator.read(Duration::from_millis(50));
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
        let deadline = Instant::now() + PATIENCE;
        while !done.get() && !self.disconnected {
            assert!(Instant::now() < deadline, "the compositor never answered");
            self.read(Duration::from_millis(50));
        }
    }

    /// Whether the compositor ended the connection, waiting a while for it
    /// to.
    pub fn wait_disconnected(&mut self) -> bool {
        let deadline = Instant::now() + PATIENCE;
        while !self.disconnected && Instant::now() < deadline {
            self.read(Duration::from_millis(50));
        }
        self.disconnected
    }

    fn read(&mut self, wait: Duration) {
        let mut fds = [PollFd::new(&self.context, PollFlags::IN)];
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: i64::try_from(wait.as_nanos()).expect("a short wait"),
        };
        // What came with the handshake is read already.
        if poll(&mut fds, Some(&timeout)).unwrap_or(0) > 0 && self.context.read().is_err() {
            self.disconnected = true;
            return;
        }
        while let Some(result) = self.context.pending_event() {
            let PendingRequestResult::Request(event) = result else {
                continue;
            };
            if self.converter.handle_event(event).is_err() {
                self.disconnected = true;
            }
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
                EiEvent::Disconnected(_) => self.disconnected = true,
                _ => {}
            }
        }
        let _ = self.context.flush();
    }

    pub fn regions(&self) -> Vec<Region> {
        self.devices
            .iter()
            .flat_map(|device| device.regions().iter())
            .map(|region| {
                (
                    (region.x, region.y),
                    (region.width, region.height),
                    region.mapping_id.clone(),
                )
            })
            .collect()
    }

    pub fn can(&self, capability: DeviceCapability) -> bool {
        self.devices
            .iter()
            .any(|device| device.has_capability(capability))
    }

    fn emulate(
        &mut self,
        capability: DeviceCapability,
        mapping: Option<&str>,
        send: impl FnOnce(&Device),
    ) -> bool {
        let Some(device) = self
            .devices
            .iter()
            .find(|device| {
                device.has_capability(capability)
                    && mapping.is_none_or(|mapping| {
                        device
                            .regions()
                            .iter()
                            .any(|region| region.mapping_id.as_deref() == Some(mapping))
                    })
            })
            .cloned()
        else {
            return false;
        };
        self.sequence += 1;
        let serial = self.converter.connection().serial();
        device.device().start_emulating(serial, self.sequence);
        send(&device);
        let time = u64::try_from(Instant::now().elapsed().as_micros()).unwrap_or(0);
        device.device().frame(serial, time);
        device.device().stop_emulating(serial);
        self.settle();
        true
    }

    pub fn move_to(&mut self, x: f32, y: f32, mapping: &str) -> bool {
        self.emulate(DeviceCapability::PointerAbsolute, Some(mapping), |device| {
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
        let state = if pressed {
            ei::button::ButtonState::Press
        } else {
            ei::button::ButtonState::Released
        };
        self.emulate(DeviceCapability::Button, None, |device| {
            if let Some(buttons) = device.interface::<ei::Button>() {
                buttons.button(button, state);
            }
        })
    }

    pub fn key(&mut self, key: u32, pressed: bool) -> bool {
        let state = if pressed {
            ei::keyboard::KeyState::Press
        } else {
            ei::keyboard::KeyState::Released
        };
        self.emulate(DeviceCapability::Keyboard, None, |device| {
            if let Some(keyboard) = device.interface::<ei::Keyboard>() {
                keyboard.key(key, state);
            }
        })
    }
}
