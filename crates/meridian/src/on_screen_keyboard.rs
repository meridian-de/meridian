//! The on-screen keyboard: the layer surface meridian-keyboard shows its keys
//! on, which is there at once as it comes up and fades out going down, as
//! menus do. Unless set not to, it comes up by itself only as a text
//! field's app asks for it; a field with keys of its own gets none. A key
//! pressed on a hardware keyboard sends it down, as does the field going
//! out of use, or a field of another app coming into use that does not want
//! it.
//!
//! A finger in from a side edge pulls the keys in with it, floating for
//! that showing whatever their mode, to their place or back out as it lets
//! go; dragged partly off a side edge, they slide out past it going down.
//! It is how apps that cannot ask for the keys get them.
//!
//! Up, the room it takes comes off what windows may fill, and windows
//! filling the display are fitted above it; a floating window in use moves
//! up as far as keeps its text cursor above the keys. Going down it gives
//! the room back, and a floating window moved goes back. Made a small
//! floating keyboard, no longer along the whole bottom, it takes no room and
//! moves no window.

use std::{
    sync::atomic::{AtomicI32, Ordering},
    time::{Duration, Instant},
};

use crate::{
    animation::{Kind, Spring},
    control::{Event, Response, Switch},
    geometry::{Logical, Point, Rectangle, Size},
    layers::{Layer, LayerSurface, layer_geometry, map_of, stacked, usable_area},
    outputs::Output,
    shell::output_area,
    state::State,
    window::WindowId,
};
use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_surface_v1::Anchor;
use wayland_server::{Resource, backend::ObjectId, protocol::wl_surface::WlSurface};

use meridian_motion::Animated;

/// The namespace of its layer surface.
pub const NAMESPACE: &str = "keyboard";
const ABOVE_CURSOR: i32 = 16;
const NEXT_FIELD: Duration = Duration::from_millis(150);
/// How long the keys keep a height before windows are fitted to it, so a
/// height dragged is not fitted to frame by frame.
const ROOM_SETTLES: Duration = Duration::from_millis(250);

#[derive(Debug, Default)]
struct KeyboardRoom(AtomicI32);

/// How much of the bottom of `output` the keys take.
pub fn keyboard_room(output: &Output) -> i32 {
    output
        .user_data()
        .get::<KeyboardRoom>()
        .map_or(0, |room| room.0.load(Ordering::Relaxed))
}

#[derive(Debug)]
pub struct OnScreenKeyboard {
    shown: Animated,
    field: Option<ObjectId>,
    last_field: Option<ObjectId>,
    next_field: Option<RegistrationToken>,
    moved: Option<(WindowId, i32)>,
    roomed: Option<Output>,
    settling: Option<(RegistrationToken, i32)>,
    docked: Option<Output>,
    pull: Option<Pull>,
}

#[derive(Debug)]
struct Pull {
    output: Output,
    from_left: bool,
    held: Option<f64>,
    slid: Animated,
    out: bool,
    floated: bool,
}

impl Pull {
    fn held_slid(&self, x: f64, place: Rectangle<i32, Logical>) -> f64 {
        let place = place.to_f64();
        if self.from_left {
            (x - place.loc.x - place.size.w).min(0.0)
        } else {
            (x - place.loc.x).max(0.0)
        }
    }

    fn out_slid(&self, place: Rectangle<i32, Logical>, area: Size<i32, Logical>) -> f64 {
        f64::from(if self.from_left {
            -(place.loc.x + place.size.w)
        } else {
            area.w - place.loc.x
        })
    }
}

impl Default for OnScreenKeyboard {
    fn default() -> Self {
        Self {
            shown: Animated::at(0.0),
            field: None,
            last_field: None,
            next_field: None,
            moved: None,
            roomed: None,
            settling: None,
            docked: None,
            pull: None,
        }
    }
}

impl OnScreenKeyboard {
    /// Whether the keys are up: shown, and not sliding out.
    pub fn up(&self) -> bool {
        self.shown.target() > 0.0 && !self.pull.as_ref().is_some_and(|pull| pull.out)
    }

    pub fn animating(&self, now: Instant) -> bool {
        !self.shown.done(now)
            || self
                .pull
                .as_ref()
                .is_some_and(|pull| pull.held.is_none() && !pull.slid.done(now))
    }

    /// How far across from their place the keys' `surface` on `output` is
    /// drawn at `now`, in logical pixels; none, pulled in from a side edge,
    /// while they are still laid out along the bottom, which they leave for
    /// floating.
    pub fn slid(&self, surface: &LayerSurface, output: &Output, now: Instant) -> Option<f64> {
        let Some(pull) = self.pull.as_ref().filter(|pull| pull.output == *output) else {
            return Some(0.0);
        };
        if docked(surface) {
            return None;
        }
        let place = layer_geometry(surface)?;
        Some(match pull.held {
            Some(x) => pull.held_slid(x, place),
            None => pull.slid.value(now),
        })
    }

    /// Lets go of keys pulled in once they are gone: slid out, or faded.
    pub fn finish(&mut self, now: Instant) {
        let Some(pull) = &self.pull else {
            return;
        };
        if pull.out && pull.slid.done(now) {
            self.shown = Animated::at(0.0);
            self.pull = None;
        } else if self.shown.target() == 0.0 && self.shown.done(now) {
            self.pull = None;
        }
    }

    /// How far it shows at `now`, fading out as it goes down.
    pub fn alpha(&self, now: Instant) -> f32 {
        self.shown.value(now).clamp(0.0, 1.0) as f32
    }

    /// Whether the keys are up docked on `output`, where the dock gives
    /// them its place.
    pub fn docked_on(&self, output: &Output) -> bool {
        self.up() && self.docked.as_ref() == Some(output)
    }

    /// How far the dock on `output` shows at `now`: not at all under keys
    /// docked there, coming back as they fade out.
    pub fn dock_alpha(&self, output: &Output, now: Instant) -> f32 {
        if self.docked.as_ref() == Some(output) {
            1.0 - self.alpha(now)
        } else {
            1.0
        }
    }
}

/// Docked along the full bottom edge of its display (false when floating).
pub fn docked(surface: &LayerSurface) -> bool {
    surface
        .asked()
        .anchor
        .contains(Anchor::Left | Anchor::Right)
}

fn set_room(output: &Output, height: i32) {
    output.user_data().insert_if_missing(KeyboardRoom::default);
    let changed = output
        .user_data()
        .get::<KeyboardRoom>()
        .is_some_and(|room| room.0.swap(height, Ordering::Relaxed) != height);
    if changed {
        map_of(output).arrange(output);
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
            stacked(&map_of(output), Layer::Overlay)
                .into_iter()
                .find(|layer| layer.namespace() == NAMESPACE)
        })
    }

    pub(crate) fn show_on_screen_keyboard(&mut self, up: bool) {
        let keyboard = &self.shell.on_screen_keyboard;
        if keyboard.up() == up || up && self.keyboard_layer().is_none() {
            return;
        }
        if !up && self.slide_keys_out() {
            self.queue_frame();
            return;
        }
        if up {
            let keyboard = &mut self.shell.on_screen_keyboard;
            keyboard.pull.take_if(|pull| pull.out);
            keyboard.shown = Animated::at(1.0);
            self.move_out_of_the_way();
            let place = self.keys_place();
            self.make_room(place);
        } else {
            let spring = self.shell.desktop.animations.spring(Spring::SWIFT);
            let keyboard = &mut self.shell.on_screen_keyboard;
            keyboard.shown = keyboard.shown.toward(0.0, spring, Instant::now());
            self.make_room(None);
            self.move_back();
        }
        self.queue_frame();
    }

    fn slide_keys_out(&mut self) -> bool {
        let Some(layer) = self.keyboard_layer() else {
            return false;
        };
        let Some(pull) = self.shell.on_screen_keyboard.pull.as_mut() else {
            return false;
        };
        let (Some(place), area) = (layer_geometry(&layer), output_area(&pull.output).size) else {
            return false;
        };
        let (left, right) = (place.loc.x < 0, place.loc.x + place.size.w > area.w);
        if docked(&layer) || left == right {
            return false;
        }
        pull.from_left = left;
        pull.held = None;
        pull.out = true;
        let spring = self.shell.desktop.animations.spring(Spring::SWIFT);
        pull.slid = Animated::at(0.0).toward(pull.out_slid(place, area), spring, Instant::now());
        true
    }

    pub(crate) fn keys_pull_begin(&mut self, output: Output, from_left: bool, x: f64) {
        self.shell.on_screen_keyboard.pull = Some(Pull {
            output,
            from_left,
            held: Some(x),
            slid: Animated::at(0.0),
            out: false,
            floated: false,
        });
        self.show_on_screen_keyboard(true);
    }

    pub(crate) fn keys_pull_follow(&mut self, x: f64) {
        if let Some(pull) = self.shell.on_screen_keyboard.pull.as_mut() {
            pull.held = Some(x);
            self.queue_frame();
        }
    }

    pub(crate) fn keys_pull_let_go(&mut self, cancelled: bool) {
        let layer = self.keyboard_layer();
        let spring = self.shell.desktop.animations.spring(Spring::SWIFT);
        let Some(pull) = self.shell.on_screen_keyboard.pull.as_mut() else {
            return;
        };
        let Some(x) = pull.held.take() else {
            return;
        };
        let area = output_area(&pull.output).size;
        let floating = layer.filter(|layer| !docked(layer));
        let Some(place) = floating.as_ref().and_then(layer_geometry) else {
            // Gone before they were laid out floating, they never showed.
            pull.out = true;
            pull.slid = Animated::at(0.0);
            self.queue_frame();
            return;
        };
        let came_in = if pull.from_left {
            x
        } else {
            f64::from(area.w) - x
        };
        let stays = !cancelled && came_in >= f64::from(place.size.w) / 3.0;
        let to = if stays {
            0.0
        } else {
            pull.out_slid(place, area)
        };
        pull.out = !stays;
        pull.slid = Animated::at(pull.held_slid(x, place)).toward(to, spring, Instant::now());
        self.queue_frame();
    }

    fn keys_place(&self) -> Option<(Output, i32)> {
        if self.shell.on_screen_keyboard.pull.is_some() {
            return None;
        }
        self.shell.outputs.iter().find_map(|output| {
            let map = map_of(output);
            let layer = map
                .layers()
                .find(|layer| layer.namespace() == NAMESPACE && docked(layer))?;
            Some((output.clone(), layer_geometry(layer)?.size.h))
        })
    }

    pub(crate) fn keyboard_committed(&mut self) {
        let docked = self.keyboard_layer().is_some_and(|layer| docked(&layer));
        let keyboard = &mut self.shell.on_screen_keyboard;
        if let Some(pull) = &mut keyboard.pull {
            if !docked {
                pull.floated = true;
            } else if pull.floated && !pull.out {
                keyboard.pull = None;
            }
        }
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
            self.move_back();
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

    fn move_out_of_the_way(&mut self) {
        let Some(id) = self.focused() else {
            return;
        };
        let Some((output, height)) = self.keys_place() else {
            return;
        };
        // A window filling its display is fitted above the keys instead.
        let Some(window) = self.shell.window(id).filter(|window| !window.fitted()) else {
            return;
        };
        // The keys up for a field of another app, as the shell's Search,
        // are not the window's to make room for.
        let app = |surface: &WlSurface| surface.client().map(|client| client.id());
        if self
            .shell
            .text_input
            .field_surface()
            .is_some_and(|field| app(field) != app(window.wl_surface()))
        {
            return;
        }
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
        self.shell.on_screen_keyboard.moved = Some((id, offset));
    }

    fn move_back(&mut self) {
        let Some((id, offset)) = self.shell.on_screen_keyboard.moved.take() else {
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

    fn make_room(&mut self, room: Option<(Output, i32)>) {
        let before = self.shell.on_screen_keyboard.roomed.take();
        if let Some(output) = &before {
            set_room(output, 0);
        }
        if let Some((output, height)) = &room {
            set_room(output, *height);
            self.shell.on_screen_keyboard.roomed = Some(output.clone());
            self.shell.on_screen_keyboard.docked = Some(output.clone());
        } else if self.shell.on_screen_keyboard.up() {
            self.shell.on_screen_keyboard.docked = None;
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
        self.move_back();
    }

    pub(crate) fn text_field_in_use(&mut self, field: Option<ObjectId>) {
        let keyboard = &mut self.shell.on_screen_keyboard;
        if keyboard.field == field {
            return;
        }
        if let Some(waiting) = keyboard.next_field.take() {
            self.loop_handle.remove(waiting);
        }
        let next = field
            .as_ref()
            .zip(keyboard.last_field.as_ref())
            .is_some_and(|(field, last)| field.same_client_as(last));
        keyboard.field.clone_from(&field);
        if field.is_some() {
            keyboard.last_field = field;
        }
        if next || !keyboard.up() || self.shell.desktop.behaviour.on_screen_keyboard_pinned {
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

    pub(crate) fn keys_asked(&mut self, id: &ObjectId, up: bool) {
        if self.shell.on_screen_keyboard.field.as_ref() != Some(id) {
            return;
        }
        if !up {
            self.keys_not_wanted();
        } else if self.shell.desktop.behaviour.on_screen_keyboard_opens
            && !self.shell.text_input.active_has_own_keys()
        {
            self.keys_wanted();
        }
    }

    fn keys_wanted(&mut self) {
        if let Some(waiting) = self.shell.on_screen_keyboard.next_field.take() {
            self.loop_handle.remove(waiting);
        }
        self.show_on_screen_keyboard(true);
    }

    /// The keys go down, the field in use not wanting them, unless pinned
    /// up.
    pub(crate) fn keys_not_wanted(&mut self) {
        if self.shell.desktop.behaviour.on_screen_keyboard_pinned {
            return;
        }
        if let Some(waiting) = self.shell.on_screen_keyboard.next_field.take() {
            self.loop_handle.remove(waiting);
        }
        self.show_on_screen_keyboard(false);
    }

    /// A key pressed on a hardware keyboard, which types instead, unless
    /// the keys are pinned up.
    pub(crate) fn hardware_key_pressed(&mut self) {
        if !self.shell.desktop.behaviour.on_screen_keyboard_pinned {
            self.show_on_screen_keyboard(false);
        }
    }

    pub(crate) fn on_screen_keyboard_event(&self) -> Event {
        let keyboard = &self.shell.on_screen_keyboard;
        let roomed = keyboard
            .roomed
            .as_ref()
            .filter(|_| keyboard.up())
            .map(|output| (output.name(), keyboard_room(output)));
        Event::OnScreenKeyboard {
            shown: keyboard.up(),
            available: self.keyboard_layer().is_some(),
            height: roomed.as_ref().map_or(0, |(_, height)| *height),
            output: roomed.map(|(output, _)| output),
            floating: keyboard.pull.is_some(),
        }
    }

    pub(crate) fn on_screen_keyboard_request(&mut self, switch: Option<Switch>) -> Response {
        if let Some(switch) = switch {
            let up = self.shell.on_screen_keyboard.up();
            if switch.apply(up) {
                self.keys_wanted();
            } else {
                self.show_on_screen_keyboard(false);
            }
        }
        Response::OnScreenKeyboard {
            shown: self.shell.on_screen_keyboard.up(),
        }
    }
}
