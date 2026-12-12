use std::{os::fd::AsFd, path::Path, time::Instant};

use ::input::{
    self as libinput, DeviceCapability, Libinput,
    event::{DeviceEvent, EventTrait},
};
use anyhow::Context;
use calloop::{
    EventLoop, Interest, LoopHandle, Mode as Trigger, PostAction, generic::Generic,
    ping::PingSource,
};
use tracing::{info, warn};

use super::super::Backend;
use super::{
    LEAVING, Tty,
    color::adopt,
    console, input, insert, motor,
    session::{Change, Session},
};
use crate::{seat::keyboard::LedState, settings::Input, state::State};

impl Tty {
    fn came_back(&mut self, device: &libinput::Device) -> bool {
        let held = &mut self.away_devices;
        let same = |gone: &libinput::Device| {
            gone.sysname() == device.sysname()
                && gone.name() == device.name()
                && gone.id_vendor() == device.id_vendor()
                && gone.id_product() == device.id_product()
        };
        let Some(at) = held.iter().position(same) else {
            return false;
        };
        held.swap_remove(at);
        true
    }

    pub fn change_vt(&mut self, vt: i32) {
        if let Err(error) = self.session.change_vt(vt) {
            warn!("cannot switch to virtual terminal {vt}: {error}");
        }
    }

    pub fn configure_devices(&mut self, input: &Input) {
        for device in &mut self.devices {
            input::configure(device, input);
        }
    }

    pub fn update_leds(&mut self, leds: LedState) {
        for device in &mut self.devices {
            if device.has_capability(DeviceCapability::Keyboard) {
                device.led_update(lit(leds));
            }
        }
    }
}

impl State {
    /// Goes to the terminal `vt`, and waits a while at most for it to be in
    /// front, so that the displays go straight from this session to what is
    /// there, such as a waiting login screen, bypassing the console.
    pub fn leave_for(&mut self, vt: i32, event_loop: &mut EventLoop<'static, State>) {
        let Some(tty) = self.tty() else {
            return;
        };
        if !tty.session.is_active() {
            return;
        }
        tty.change_vt(vt);
        let deadline = Instant::now() + LEAVING;
        while self.tty().is_some_and(|tty| tty.session.is_active()) {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                warn!("virtual terminal {vt} did not come to the front");
                return;
            };
            if let Err(error) = event_loop.dispatch(Some(left), self) {
                warn!("cannot wait for virtual terminal {vt}: {error}");
                return;
            }
        }
    }

    pub(super) fn tty(&mut self) -> Option<&mut Tty> {
        match &mut self.backend {
            Backend::Tty(tty) => Some(tty),
            Backend::Headless(_) | Backend::Nested(_) => None,
        }
    }

    pub(crate) fn in_front(&self) -> bool {
        match &self.backend {
            Backend::Tty(tty) => tty.session.is_active(),
            Backend::Headless(_) | Backend::Nested(_) => true,
        }
    }

    pub(crate) fn tty_scan(&mut self) {
        let Some(tty) = self.tty() else {
            return;
        };
        let (plugged, unplugged) = tty.scan();
        for output in &unplugged {
            self.output_unplugged(output);
        }
        for output in &plugged {
            self.output_plugged(output);
        }
        if !plugged.is_empty() {
            self.follow_hdr_levels();
            self.restore_ten_bit();
            self.restore_layout();
        }
    }

    fn tty_input(&mut self, event: libinput::Event) {
        let input = self.shell.desktop.input.clone();
        let leds = self.seat.keyboard.led_state();
        if let Some(tty) = self.tty() {
            match &event {
                libinput::Event::Device(DeviceEvent::Added(added)) => {
                    let mut device = added.device();
                    input::configure(&mut device, &input);
                    if device.has_capability(DeviceCapability::Keyboard) {
                        device.led_update(lit(leds));
                    }
                    tty.devices.push(device.clone());
                    if tty.came_back(&device) {
                        return;
                    }
                }
                libinput::Event::Device(DeviceEvent::Removed(removed)) => {
                    let device = removed.device();
                    tty.devices.retain(|known| *known != device);
                    if still_there(&device) {
                        tty.away_devices.push(device);
                        return;
                    }
                }
                _ => {}
            }
        }
        match &event {
            libinput::Event::Device(DeviceEvent::Added(added)) => {
                let device = added.device();
                let id = device.sysname().to_owned();
                // Only touchscreens and tablets on a display are calibrated.
                if device.has_capability(DeviceCapability::TabletTool)
                    && device.config_calibration_has_matrix()
                {
                    self.display_pens.insert(id);
                }
                self.device_added(&device);
            }
            libinput::Event::Device(DeviceEvent::Removed(removed)) => {
                self.input_device_gone(&removed.device());
            }
            _ => self.process_input(event),
        }
    }

    fn input_device_gone(&mut self, device: &libinput::Device) {
        self.display_pens.remove(device.sysname());
        self.device_removed(device);
    }

    pub(crate) fn read_input_now(&mut self) {
        let Some(tty) = self.tty() else {
            return;
        };
        if let Err(error) = tty.libinput.dispatch() {
            warn!("the input devices could not be read: {error}");
        }
        let events: Vec<_> = tty.libinput.clone().collect();
        for event in events {
            self.tty_input(event);
        }
    }

    fn tty_session(&mut self, change: Change) {
        let strength = self.shell.desktop.vibration.strength;
        let Some(tty) = self.tty() else {
            return;
        };
        match change {
            Change::Paused => {
                info!("the session is paused");
                tty.libinput.suspend();
                if let Some(motor) = tty.motor.take() {
                    tty.session.close_device(motor.into_fd());
                }
                self.tell_motor();
                let Some(tty) = self.tty() else {
                    return;
                };
                tty.let_go(false);
                tty.leases.offer(&[]);
                self.read_input_now();
                self.reconsider_light();
                self.reconsider_accelerometer();
            }
            Change::Activated => {
                info!("the session is back");
                if let Some(node) = tty.gpu.node() {
                    console::draw_first(&tty.device, node.dev_id());
                }
                if tty.libinput.resume().is_err() {
                    warn!("the input devices did not come back");
                }
                tty.motor = open_motor(&tty.session, strength);
                self.tell_motor();
                self.read_input_now();
                let gone = self
                    .tty()
                    .map(|tty| std::mem::take(&mut tty.away_devices))
                    .unwrap_or_default();
                for device in &gone {
                    self.input_device_gone(device);
                }
                let Some(tty) = self.tty() else {
                    return;
                };
                let objects = tty.device.objects().ok();
                for screen in &mut tty.screens {
                    screen.taken_back();
                    screen.refresh_policy.invalidate_probe();
                    if let Some(objects) = &objects {
                        screen.read_again(objects);
                    }
                    adopt(screen, tty.sdr_white, tty.warmth);
                }
                self.tty_scan();
                self.curtain_returning();
                // Another session may have left the link otherwise, and one
                // started away from the front could not set it.
                self.restore_ten_bit();
                self.restore_hdr();
                self.reconsider_light();
                self.reconsider_accelerometer();
                self.queue_frame();
            }
        }
    }
}

fn still_there(device: &libinput::Device) -> bool {
    Path::new("/sys/class/input")
        .join(device.sysname())
        .exists()
}

fn lit(leds: LedState) -> libinput::Led {
    let mut lit = libinput::Led::empty();
    lit.set(libinput::Led::NUMLOCK, leds.num);
    lit.set(libinput::Led::CAPSLOCK, leds.caps);
    lit.set(libinput::Led::SCROLLLOCK, leds.scroll);
    lit
}

pub(super) fn watch_seat(
    handle: &LoopHandle<'static, State>,
    session: &Session,
    woken: PingSource,
    libinput: &Libinput,
    dev_id: libc::dev_t,
) -> anyhow::Result<()> {
    let mut events = libinput.clone();
    let inputs = libinput
        .as_fd()
        .try_clone_to_owned()
        .context("watching the input devices")?;
    insert(
        handle,
        Generic::new(inputs, Interest::READ, Trigger::Level),
        move |_, _, state| {
            if let Err(error) = events.dispatch() {
                warn!("the input devices could not be read: {error}");
            }
            for event in &mut events {
                state.tty_input(event);
            }
            Ok(PostAction::Continue)
        },
    )?;
    let changes = session.clone();
    insert(
        handle,
        Generic::new(
            session.watched().context("watching the seat")?,
            Interest::READ,
            Trigger::Level,
        ),
        move |_, _, state| match changes.dispatch() {
            Ok(heard) => {
                for change in heard {
                    state.tty_session(change);
                }
                Ok(PostAction::Continue)
            }
            Err(error) => {
                warn!("the seat is no longer heard: {error}");
                Ok(PostAction::Remove)
            }
        },
    )?;
    let changes = session.clone();
    insert(handle, woken, move |(), (), state| {
        for change in changes.dispatch().unwrap_or_default() {
            state.tty_session(change);
        }
    })?;
    let monitor = udev::MonitorBuilder::new()
        .and_then(|monitor| monitor.match_subsystem("drm"))
        .and_then(udev::MonitorBuilder::listen)
        .context("watching the seat's displays")?;
    insert(
        handle,
        Generic::new(monitor, Interest::READ, Trigger::Level),
        move |_, monitor, state| {
            let mut scan = false;
            for event in monitor.as_ref().iter() {
                scan |=
                    event.event_type() == udev::EventType::Change && event.devnum() == Some(dev_id);
            }
            if scan {
                state.tty_scan();
            }
            Ok(PostAction::Continue)
        },
    )?;
    Ok(())
}

pub(super) fn open_motor(session: &Session, strength: f64) -> Option<motor::Motor> {
    let (path, drive, gain) = motor::found(Path::new("/sys/class/input"), udev_property)?;
    let fd = session
        .open_device(&path)
        .inspect_err(|error| warn!("the motor at {} is not opened: {error}", path.display()))
        .ok()?;
    motor::Motor::open(fd, path, &drive, gain, strength)
        .map_err(|fd| session.close_device(fd))
        .ok()
}

fn udev_property(syspath: &Path, key: &str) -> Option<String> {
    let device = udev::Device::from_syspath(&std::fs::canonicalize(syspath).ok()?).ok()?;
    let value = device.property_value(key)?;
    Some(value.to_string_lossy().into_owned())
}
