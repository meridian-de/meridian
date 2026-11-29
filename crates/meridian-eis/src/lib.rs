//! Shared libei sender client for emulating input over an EIS connection.

use std::{
    collections::HashMap,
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

/// Why what the EIS server sent over the connection could not be handled.
#[derive(Debug, thiserror::Error)]
pub enum DispatchError {
    #[error(transparent)]
    Read(#[from] io::Error),
    #[error("the compositor sent what could not be read")]
    Unreadable,
    #[error(transparent)]
    Handshake(#[from] reis::handshake::HandshakeError),
    #[error(transparent)]
    Event(#[from] reis::event::EventError),
    #[error("disconnected")]
    Disconnected,
}

/// A device region mapped to a stream or display, in compositor coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// A libei sender connection that completes the handshake, tracks resumed
/// devices and active touch slots, and frames outgoing input events.
pub struct Sender {
    context: ei::Context,
    handshaker: Option<EiHandshaker<'static>>,
    converter: Option<EiEventConverter>,
    devices: Vec<Device>,
    touches: HashMap<u32, Device>,
    sequence: u32,
}

impl Sender {
    /// Wraps an EIS socket `fd` as a sender named `name`.
    ///
    /// # Errors
    /// When `reis` cannot initialize the EIS context on `fd`.
    pub fn new(fd: OwnedFd, name: &'static str) -> io::Result<Self> {
        let context = ei::Context::new(UnixStream::from(fd))?;
        Ok(Self {
            context,
            handshaker: Some(EiHandshaker::new(name, ContextType::Sender)),
            converter: None,
            devices: Vec::new(),
            touches: HashMap::new(),
            sequence: 0,
        })
    }

    /// The underlying socket descriptor to watch for readability.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.context.as_fd()
    }

    /// Reads pending events from the EIS socket; returns `true` when at least
    /// one device became usable.
    ///
    /// # Errors
    /// When reading, handshaking, or decoding fails, or the server disconnects.
    pub fn dispatch(&mut self) -> Result<bool, DispatchError> {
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
        Ok(resumed)
    }

    fn forget(&mut self, device: &Device) {
        self.devices.retain(|held| held != device);
        self.touches.retain(|_, held| held != device);
    }

    pub fn flush(&self) {
        let _ = self.context.flush();
    }

    pub fn serial(&self) -> u32 {
        self.converter
            .as_ref()
            .map_or(0, |converter| converter.connection().serial())
    }

    pub fn device(&self, capability: DeviceCapability) -> Option<&Device> {
        self.devices
            .iter()
            .find(|device| device.has_capability(capability))
    }

    pub fn mapped(&self, capability: DeviceCapability, mapping: &str) -> Option<(&Device, Area)> {
        self.devices.iter().find_map(|device| {
            if !device.has_capability(capability) {
                return None;
            }
            Some((device, area_of(device, mapping)?))
        })
    }

    pub fn frame(&self, device: &Device) {
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        let time = u64::try_from(now.tv_sec).unwrap_or(0) * 1_000_000
            + u64::try_from(now.tv_nsec).unwrap_or(0) / 1000;
        device.device().frame(self.serial(), time);
    }

    /// Sends from the first device with `capability`, framed.
    pub fn emulate(
        &self,
        capability: DeviceCapability,
        send: impl FnOnce(&Device) -> Option<()>,
    ) -> bool {
        let Some(device) = self.device(capability) else {
            return false;
        };
        send(device);
        self.frame(device);
        true
    }

    /// Sends from the first device with `capability` and a region mapped to
    /// `mapping`, framed.
    pub fn emulate_at(
        &self,
        capability: DeviceCapability,
        mapping: &str,
        send: impl FnOnce(&Device, Area) -> Option<()>,
    ) -> bool {
        let Some((device, area)) = self.mapped(capability, mapping) else {
            return false;
        };
        send(device, area);
        self.frame(device);
        true
    }

    /// Starts a touch contact on `slot` at coordinates computed from the mapped
    /// `Area`, keeping the contact on that device until it lifts.
    pub fn touch_down(
        &mut self,
        mapping: &str,
        slot: u32,
        position: impl FnOnce(Area) -> (f32, f32),
    ) -> bool {
        if self.touches.contains_key(&slot) {
            return true;
        }
        let Some((device, area)) = self.mapped(DeviceCapability::Touch, mapping) else {
            return false;
        };
        let (x, y) = position(area);
        if let Some(touchscreen) = device.interface::<ei::Touchscreen>() {
            touchscreen.down(slot, x, y);
        }
        self.frame(device);
        let device = device.clone();
        self.touches.insert(slot, device);
        true
    }

    /// Moves an active touch contact on `slot` using the device it went down on.
    pub fn touch_motion(
        &self,
        mapping: &str,
        slot: u32,
        position: impl FnOnce(Area) -> (f32, f32),
    ) {
        if let Some(device) = self.touches.get(&slot)
            && let (Some(area), Some(touchscreen)) = (
                area_of(device, mapping),
                device.interface::<ei::Touchscreen>(),
            )
        {
            let (x, y) = position(area);
            touchscreen.motion(slot, x, y);
            self.frame(device);
        }
    }

    /// Lifts an active touch contact on `slot`.
    pub fn touch_up(&mut self, slot: u32) {
        if let Some(device) = self.touches.remove(&slot) {
            if let Some(touchscreen) = device.interface::<ei::Touchscreen>() {
                touchscreen.up(slot);
            }
            self.frame(&device);
        }
    }

    /// Lifts every currently active touch contact.
    pub fn lift_all_touches(&mut self) {
        let slots: Vec<u32> = self.touches.keys().copied().collect();
        for slot in slots {
            self.touch_up(slot);
        }
    }
}

pub fn key_state(pressed: bool) -> ei::keyboard::KeyState {
    if pressed {
        ei::keyboard::KeyState::Press
    } else {
        ei::keyboard::KeyState::Released
    }
}

pub fn button_state(pressed: bool) -> ei::button::ButtonState {
    if pressed {
        ei::button::ButtonState::Press
    } else {
        ei::button::ButtonState::Released
    }
}

pub fn area_of(device: &Device, mapping: &str) -> Option<Area> {
    device
        .regions()
        .iter()
        .find(|region| region.mapping_id.as_deref() == Some(mapping))
        .map(|region| Area {
            left: region.x as f32,
            top: region.y as f32,
            width: region.width as f32,
            height: region.height as f32,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_and_button_states_match_pressed_flag() {
        assert_eq!(key_state(true), ei::keyboard::KeyState::Press);
        assert_eq!(key_state(false), ei::keyboard::KeyState::Released);
        assert_eq!(button_state(true), ei::button::ButtonState::Press);
        assert_eq!(button_state(false), ei::button::ButtonState::Released);
    }
}
