//! The on-screen keyboard: the layer surface meridian-keyboard shows its keys
//! on, which Meridian slides up from the bottom of its display and back
//! down. It comes up by itself as a text field comes into use after a finger
//! touched the screen, or after anything in tablet mode; a key pressed on a
//! hardware keyboard sends it down, as does the field going out of use.

use std::time::{Duration, Instant};

use smithay::{
    desktop::{LayerSurface, layer_map_for_output},
    reexports::{
        calloop::{
            RegistrationToken,
            timer::{TimeoutAction, Timer},
        },
        wayland_server::Resource,
    },
};

use crate::{
    animation::Spring,
    control::{Response, Switch},
    layers::stacked,
    state::State,
};
use meridian_motion::Animated;

/// The namespace of its layer surface.
pub const NAMESPACE: &str = "keyboard";
const NEXT_FIELD: Duration = Duration::from_millis(150);

#[derive(Debug)]
pub struct OnScreenKeyboard {
    shown: Animated,
    touched: bool,
    field: bool,
    next_field: Option<RegistrationToken>,
}

impl Default for OnScreenKeyboard {
    fn default() -> Self {
        Self {
            shown: Animated::at(0.0),
            touched: false,
            field: false,
            next_field: None,
        }
    }
}

impl OnScreenKeyboard {
    /// Up, or on its way up.
    pub fn up(&self) -> bool {
        self.shown.target() > 0.0
    }

    /// Down and out of sight.
    pub fn down(&self, now: Instant) -> bool {
        !self.up() && self.shown.done(now)
    }

    pub fn animating(&self, now: Instant) -> bool {
        !self.shown.done(now)
    }

    /// How far below its place its surface, `height` tall, is at `now`.
    pub fn lowered(&self, height: i32, now: Instant) -> i32 {
        let hidden = 1.0 - self.shown.value(now).clamp(0.0, 1.0);
        (hidden * f64::from(height)).round() as i32
    }
}

/// Whether a layer surface shows over the lock screen: the on-screen
/// keyboard, to type the password with, when it is Meridian's own.
pub fn over_lock(surface: &LayerSurface) -> bool {
    surface.namespace() == NAMESPACE
        && surface
            .wl_surface()
            .client()
            .is_some_and(|client| crate::security::unsandboxed(&client))
}

impl State {
    pub(crate) fn keyboard_layer(&self) -> Option<LayerSurface> {
        self.shell.outputs.iter().find_map(|output| {
            stacked(
                &layer_map_for_output(output),
                smithay::wayland::shell::wlr_layer::Layer::Overlay,
            )
            .into_iter()
            .find(|layer| layer.namespace() == NAMESPACE)
        })
    }

    pub(crate) fn show_on_screen_keyboard(&mut self, up: bool) {
        let keyboard = &self.shell.on_screen_keyboard;
        if keyboard.up() == up || up && self.keyboard_layer().is_none() {
            return;
        }
        let spring = self.shell.desktop.animations.travel(Spring::SMOOTH);
        let keyboard = &mut self.shell.on_screen_keyboard;
        keyboard.shown = keyboard
            .shown
            .toward(f64::from(u8::from(up)), spring, Instant::now());
        self.queue_frame();
    }

    pub(crate) fn pressed_by_finger(&mut self, finger: bool) {
        self.shell.on_screen_keyboard.touched = finger;
    }

    pub(crate) fn text_field_in_use(&mut self, in_use: bool) {
        let keyboard = &mut self.shell.on_screen_keyboard;
        if std::mem::replace(&mut keyboard.field, in_use) == in_use {
            return;
        }
        if let Some(waiting) = keyboard.next_field.take() {
            self.loop_handle.remove(waiting);
        }
        if in_use {
            return;
        }
        let timer = self.loop_handle.insert_source(
            Timer::from_duration(NEXT_FIELD),
            |_, (), state: &mut State| {
                state.shell.on_screen_keyboard.next_field = None;
                state.show_on_screen_keyboard(false);
                TimeoutAction::Drop
            },
        );
        match timer {
            Ok(waiting) => self.shell.on_screen_keyboard.next_field = Some(waiting),
            Err(error) => {
                tracing::warn!("the keys wait for no next field: {error}");
                self.show_on_screen_keyboard(false);
            }
        }
    }

    pub(crate) fn text_field_enabled(&mut self) {
        if self.shell.on_screen_keyboard.touched || self.tablet_mode() {
            self.show_on_screen_keyboard(true);
        }
    }

    pub(crate) fn hardware_key_pressed(&mut self) {
        self.pressed_by_finger(false);
        self.show_on_screen_keyboard(false);
    }

    pub(crate) fn on_screen_keyboard_request(&mut self, switch: Option<Switch>) -> Response {
        if let Some(switch) = switch {
            let up = self.shell.on_screen_keyboard.up();
            self.show_on_screen_keyboard(switch.apply(up));
        }
        Response::OnScreenKeyboard {
            shown: self.shell.on_screen_keyboard.up(),
        }
    }
}
