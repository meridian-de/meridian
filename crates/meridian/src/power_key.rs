//! The power button where no shell takes it from logind, as on the login
//! screen: Meridian keeps logind from acting on it and suspends or powers
//! off as the power settings ask. Should logind refuse, the displays
//! go dark. On a phone or a tablet with the shell running, the button acts
//! as it is let go of, and held a second opens the shell's power menu.

use std::{os::fd::OwnedFd, sync::mpsc, time::Duration};

use crate::{seat::keyboard::Keycode, session, settings::ShellAction, state::State};
use calloop::{
    LoopHandle, RegistrationToken, channel,
    timer::{TimeoutAction, Timer},
};
use meridian_config::groups::PowerButton;
use zbus::{blocking::Connection, zvariant};

const HELD_FOR_MENU: Duration = Duration::from_secs(1);

/// The power button down on a phone or a tablet, waiting to be let go of
/// or held long enough for the power menu, which it no longer waits for
/// once it opened.
#[derive(Debug)]
pub struct PowerHeld {
    code: Keycode,
    waiting: Option<RegistrationToken>,
}

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";

/// The button, held from logind by a thread of its own that asks logind
/// for what each press does. Dropped, the thread ends and logind has the
/// button back.
#[derive(Debug)]
pub struct PowerKey {
    presses: mpsc::Sender<PowerButton>,
}

impl PowerKey {
    /// Takes the button from logind on the system bus at `address`, or the
    /// system's own with none.
    pub fn start(handle: &LoopHandle<'static, State>, address: Option<String>) -> Option<Self> {
        let (refused, told) = channel::channel();
        handle
            .insert_source(told, |event, (), state| {
                if let channel::Event::Msg(()) = event {
                    state.darken();
                }
            })
            .inspect_err(|error| tracing::warn!("cannot take the power button: {error}"))
            .ok()?;
        let (presses, heard) = mpsc::channel();
        std::thread::Builder::new()
            .name("power key".to_owned())
            .spawn(move || {
                let Some(bus) = session::system_bus(address.as_deref()) else {
                    return;
                };
                let _held = match inhibit(&bus) {
                    Ok(held) => held,
                    Err(error) => {
                        tracing::warn!("the power button is left to logind: {error}");
                        return;
                    }
                };
                for button in heard {
                    if !ask(&bus, button) {
                        let _ = refused.send(());
                    }
                }
            })
            .inspect_err(|error| tracing::warn!("cannot take the power button: {error}"))
            .ok()?;
        Some(Self { presses })
    }
}

fn inhibit(bus: &Connection) -> zbus::Result<OwnedFd> {
    let held: zvariant::OwnedFd = bus
        .call_method(
            Some(LOGIND),
            LOGIND_PATH,
            Some(LOGIND_MANAGER),
            "Inhibit",
            &(
                "handle-power-key",
                "Meridian",
                "The power button does what the settings ask",
                "block",
            ),
        )?
        .body()
        .deserialize()?;
    Ok(held.into())
}

fn ask(bus: &Connection, button: PowerButton) -> bool {
    let method = match button {
        PowerButton::Suspend => "Suspend",
        PowerButton::PowerOff => "PowerOff",
    };
    bus.call_method(
        Some(LOGIND),
        LOGIND_PATH,
        Some(LOGIND_MANAGER),
        method,
        &(true,),
    )
    .inspect_err(|error| {
        tracing::warn!("{method} failed, so the displays only go dark: {error}");
    })
    .is_ok()
}

impl State {
    pub(crate) fn power_button(&mut self) {
        let handheld = self.shell.desktop.behaviour.handheld;
        if handheld && self.idle.pressed_in_the_dark {
            return;
        }
        match &self.power_key {
            Some(_) if handheld => self.darken(),
            Some(power_key) => {
                let _ = power_key
                    .presses
                    .send(self.shell.desktop.behaviour.power_button);
            }
            None => self.shell_actions.activate(ShellAction::PowerButton.name()),
        }
    }

    pub(crate) fn power_waits(&self) -> bool {
        self.shell.desktop.behaviour.handheld
            && self.power_key.is_none()
            && !self.locked()
            && !self.idle.pressed_in_the_dark
    }

    pub(crate) fn power_pressed(&mut self, code: Keycode) {
        let waiting = self
            .loop_handle
            .insert_source(Timer::from_duration(HELD_FOR_MENU), |_, (), state| {
                state.power_held_long();
                TimeoutAction::Drop
            })
            .inspect_err(|error| tracing::warn!("the power button's hold is not timed: {error}"))
            .ok();
        let held = PowerHeld { code, waiting };
        if let Some(waiting) = self.power_held.replace(held).and_then(|held| held.waiting) {
            self.loop_handle.remove(waiting);
        }
    }

    fn power_held_long(&mut self) {
        if let Some(held) = &mut self.power_held {
            held.waiting = None;
            self.shell_actions.activate(ShellAction::PowerMenu.name());
        }
    }

    pub(crate) fn power_released(&mut self, code: Keycode) {
        let Some(held) = self.power_held.take_if(|held| held.code == code) else {
            return;
        };
        if let Some(waiting) = held.waiting {
            self.loop_handle.remove(waiting);
            self.power_button();
        }
    }

    fn darken(&mut self) {
        for output in self.shell.outputs.clone() {
            self.set_lit(&output, false);
        }
        self.queue_frame();
    }
}
