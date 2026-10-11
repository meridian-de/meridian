//! input-method-v2: the program composing text for the field in use, the
//! keys it takes while it holds the keyboard, and its popups of
//! candidates, shown under the text cursor.

use smithay::{
    backend::{
        input::{InputTime, KeyState, Keycode},
        renderer::utils::with_renderer_surface_state,
    },
    desktop::{WindowSurfaceType, layer_map_for_output},
    input::{
        SeatHandler,
        keyboard::{GrabStartData, KeyboardGrab, KeyboardInnerHandle, KeymapFile, ModifiersState},
    },
    reexports::{
        wayland_protocols_misc::zwp_input_method_v2::server::{
            zwp_input_method_keyboard_grab_v2::{self, ZwpInputMethodKeyboardGrabV2},
            zwp_input_method_manager_v2::{self, ZwpInputMethodManagerV2},
            zwp_input_method_v2::{self, ZwpInputMethodV2},
            zwp_input_popup_surface_v2::{self, ZwpInputPopupSurfaceV2},
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource,
            backend::ClientId,
            protocol::{wl_keyboard::KeymapFormat, wl_surface::WlSurface},
        },
    },
    utils::{Logical, Point, Rectangle, SERIAL_COUNTER, Serial},
    wayland::{Dispatch2, GlobalDispatch2, compositor},
};
use tracing::warn;

use super::{Composed, Said};
use crate::{
    render::SurfaceHit,
    security::unsandboxed,
    shell::output_area,
    state::{Shell, State},
};

const POPUP_ROLE: &str = "zwp_input_popup_surface_v2";

#[derive(Debug)]
pub(super) struct Method {
    pub(super) object: ZwpInputMethodV2,
    pub(super) done: u32,
    pub(super) told_active: bool,
    pub(super) told: Said,
    composing: Composed,
    grab: Option<ZwpInputMethodKeyboardGrabV2>,
    pub(super) popups: Vec<Popup>,
}

/// A popup of the input method's, shown by the text cursor of the field in
/// use.
#[derive(Debug, Clone)]
pub struct Popup {
    role: ZwpInputPopupSurfaceV2,
    pub surface: WlSurface,
    told: Option<Rectangle<i32, Logical>>,
}

pub(super) fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwpInputMethodManagerV2, _>(1, ManagerGlobal);
}

/// A popup of the input method's where it goes.
pub struct Placed<'a> {
    pub popup: &'a Popup,
    /// Where it is in the layout.
    pub place: Rectangle<i32, Logical>,
    /// Where the text cursor is, relative to it.
    pub cursor: Rectangle<i32, Logical>,
}

impl Shell {
    /// Where the input method's popups go in the layout: under the text
    /// cursor, over it where there is no room below on its display, and
    /// kept on the display across.
    pub fn method_popups(&self) -> Vec<Placed<'_>> {
        let Some(cursor) = self.text_input.cursor().and_then(|(surface, cursor)| {
            Some(Rectangle::new(
                self.surface_origin(&surface)? + cursor.loc,
                cursor.size,
            ))
        }) else {
            return Vec::new();
        };
        let area = self
            .outputs
            .iter()
            .map(output_area)
            .find(|area| area.contains(cursor.loc))
            .unwrap_or(cursor);
        self.text_input
            .popups()
            .iter()
            .filter_map(|popup| {
                let size =
                    with_renderer_surface_state(&popup.surface, |surface| surface.surface_size())
                        .flatten()?;
                let below = cursor.loc.y + cursor.size.h;
                let fits_below = below + size.h <= area.loc.y + area.size.h;
                let y = if fits_below || cursor.loc.y - size.h < area.loc.y {
                    below
                } else {
                    cursor.loc.y - size.h
                };
                let x = cursor
                    .loc
                    .x
                    .min(area.loc.x + area.size.w - size.w)
                    .max(area.loc.x);
                let place = Rectangle::new((x, y).into(), size);
                Some(Placed {
                    popup,
                    place,
                    cursor: Rectangle::new(cursor.loc - place.loc, cursor.size),
                })
            })
            .collect()
    }

    /// The input method's popup at a point in the layout, which takes what
    /// the pointer or a finger does there without the keyboard moving.
    pub fn method_popup_under(&self, point: Point<f64, Logical>) -> Option<SurfaceHit> {
        self.method_popups()
            .into_iter()
            .find(|placed| placed.place.to_f64().contains(point))
            .map(|placed| (placed.popup.surface.clone(), placed.place.loc.to_f64()))
    }

    pub(crate) fn surface_origin(&self, surface: &WlSurface) -> Option<Point<i32, Logical>> {
        if let Some(window) = self.window_by_surface(surface) {
            return Some(window.content_origin() - window.surface.geometry().loc);
        }
        self.outputs.iter().find_map(|output| {
            let map = layer_map_for_output(output);
            let layer = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)?;
            let geometry = map.layer_geometry(layer)?;
            Some(output.current_location() + geometry.loc - layer.geometry().loc)
        })
    }
}

impl State {
    pub(crate) fn place_method_popups(&mut self) {
        let placed: Vec<(ZwpInputPopupSurfaceV2, Rectangle<i32, Logical>)> = self
            .shell
            .method_popups()
            .into_iter()
            .filter(|placed| placed.popup.told != Some(placed.cursor))
            .map(|placed| (placed.popup.role.clone(), placed.cursor))
            .collect();
        let Some(method) = &mut self.shell.text_input.method else {
            return;
        };
        for (role, relative) in placed {
            role.text_input_rectangle(
                relative.loc.x,
                relative.loc.y,
                relative.size.w,
                relative.size.h,
            );
            if let Some(popup) = method.popups.iter_mut().find(|popup| popup.role == role) {
                popup.told = Some(relative);
            }
        }
        self.queue_frame();
    }

    pub(crate) fn method_popup_committed(&mut self, surface: &WlSurface) {
        let ours = self
            .shell
            .text_input
            .popups()
            .iter()
            .any(|popup| popup.surface == *surface);
        if ours {
            self.place_method_popups();
        }
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<ZwpInputMethodManagerV2, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpInputMethodManagerV2>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<ZwpInputMethodManagerV2, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwpInputMethodManagerV2,
        request: zwp_input_method_manager_v2::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let zwp_input_method_manager_v2::Request::GetInputMethod { input_method, .. } = request
        else {
            return;
        };
        let object = data_init.init(input_method, MethodData);
        // One for the seat: another made meanwhile is told it cannot be.
        if state.shell.text_input.method.is_some() {
            object.unavailable();
            return;
        }
        state.shell.text_input.method = Some(Method {
            object,
            done: 0,
            told_active: false,
            told: Said::default(),
            composing: Composed::default(),
            grab: None,
            popups: Vec::new(),
        });
        // A field in use already is the method's at once.
        if state.shell.text_input.active.is_some() {
            state.tell_method();
        }
    }
}

#[derive(Debug)]
struct MethodData;

impl Dispatch2<ZwpInputMethodV2, State> for MethodData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwpInputMethodV2,
        request: zwp_input_method_v2::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let Some(method) = state
            .shell
            .text_input
            .method
            .as_mut()
            .filter(|method| method.object == *resource)
        else {
            // One told it cannot be: what it asks for is let be, the
            // objects it asks for made inert.
            match request {
                zwp_input_method_v2::Request::GetInputPopupSurface { id, .. } => {
                    data_init.init(id, PopupData);
                }
                zwp_input_method_v2::Request::GrabKeyboard { keyboard } => {
                    data_init.init(keyboard, GrabData);
                }
                _ => {}
            }
            return;
        };
        match request {
            zwp_input_method_v2::Request::CommitString { text } => {
                method.composing.commit = Some(text);
            }
            zwp_input_method_v2::Request::SetPreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => method.composing.preedit = Some((text, cursor_begin, cursor_end)),
            zwp_input_method_v2::Request::DeleteSurroundingText {
                before_length,
                after_length,
            } => method.composing.delete = Some((before_length, after_length)),
            zwp_input_method_v2::Request::Commit { serial } => {
                let composed = std::mem::take(&mut method.composing);
                let current = serial == method.done;
                state.deliver(composed, current);
            }
            zwp_input_method_v2::Request::GetInputPopupSurface { id, surface } => {
                let role = data_init.init(id, PopupData);
                if compositor::give_role(&surface, POPUP_ROLE).is_err()
                    && compositor::get_role(&surface) != Some(POPUP_ROLE)
                {
                    resource.post_error(0u32, "the surface has another role");
                    return;
                }
                method.popups.push(Popup {
                    role,
                    surface,
                    told: None,
                });
                state.place_method_popups();
            }
            zwp_input_method_v2::Request::GrabKeyboard { keyboard } => {
                let grab = data_init.init(keyboard, GrabData);
                state.grab_keyboard_for_method(grab);
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpInputMethodV2) {
        let ours = state
            .shell
            .text_input
            .method
            .as_ref()
            .is_some_and(|method| method.object == *resource);
        if ours {
            state.shell.text_input.method = None;
            if let Some(keyboard) = state.seat.get_keyboard() {
                keyboard.unset_grab(state);
            }
            state.queue_frame();
        }
    }
}

#[derive(Debug)]
struct PopupData;

impl Dispatch2<ZwpInputPopupSurfaceV2, State> for PopupData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpInputPopupSurfaceV2,
        _request: zwp_input_popup_surface_v2::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpInputPopupSurfaceV2) {
        if let Some(method) = &mut state.shell.text_input.method {
            method.popups.retain(|popup| popup.role != *resource);
        }
        state.queue_frame();
    }
}

#[derive(Debug)]
struct GrabData;

impl Dispatch2<ZwpInputMethodKeyboardGrabV2, State> for GrabData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &ZwpInputMethodKeyboardGrabV2,
        _request: zwp_input_method_keyboard_grab_v2::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(
        &self,
        state: &mut State,
        _client: ClientId,
        resource: &ZwpInputMethodKeyboardGrabV2,
    ) {
        let ours = state
            .shell
            .text_input
            .method
            .as_ref()
            .and_then(|method| method.grab.as_ref())
            .is_some_and(|grab| grab == resource);
        if ours {
            if let Some(method) = &mut state.shell.text_input.method {
                method.grab = None;
            }
            if let Some(keyboard) = state.seat.get_keyboard() {
                keyboard.unset_grab(state);
            }
        }
    }
}

impl State {
    #[expect(unsafe_code, reason = "the keymap is read from xkbcommon's own memory")]
    fn grab_keyboard_for_method(&mut self, grab: ZwpInputMethodKeyboardGrabV2) {
        let Some(keyboard) = self.seat.get_keyboard() else {
            return;
        };
        let keymap = keyboard.with_xkb_state(self, |context| {
            let xkb = context.xkb().lock().expect("the keymap");
            // SAFETY: the keymap is only read into the file, which keeps
            // no reference to it.
            KeymapFile::new(unsafe { xkb.keymap() })
        });
        let sent = keymap.with_fd(false, |fd, size| {
            grab.keymap(KeymapFormat::XkbV1, fd, size as u32);
        });
        if let Err(error) = sent {
            warn!("the input method has no keymap: {error}");
        }
        let repeat = self.shell.desktop.input.repeat;
        grab.repeat_info(repeat.rate, repeat.delay_ms);
        let modifiers = keyboard.modifier_state().serialized;
        grab.modifiers(
            SERIAL_COUNTER.next_serial().into(),
            modifiers.depressed,
            modifiers.latched,
            modifiers.locked,
            modifiers.layout_effective,
        );
        if let Some(method) = &mut self.shell.text_input.method {
            method.grab = Some(grab.clone());
        }
        keyboard.set_grab(self, MethodGrab(grab), SERIAL_COUNTER.next_serial());
    }
}

struct MethodGrab(ZwpInputMethodKeyboardGrabV2);

impl KeyboardGrab<State> for MethodGrab {
    fn input(
        &mut self,
        _state: &mut State,
        _handle: &mut KeyboardInnerHandle<'_, State>,
        keycode: Keycode,
        key_state: KeyState,
        modifiers: Option<ModifiersState>,
        serial: Serial,
        time: InputTime,
    ) {
        self.0.key(
            serial.into(),
            time.millis(),
            keycode.raw() - 8,
            key_state.into(),
        );
        if let Some(modifiers) = modifiers.map(|modifiers| modifiers.serialized) {
            self.0.modifiers(
                serial.into(),
                modifiers.depressed,
                modifiers.latched,
                modifiers.locked,
                modifiers.layout_effective,
            );
        }
    }

    fn set_focus(
        &mut self,
        state: &mut State,
        handle: &mut KeyboardInnerHandle<'_, State>,
        focus: Option<<State as SeatHandler>::KeyboardFocus>,
        serial: Serial,
    ) {
        handle.set_focus(state, focus, serial);
    }

    fn start_data(&self) -> &GrabStartData<State> {
        &GrabStartData { focus: None }
    }

    fn unset(&mut self, _state: &mut State) {}
}
