//! The pointer: the surface it is over and where, the buttons held, and
//! any active grab overriding the surfaces beneath it.

use std::sync::Mutex;

use wayland_server::{
    Client, DataInit, DisplayHandle, Resource,
    backend::ClientId,
    protocol::{
        wl_pointer::{self, WlPointer},
        wl_surface::WlSurface,
    },
};

use super::{
    cursor,
    events::{AxisFrame, AxisSource, ButtonState, InputTime},
    menus::Menus,
    serials,
    timestamps::Stamps,
};
use crate::{
    compositor::{Role, get_role, give_role},
    cursor::{CursorIcon, CursorImage},
    dispatch::Requests,
    geometry::{Logical, Point},
    grabs::{MoveGrab, ResizeGrab},
    picking::Picking,
    pointer::BTN_LEFT,
    render::SurfaceHit,
    selection::drag::DragGrab,
    serial::Serial,
    state::State,
};

/// A button press a client heard, by which it may ask to move or resize
/// its window, start a drag or open menus while the button is held.
#[derive(Debug, Clone)]
pub struct Press {
    pub serial: Serial,
    pub focus: Option<SurfaceHit>,
    pub location: Point<f64, Logical>,
}

/// Active pointer grab overriding delivery to the surface beneath it.
pub enum PointerGrab {
    /// Buttons held over a surface, which goes on hearing the pointer
    /// until the last is let go of.
    Click(Option<SurfaceHit>),
    Move(MoveGrab),
    Resize(ResizeGrab),
    Pick(Picking),
    Drag(DragGrab),
    /// Open menus: only the surfaces of their client hear the pointer.
    Menus,
}

#[derive(Debug, Clone, Copy)]
enum After {
    Held,
    Ended { refocus: bool },
}

#[derive(Default)]
pub struct Pointer {
    resources: Vec<WlPointer>,
    focus: Option<SurfaceHit>,
    location: Point<f64, Logical>,
    last_enter: Option<Serial>,
    pressed: Vec<u32>,
    press: Option<Press>,
    grab: Option<(Serial, PointerGrab)>,
}

impl Pointer {
    pub fn current_location(&self) -> Point<f64, Logical> {
        self.location
    }

    pub fn current_focus(&self) -> Option<&WlSurface> {
        self.focus.as_ref().map(|(surface, _)| surface)
    }

    /// The surface it is over, and where that is.
    pub fn focus_hit(&self) -> Option<&SurfaceHit> {
        self.focus.as_ref()
    }

    pub fn last_enter(&self) -> Option<Serial> {
        self.last_enter
    }

    pub fn is_grabbed(&self) -> bool {
        self.grab.is_some()
    }

    pub fn grab(&self) -> Option<&PointerGrab> {
        self.grab.as_ref().map(|(_, grab)| grab)
    }

    pub fn pressed(&self) -> &[u32] {
        &self.pressed
    }

    /// The last button press, held or not.
    pub fn press(&self) -> Option<&Press> {
        self.press.as_ref()
    }

    /// The press `serial` was sent with, while its button and the hold it
    /// gave its client last: buttons still down over the surface pressed,
    /// or over open menus.
    pub fn held_press(&self, serial: Serial) -> Option<&Press> {
        let holding = matches!(
            self.grab(),
            Some(PointerGrab::Click(_) | PointerGrab::Menus)
        );
        self.press
            .as_ref()
            .filter(|press| press.serial == serial && holding && !self.pressed.is_empty())
    }

    fn pointers_of<'a>(&'a self, surface: &'a WlSurface) -> impl Iterator<Item = &'a WlPointer> {
        self.resources
            .iter()
            .filter(move |pointer| pointer.id().same_client_as(&surface.id()))
    }
}

#[derive(Debug, Default)]
pub(super) struct PointerData {
    detents: Mutex<(i32, i32)>,
    pub(super) stamps: Stamps,
}

fn stamp(wl_pointer: &WlPointer, time: InputTime) {
    if let Some(data) = wl_pointer.data::<PointerData>() {
        data.stamps.stamp(time);
    }
}

impl State {
    pub(crate) fn pointer_under(&self) -> Option<SurfaceHit> {
        if self.input_capture.taken() || self.pointer_away {
            None
        } else {
            self.surface_under(self.seat.pointer.location)
        }
    }

    pub(crate) fn pointer_motion(
        &mut self,
        under: Option<SurfaceHit>,
        location: Point<f64, Logical>,
        time: InputTime,
    ) {
        let Some((serial, mut grab)) = self.seat.pointer.grab.take() else {
            self.point_at(under, location, time);
            return;
        };
        let after = match &mut grab {
            PointerGrab::Click(held) => {
                if let (Some((surface, origin)), Some((held, held_origin))) =
                    (&under, held.as_mut())
                    && surface == held
                {
                    *held_origin = *origin;
                }
                let held = held.clone();
                self.point_at(held, location, time);
                After::Held
            }
            PointerGrab::Move(grab) => {
                self.point_at(None, location, time);
                self.drag_window(grab, location);
                After::Held
            }
            PointerGrab::Resize(grab) => {
                self.point_at(None, location, time);
                self.resize_held(grab, location);
                After::Held
            }
            PointerGrab::Pick(_) => {
                self.point_at(None, location, time);
                After::Held
            }
            PointerGrab::Drag(grab) => {
                self.point_at(grab.keep.clone(), location, time);
                self.drag_motion(grab.session, under, location, time.millis());
                After::Held
            }
            PointerGrab::Menus if self.menus_ended() => After::Ended { refocus: true },
            PointerGrab::Menus => {
                let focus = self
                    .held_on_menus(under.as_ref())
                    .or_else(|| self.over_menus(under));
                self.point_at(focus, location, time);
                After::Held
            }
        };
        self.after_grab(serial, grab, after, time);
    }

    pub(crate) fn pointer_button_motion(
        &mut self,
        button: u32,
        state: ButtonState,
        serial: Serial,
        time: InputTime,
    ) {
        let pointer = &mut self.seat.pointer;
        match state {
            ButtonState::Pressed if !pointer.pressed.contains(&button) => {
                pointer.pressed.push(button);
            }
            ButtonState::Pressed => {}
            ButtonState::Released => pointer.pressed.retain(|&held| held != button),
        }
        let released_all = pointer.pressed.is_empty();
        if state == ButtonState::Pressed
            && let Some((surface, _)) = pointer.focus.clone()
        {
            self.text_input_pressed(&surface);
        }
        let pointer = &mut self.seat.pointer;
        let Some((grab_serial, mut grab)) = pointer.grab.take() else {
            if state == ButtonState::Pressed {
                self.note_press(serial);
                let focus = self.seat.pointer.focus.clone();
                self.seat.pointer.grab = Some((serial, PointerGrab::Click(focus)));
            }
            self.send_button(button, state, serial, time);
            return;
        };
        let after = match &mut grab {
            PointerGrab::Click(_) | PointerGrab::Move(_) | PointerGrab::Resize(_) => {
                self.send_button(button, state, serial, time);
                if released_all {
                    After::Ended { refocus: true }
                } else {
                    After::Held
                }
            }
            PointerGrab::Pick(_) => {
                if state == ButtonState::Pressed {
                    if button == BTN_LEFT {
                        self.picked();
                    } else if self.picking() {
                        self.end_pick();
                    }
                }
                if released_all {
                    After::Ended { refocus: true }
                } else {
                    After::Held
                }
            }
            PointerGrab::Drag(grab) => {
                self.send_button(button, state, serial, time);
                if released_all {
                    grab.dropping = true;
                    After::Ended { refocus: true }
                } else {
                    After::Held
                }
            }
            // A press outside the menus' client closes them before it comes
            // here, taken by the shell.
            PointerGrab::Menus => {
                if self.menus_ended() {
                    self.end_grab(grab, time);
                    self.point_at(self.pointer_under(), self.seat.pointer.location, time);
                    if state == ButtonState::Pressed {
                        self.note_press(serial);
                        let focus = self.seat.pointer.focus.clone();
                        self.seat.pointer.grab = Some((serial, PointerGrab::Click(focus)));
                    }
                    self.send_button(button, state, serial, time);
                    return;
                }
                if state == ButtonState::Pressed {
                    self.note_press(serial);
                    let focus = self.seat.pointer.focus.clone();
                    if let Some(menus) = self.seat.menus.as_mut() {
                        menus.held = menus.held.take().or(focus);
                    }
                }
                self.send_button(button, state, serial, time);
                if released_all
                    && let Some(menus) = self.seat.menus.as_mut()
                    && menus.held.take().is_some()
                {
                    let under = self.over_menus(self.pointer_under());
                    self.point_at(under, self.seat.pointer.location, time);
                }
                After::Held
            }
        };
        self.after_grab(grab_serial, grab, after, time);
    }

    fn held_on_menus(&mut self, under: Option<&SurfaceHit>) -> Option<SurfaceHit> {
        let menus = self.seat.menus.as_mut()?;
        let (surface, origin) = menus.held.as_mut().filter(|(held, _)| held.is_alive())?;
        if let Some((over, over_origin)) = under
            && over == surface
        {
            *origin = *over_origin;
        }
        menus.held.clone()
    }

    fn over_menus(&self, under: Option<SurfaceHit>) -> Option<SurfaceHit> {
        let menu = self.open_menus().and_then(Menus::current);
        under
            .filter(|(surface, _)| menu.is_some_and(|menu| menu.id().same_client_as(&surface.id())))
    }

    fn note_press(&mut self, serial: Serial) {
        let pointer = &mut self.seat.pointer;
        pointer.press = Some(Press {
            serial,
            focus: pointer.focus.clone(),
            location: pointer.location,
        });
    }

    fn after_grab(&mut self, serial: Serial, grab: PointerGrab, after: After, time: InputTime) {
        match after {
            // Another grab began meanwhile, ending this one.
            After::Held if self.seat.pointer.grab.is_some() => self.end_grab(grab, time),
            After::Held => self.seat.pointer.grab = Some((serial, grab)),
            After::Ended { refocus } => {
                self.end_grab(grab, time);
                // Menus a drag came out of hold the pointer again.
                if self.seat.pointer.grab.is_none()
                    && let Some(serial) = self.open_menus().map(Menus::serial)
                {
                    self.seat.pointer.grab = Some((serial, PointerGrab::Menus));
                }
                if refocus {
                    let mut under = self.pointer_under();
                    if matches!(self.seat.pointer.grab, Some((_, PointerGrab::Menus))) {
                        under = self.over_menus(under);
                    }
                    self.point_at(under, self.seat.pointer.location, time);
                }
            }
        }
    }

    fn end_grab(&mut self, grab: PointerGrab, _time: InputTime) {
        match grab {
            PointerGrab::Click(_) | PointerGrab::Menus => {}
            PointerGrab::Move(grab) => {
                self.drop_window(grab.window, grab.origin);
                self.follow_display(grab.window);
            }
            PointerGrab::Resize(grab) => {
                let neighbours: Vec<_> = grab.neighbours.iter().map(|&(id, ..)| id).collect();
                self.end_resize(grab.window, &neighbours);
            }
            PointerGrab::Pick(_) => self.end_pick(),
            PointerGrab::Drag(grab) => self.drag_let_go(grab.session, grab.dropping),
        }
    }

    pub(crate) fn set_pointer_grab(&mut self, grab: PointerGrab, serial: Serial, clear: bool) {
        let time = InputTime::now();
        if let Some((_, held)) = self.seat.pointer.grab.take() {
            self.end_grab(held, time);
        }
        self.seat.pointer.grab = Some((serial, grab));
        if clear {
            self.point_at(None, self.seat.pointer.location, time);
        }
    }

    pub(crate) fn unset_pointer_grab(&mut self, time: InputTime) {
        if let Some((_, grab)) = self.seat.pointer.grab.take() {
            self.end_grab(grab, time);
        }
        self.point_at(self.pointer_under(), self.seat.pointer.location, time);
    }

    fn point_at(
        &mut self,
        focus: Option<SurfaceHit>,
        location: Point<f64, Logical>,
        time: InputTime,
    ) {
        let scale = focus.as_ref().map_or(1.0, |(surface, _)| {
            crate::compositor::client_scale_of(surface)
        });
        let pointer = &mut self.seat.pointer;
        pointer.location = location;
        let mut left = None;
        match (focus, pointer.focus.take()) {
            (Some((surface, origin)), Some((old, _))) if surface == old => {
                let at = (location - origin).upscale(scale);
                for wl_pointer in pointer.pointers_of(&surface) {
                    stamp(wl_pointer, time);
                    wl_pointer.motion(time.millis(), at.x, at.y);
                }
                pointer.focus = Some((surface, origin));
            }
            (Some((surface, origin)), old) => {
                if let Some((old, _)) = old {
                    leave(pointer, &old, Serial::next());
                    left = Some(old);
                }
                let serial = Serial::next();
                let at = (location - origin).upscale(scale);
                for wl_pointer in pointer.pointers_of(&surface) {
                    wl_pointer.enter(serial.into(), &surface, at.x, at.y);
                }
                serials::note(&surface, serial);
                pointer.last_enter = Some(serial);
                pointer.focus = Some((surface, origin));
            }
            (None, Some((old, _))) => {
                leave(pointer, &old, Serial::next());
                pointer.last_enter = None;
                left = Some(old);
                self.set_cursor_image(CursorImage::Named(CursorIcon::Default));
            }
            (None, None) => {}
        }
        if let Some(left) = left {
            self.constraint_left(&left);
        }
    }

    fn send_button(&self, button: u32, state: ButtonState, serial: Serial, time: InputTime) {
        let pointer = &self.seat.pointer;
        if let Some((surface, _)) = &pointer.focus {
            for wl_pointer in pointer.pointers_of(surface) {
                stamp(wl_pointer, time);
                wl_pointer.button(serial.into(), time.millis(), button, state.into());
            }
            serials::note(surface, serial);
        }
    }

    pub(crate) fn pointer_axis(&self, frame: AxisFrame) {
        let pointer = &self.seat.pointer;
        if matches!(pointer.grab(), Some(PointerGrab::Pick(_))) {
            return;
        }
        let Some((surface, _)) = &pointer.focus else {
            return;
        };
        let scale = crate::compositor::client_scale_of(surface);
        for wl_pointer in pointer.pointers_of(surface) {
            send_axis(wl_pointer, &frame, scale);
        }
    }

    pub(crate) fn pointer_frame(&self) {
        let pointer = &self.seat.pointer;
        if let Some((surface, _)) = &pointer.focus {
            for wl_pointer in pointer.pointers_of(surface) {
                if wl_pointer.version() >= 5 {
                    wl_pointer.frame();
                }
            }
        }
    }

    pub(crate) fn set_cursor_image(&mut self, image: CursorImage) {
        let kind = match &image {
            CursorImage::Hidden => "hidden",
            CursorImage::Named(_) => "named",
            CursorImage::Surface(_) => "surface",
        };
        self.backend
            .log_event("input", format_args!("cursor {kind}"));
        self.shell.cursor.set(image);
    }

    pub(crate) fn pointer_cursor_allowed(&self, object: &impl Resource, serial: Serial) -> bool {
        let pointer = &self.seat.pointer;
        let ours = |surface: &WlSurface| surface.id().same_client_as(&object.id());
        let holder = match pointer.grab() {
            Some(PointerGrab::Click(held)) => held.as_ref().map(|(surface, _)| surface),
            Some(PointerGrab::Drag(grab)) => Some(grab.origin()),
            _ => None,
        };
        holder.is_some_and(ours)
            || pointer.last_enter == Some(serial) && pointer.current_focus().is_some_and(ours)
    }

    pub(super) fn pointer_bound(&mut self, wl_pointer: WlPointer) {
        let pointer = &self.seat.pointer;
        if let (Some((surface, origin)), Some(serial)) = (&pointer.focus, pointer.last_enter)
            && wl_pointer.id().same_client_as(&surface.id())
        {
            let scale = crate::compositor::client_scale_of(surface);
            let at = (pointer.location - *origin).upscale(scale);
            wl_pointer.enter(serial.into(), surface, at.x, at.y);
            if wl_pointer.version() >= 5 {
                wl_pointer.frame();
            }
        }
        self.seat.pointer.resources.push(wl_pointer);
    }
}

fn leave(pointer: &Pointer, surface: &WlSurface, serial: Serial) {
    if !surface.is_alive() {
        return;
    }
    for wl_pointer in pointer.pointers_of(surface) {
        wl_pointer.leave(serial.into(), surface);
        if wl_pointer.version() >= 5 {
            wl_pointer.frame();
        }
        if let Some(data) = wl_pointer.data::<PointerData>() {
            *data.detents.lock().expect("the pointer's detents") = (0, 0);
        }
    }
    serials::note(surface, serial);
}

fn send_axis(wl_pointer: &WlPointer, frame: &AxisFrame, scale: f64) {
    let version = wl_pointer.version();
    let time = frame.time.millis();
    if version >= 5 {
        if let Some(source) = frame.source {
            let source = match source {
                AxisSource::WheelTilt if version < 6 => AxisSource::Wheel,
                source => source,
            };
            wl_pointer.axis_source(source.into());
        }
        let data = wl_pointer
            .data::<PointerData>()
            .expect("a pointer has its data");
        let mut detents = data.detents.lock().expect("the pointer's detents");
        if let Some((across, down)) = frame.v120 {
            if version >= 8 {
                if across != 0 {
                    wl_pointer.axis_value120(wl_pointer::Axis::HorizontalScroll, across);
                }
                if down != 0 {
                    wl_pointer.axis_value120(wl_pointer::Axis::VerticalScroll, down);
                }
            } else {
                let (carried_across, carried_down) = &mut *detents;
                for (axis, carried, steps) in [
                    (wl_pointer::Axis::HorizontalScroll, carried_across, across),
                    (wl_pointer::Axis::VerticalScroll, carried_down, down),
                ] {
                    *carried += steps;
                    if carried.abs() >= 120 {
                        wl_pointer.axis_discrete(axis, *carried / 120);
                        *carried %= 120;
                    }
                }
            }
        }
        if frame.stop.0 {
            data.stamps.stamp(frame.time);
            wl_pointer.axis_stop(time, wl_pointer::Axis::HorizontalScroll);
            detents.0 = 0;
        }
        if frame.stop.1 {
            data.stamps.stamp(frame.time);
            wl_pointer.axis_stop(time, wl_pointer::Axis::VerticalScroll);
            detents.1 = 0;
        }
    }
    for (axis, amount, direction) in [
        (
            wl_pointer::Axis::HorizontalScroll,
            frame.axis.0,
            frame.relative_direction.0,
        ),
        (
            wl_pointer::Axis::VerticalScroll,
            frame.axis.1,
            frame.relative_direction.1,
        ),
    ] {
        if amount == 0.0 {
            continue;
        }
        if version >= 9 {
            wl_pointer.axis_relative_direction(axis, direction.into());
        }
        stamp(wl_pointer, frame.time);
        wl_pointer.axis(time, axis, amount * scale);
    }
}

impl Requests<WlPointer> for PointerData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WlPointer,
        request: wl_pointer::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let wl_pointer::Request::SetCursor {
            serial,
            surface,
            hotspot_x,
            hotspot_y,
        } = request
        else {
            return;
        };
        if !state.pointer_cursor_allowed(resource, Serial::from(serial)) {
            return;
        }
        let Some(surface) = surface else {
            state.set_cursor_image(CursorImage::Hidden);
            return;
        };
        if give_role(&surface, Role::Cursor).is_err() && get_role(&surface) != Some(Role::Cursor) {
            resource.post_error(wl_pointer::Error::Role, "the surface has another role");
            return;
        }
        let scale = crate::compositor::client_scale_of(&surface);
        let hotspot = Point::<f64, Logical>::from((f64::from(hotspot_x), f64::from(hotspot_y)))
            .downscale(scale)
            .to_i32_round();
        cursor::set_hotspot(&surface, hotspot);
        state.set_cursor_image(CursorImage::Surface(surface));
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &WlPointer) {
        state
            .seat
            .pointer
            .resources
            .retain(|pointer| pointer != resource);
    }
}
