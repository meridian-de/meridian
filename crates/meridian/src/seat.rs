//! The seat: its keyboard, pointer, touch and tablets, and what clients
//! ask of them.

pub mod constraints;
pub mod cursor;
pub mod cursor_shape;
pub mod events;
pub mod gestures;
pub mod keyboard;
pub mod menus;
pub mod pointer;
pub mod relative_pointer;
pub mod serials;
pub mod shortcuts_inhibit;
pub mod tablet;
pub mod timestamps;
pub mod touch;
pub mod virtual_keyboard;
pub mod warp;

use std::io;

use wayland_protocols::wp::relative_pointer::zv1::server::zwp_relative_pointer_v1::ZwpRelativePointerV1;
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource,
    backend::ClientId,
    protocol::{
        wl_seat::{self, Capability, WlSeat},
        wl_surface::WlSurface,
    },
};

use self::{
    constraints::Constraint,
    gestures::Gestures,
    keyboard::{Keyboard, KeyboardData, XkbConfig},
    menus::Menus,
    pointer::{Pointer, PointerData},
    touch::{Touch, TouchData},
};
use crate::{
    dispatch::{Binds, Requests},
    serial::Serial,
    state::State,
};

const VERSION: u32 = 9;
const NAME: &str = "seat0";

pub struct Seat {
    resources: Vec<WlSeat>,
    pub keyboard: Keyboard,
    pub pointer: Pointer,
    pub touch: Touch,
    has_touch: bool,
    pub gestures: Gestures,
    pub relative_pointers: Vec<ZwpRelativePointerV1>,
    pub constraints: Vec<Constraint>,
    pub menus: Option<Menus>,
    /// Menus dismissed whose clients have not destroyed them yet: one
    /// asked to open from them is dismissed at once.
    pub dismissed_menus: Vec<crate::xdg::Popup>,
}

impl Seat {
    pub fn new(config: XkbConfig<'_>, rate: i32, delay: i32) -> io::Result<Self> {
        Ok(Self {
            resources: Vec::new(),
            keyboard: Keyboard::new(config, rate, delay)?,
            pointer: Pointer::default(),
            touch: Touch::default(),
            has_touch: false,
            gestures: Gestures::default(),
            relative_pointers: Vec::new(),
            constraints: Vec::new(),
            menus: None,
            dismissed_menus: Vec::new(),
        })
    }

    fn capabilities(&self) -> Capability {
        let mut capabilities = Capability::Keyboard | Capability::Pointer;
        if self.has_touch {
            capabilities |= Capability::Touch;
        }
        capabilities
    }

    /// Tells clients whether there is touch.
    pub fn set_touch(&mut self, has_touch: bool) {
        if self.has_touch == has_touch {
            return;
        }
        self.has_touch = has_touch;
        let capabilities = self.capabilities();
        for seat in &self.resources {
            seat.capabilities(capabilities);
        }
    }
}

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WlSeat, _>(VERSION, SeatGlobal);
}

impl State {
    pub(crate) fn keyboard_focus(&self) -> Option<WlSurface> {
        self.seat.keyboard.current_focus().cloned()
    }

    pub(crate) fn newest_press(&self) -> Option<(Serial, &WlSurface)> {
        let seat = &self.seat;
        let pointer = seat.pointer.press().and_then(|press| {
            press
                .focus
                .as_ref()
                .map(|(surface, _)| (press.serial, surface))
        });
        let keyboard = seat
            .keyboard
            .last_press()
            .map(|(serial, surface)| (*serial, surface));
        let touch = seat
            .touch
            .last_down()
            .map(|(serial, surface)| (*serial, surface));
        let tools = self
            .tool_presses()
            .map(|(serial, surface)| (*serial, surface));
        pointer
            .into_iter()
            .chain(keyboard)
            .chain(touch)
            .chain(tools)
            .reduce(|newest, press| {
                if press.0.is_no_older_than(newest.0) {
                    press
                } else {
                    newest
                }
            })
    }
}

#[derive(Debug)]
struct SeatGlobal;

impl Binds<WlSeat> for SeatGlobal {
    fn bind(
        &self,
        state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WlSeat>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let seat = data_init.init(resource, SeatData);
        seat.capabilities(state.seat.capabilities());
        if seat.version() >= 2 {
            seat.name(NAME.to_owned());
        }
        state.seat.resources.push(seat);
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

#[derive(Debug)]
struct SeatData;

impl Requests<WlSeat> for SeatData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &WlSeat,
        request: wl_seat::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wl_seat::Request::GetPointer { id } => {
                let pointer = data_init.init(id, PointerData::default());
                state.pointer_bound(pointer);
            }
            wl_seat::Request::GetKeyboard { id } => {
                let keyboard = data_init.init(id, KeyboardData::default());
                state.keyboard_bound(keyboard);
            }
            wl_seat::Request::GetTouch { id } => {
                let touch = data_init.init(id, TouchData::default());
                state.touch_bound(touch);
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &WlSeat) {
        state.seat.resources.retain(|seat| seat != resource);
    }
}
