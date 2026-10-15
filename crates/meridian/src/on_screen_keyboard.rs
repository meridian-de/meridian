//! The on-screen keyboard: the layer surface meridian-keyboard shows its keys
//! on, which Meridian slides up from the bottom of its display and back
//! down. It comes up by itself as a text field comes into use after a finger
//! touched the screen, or after anything in tablet mode; a key pressed on a
//! hardware keyboard sends it down, as does the field going out of use.
//!
//! As it comes up the window in use glides up with it, unresized, until the
//! text cursor is above the keys; once it is up, the room it takes comes off
//! what windows may fill, and windows filling the display are fitted above
//! it, each shown where it glided to until its client has drawn it fitted.
//! Going down it gives the room back, and a floating window glides back.
//! Made a small floating keyboard, no longer along the whole bottom, it takes
//! no room and moves no window.

use std::{
    cell::Cell,
    time::{Duration, Instant},
};

use smithay::{
    desktop::{LayerSurface, layer_map_for_output},
    output::Output,
    reexports::{
        calloop::{
            RegistrationToken,
            timer::{TimeoutAction, Timer},
        },
        wayland_server::Resource,
    },
    utils::Point,
    wayland::shell::wlr_layer::Anchor,
};

use crate::{
    animation::{Kind, Spring},
    control::{Response, Switch},
    layers::{layer_geometry, stacked, usable_area},
    shell::output_area,
    state::State,
    window::WindowId,
};
use meridian_motion::Animated;

/// The namespace of its layer surface.
pub const NAMESPACE: &str = "keyboard";
const ABOVE_CURSOR: i32 = 16;
const NEXT_FIELD: Duration = Duration::from_millis(150);
/// How long the keys keep a height before windows are fitted to it, so a
/// height dragged is not fitted to frame by frame.
const ROOM_SETTLES: Duration = Duration::from_millis(250);

#[derive(Debug, Default)]
struct KeyboardRoom(Cell<i32>);

/// How much of the bottom of `output` the keys take.
pub fn keyboard_room(output: &Output) -> i32 {
    output
        .user_data()
        .get::<KeyboardRoom>()
        .map_or(0, |room| room.0.get())
}

#[derive(Debug)]
pub struct OnScreenKeyboard {
    shown: Animated,
    touched: bool,
    field: bool,
    next_field: Option<RegistrationToken>,
    glided: Option<(WindowId, i32)>,
    roomed: Option<Output>,
    settling: Option<(RegistrationToken, i32)>,
}

impl Default for OnScreenKeyboard {
    fn default() -> Self {
        Self {
            shown: Animated::at(0.0),
            touched: false,
            field: false,
            next_field: None,
            glided: None,
            roomed: None,
            settling: None,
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

    /// How far below its place its surface, `height` tall and `above` the
    /// bottom of its display, is at `now`.
    pub fn lowered(&self, height: i32, above: i32, now: Instant) -> i32 {
        let hidden = 1.0 - self.shown.value(now).clamp(0.0, 1.0);
        (hidden * f64::from(height + above)).round() as i32
    }
}

fn docked(surface: &LayerSurface) -> bool {
    surface
        .cached_state()
        .anchor
        .contains(Anchor::LEFT | Anchor::RIGHT)
}

fn set_room(output: &Output, height: i32) {
    output.user_data().insert_if_missing(KeyboardRoom::default);
    if let Some(room) = output.user_data().get::<KeyboardRoom>() {
        room.0.set(height);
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
        if up {
            self.glide_out_of_the_way();
            self.make_room_once_up();
        } else {
            self.make_room(None);
            self.glide_back();
        }
        self.queue_frame();
    }

    fn keys_place(&self) -> Option<(Output, i32)> {
        self.shell.outputs.iter().find_map(|output| {
            let map = layer_map_for_output(output);
            let layer = map
                .layers()
                .find(|layer| layer.namespace() == NAMESPACE && docked(layer))?;
            Some((output.clone(), layer_geometry(&map, layer)?.size.h))
        })
    }

    pub(crate) fn keyboard_committed(&mut self) {
        let keyboard = &self.shell.on_screen_keyboard;
        if !keyboard.up() || keyboard.animating(Instant::now()) {
            return;
        }
        let place = self.keys_place();
        let roomed = keyboard
            .roomed
            .as_ref()
            .map(|output| (output, keyboard_room(output)));
        if roomed == place.as_ref().map(|(output, height)| (output, *height)) {
            return;
        }
        let Some(height) = place.as_ref().map(|(_, height)| *height) else {
            self.glide_back();
            self.make_room(None);
            return;
        };
        // Committed again only as it is drawn, it keeps the wait it started.
        match self.shell.on_screen_keyboard.settling.take() {
            Some((waiting, settling)) if settling == height => {
                self.shell.on_screen_keyboard.settling = Some((waiting, settling));
                return;
            }
            Some((waiting, _)) => self.loop_handle.remove(waiting),
            None => {}
        }
        let timer = self.loop_handle.insert_source(
            Timer::from_duration(ROOM_SETTLES),
            |_, (), state: &mut State| {
                state.shell.on_screen_keyboard.settling = None;
                if state.shell.on_screen_keyboard.up() {
                    let place = state.keys_place();
                    state.make_room(place);
                }
                TimeoutAction::Drop
            },
        );
        match timer {
            Ok(waiting) => self.shell.on_screen_keyboard.settling = Some((waiting, height)),
            Err(error) => {
                tracing::warn!("the keys' height does not settle: {error}");
                self.make_room(place);
            }
        }
    }

    fn glide_out_of_the_way(&mut self) {
        let Some(id) = self.focused() else {
            return;
        };
        let Some((output, height)) = self.keys_place() else {
            return;
        };
        let Some(window) = self.shell.window(id) else {
            return;
        };
        let area = output_area(&output);
        let keys_top = area.loc.y + area.size.h - height;
        let frame = window.frame();
        let (top, bottom) = self
            .shell
            .text_input
            .cursor()
            .filter(|(surface, _)| surface == window.wl_surface())
            .and_then(|(surface, cursor)| {
                let at = self.shell.surface_origin(&surface)? + cursor.loc;
                Some((at.y, at.y + cursor.size.h + ABOVE_CURSOR))
            })
            .unwrap_or((frame.loc.y, frame.loc.y + frame.size.h));
        let highest = (top - usable_area(&output).loc.y).max(0);
        let offset = (bottom - keys_top).clamp(0, highest);
        if offset == 0 {
            return;
        }
        self.move_window_by(id, -offset);
        self.shell.on_screen_keyboard.glided = Some((id, offset));
    }

    fn glide_back(&mut self) {
        let Some((id, offset)) = self.shell.on_screen_keyboard.glided.take() else {
            return;
        };
        if self.shell.window(id).is_some_and(|window| !window.fitted()) {
            self.move_window_by(id, offset);
        }
    }

    fn move_window_by(&mut self, id: WindowId, dy: i32) {
        let now = Instant::now();
        let Some(window) = self.shell.window(id) else {
            return;
        };
        let from = window.pose(now);
        let floating = window.floating;
        let Some(window) = self.shell.window_mut(id) else {
            return;
        };
        window.location += Point::from((0, dy));
        if let Some(mut floating) = floating.filter(|_| !window.fitted()) {
            floating.loc.y += dy;
            window.floating = Some(floating);
        }
        let to = window.target_pose();
        let motion = self.shell.motion(Kind::Reshape, from, Some(to));
        if let Some(window) = self.shell.window_mut(id) {
            window.set_out(motion.as_ref());
        }
    }

    fn make_room_once_up(&mut self) {
        let wait = self
            .shell
            .on_screen_keyboard
            .shown
            .ends()
            .saturating_duration_since(Instant::now());
        let timer = self
            .loop_handle
            .insert_source(Timer::from_duration(wait), |_, (), state| {
                if state.shell.on_screen_keyboard.up() {
                    let place = state.keys_place();
                    state.make_room(place);
                }
                TimeoutAction::Drop
            });
        if let Err(error) = timer {
            tracing::warn!("the keys take no room: {error}");
        }
    }

    fn make_room(&mut self, room: Option<(Output, i32)>) {
        let before = self.shell.on_screen_keyboard.roomed.take();
        if let Some(output) = &before {
            set_room(output, 0);
        }
        if let Some((output, height)) = &room {
            set_room(output, *height);
            self.shell.on_screen_keyboard.roomed = Some(output.clone());
        }
        let outputs: Vec<Output> = before
            .into_iter()
            .chain(room.map(|(output, _)| output))
            .collect();
        let filling: Vec<WindowId> = self
            .shell
            .windows
            .iter()
            .filter(|window| {
                window
                    .filling()
                    .is_some_and(|output| outputs.contains(output))
            })
            .map(|window| window.id)
            .collect();
        for id in filling {
            self.refit_when_drawn(id);
        }
    }

    pub(crate) fn keyboard_gone(&mut self) {
        self.shell.on_screen_keyboard.shown = Animated::at(0.0);
        self.make_room(None);
        self.glide_back();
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
