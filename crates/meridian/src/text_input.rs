//! Input methods, for typing what a keyboard has no keys for: apps' text
//! fields speak text-input, version 3 or the older 1 that browsers and the
//! apps built on them use, the program composing the text input-method,
//! and its popups of candidates show by the field.
//!
//! The field in use is the one an app enabled on the surface with the
//! keyboard. The input method is told when there is one, and what the app
//! says of it; what the input method composes goes to it.

mod method;
mod v1;
mod v3;

use method::Method;
use wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::{
    ChangeCause, ContentHint, ContentPurpose,
};
use wayland_server::{DisplayHandle, Resource, backend::ObjectId, protocol::wl_surface::WlSurface};

use crate::{
    compositor::{client_scale_of, from_client_rect},
    geometry::{Logical, Rectangle},
    state::State,
};

pub use method::Popup;

/// The text fields of every app, and the input method.
#[derive(Debug, Default)]
pub struct TextInput {
    fields: Vec<Field>,
    focus: Option<WlSurface>,
    active: Option<ObjectId>,
    method: Option<Method>,
}

/// Makes the globals of both text-input versions and of input-method.
pub fn create_globals(display: &DisplayHandle) {
    v3::create_global(display);
    v1::create_global(display);
    method::create_global(display);
}

impl TextInput {
    fn field(&self, id: &ObjectId) -> Option<&Field> {
        self.fields.iter().find(|field| field.object.id() == *id)
    }

    fn field_mut(&mut self, id: &ObjectId) -> Option<&mut Field> {
        self.fields
            .iter_mut()
            .find(|field| field.object.id() == *id)
    }

    fn active_field(&self) -> Option<&Field> {
        self.field(self.active.as_ref()?)
    }

    /// Whether the field in use brings keys of its own on the screen.
    pub fn active_has_own_keys(&self) -> bool {
        self.active_field().is_some_and(Field::has_own_keys)
    }

    /// The surface the field in use is on.
    pub fn field_surface(&self) -> Option<&WlSurface> {
        self.active_field()?;
        self.focus.as_ref()
    }

    /// The surface the field in use is on, and where on it the text cursor
    /// is, as last reported by the app, in layout coordinates instead of
    /// client coordinates.
    pub fn cursor(&self) -> Option<(WlSurface, Rectangle<i32, Logical>)> {
        let field = self.active_field()?;
        let surface = self.focus.clone()?;
        let cursor = from_client_rect(field.state.cursor?, client_scale_of(&surface));
        Some((surface, cursor))
    }

    /// The popups the input method shows by the field in use.
    pub fn popups(&self) -> &[Popup] {
        self.method
            .as_ref()
            .filter(|method| method.told_active)
            .map_or(&[], |method| method.popups.as_slice())
    }
}

#[derive(Debug)]
struct Field {
    object: Object,
    /// What the app said since it last committed, taken on commit.
    pending: Said,
    state: Said,
    serial: u32,
    activated_on: Option<WlSurface>,
    preediting: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Object {
    V3(wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::ZwpTextInputV3),
    V1(wayland_protocols::wp::text_input::zv1::server::zwp_text_input_v1::ZwpTextInputV1),
}

impl Object {
    fn id(&self) -> ObjectId {
        match self {
            Self::V3(object) => object.id(),
            Self::V1(object) => object.id(),
        }
    }

    fn same_client_as(&self, surface: &WlSurface) -> bool {
        self.id().same_client_as(&surface.id())
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Said {
    enabled: Option<bool>,
    surrounding: Option<(String, u32, u32)>,
    cause: Option<ChangeCause>,
    content: Option<(ContentHint, ContentPurpose)>,
    cursor: Option<Rectangle<i32, Logical>>,
}

impl Said {
    fn then(&self, later: Self) -> Self {
        Self {
            enabled: later.enabled.or(self.enabled),
            surrounding: later.surrounding.or_else(|| self.surrounding.clone()),
            cause: later.cause,
            content: later.content.or(self.content),
            cursor: later.cursor.or(self.cursor),
        }
    }
}

#[derive(Debug, Default)]
struct Composed {
    commit: Option<String>,
    preedit: Option<(String, i32, i32)>,
    delete: Option<(u32, u32)>,
}

impl State {
    pub(crate) fn text_input_focus(&mut self, surface: Option<&WlSurface>) {
        if self.shell.text_input.focus.as_ref() == surface {
            return;
        }
        self.end_active_field();
        if let Some(left) = self.shell.text_input.focus.take() {
            for field in &self.shell.text_input.fields {
                field.leave(&left);
            }
        }
        self.shell.text_input.focus = surface.cloned();
        let Some(entered) = surface else {
            return;
        };
        for field in &mut self.shell.text_input.fields {
            field.state = Said::default();
            field.enter(entered);
        }
        // A field of version 1 still activated there is in use again.
        let resumed = self
            .shell
            .text_input
            .fields
            .iter()
            .find(|field| field.activated_on.as_ref() == Some(entered))
            .map(|field| field.object.id());
        if let Some(id) = resumed {
            if let Some(field) = self.shell.text_input.field_mut(&id) {
                field.state.enabled = Some(true);
            }
            self.shell.text_input.active = Some(id);
            self.tell_method();
        }
    }

    fn field_committed(&mut self, id: &ObjectId) {
        let Some(focus) = self.shell.text_input.focus.clone() else {
            return;
        };
        let Some(field) = self
            .shell
            .text_input
            .field_mut(id)
            .filter(|field| field.object.same_client_as(&focus))
        else {
            return;
        };
        let said = std::mem::take(&mut field.pending);
        let enabling = said.enabled == Some(true);
        let had_own_keys = !enabling && field.has_own_keys();
        // Enabled, a field starts over from what it says now.
        field.state = if enabling {
            Said::default().then(said)
        } else {
            field.state.then(said)
        };
        let enabled = field.state.enabled == Some(true);
        let text_input = &mut self.shell.text_input;
        // Enabled again, the field in use starts over, and so does the input
        // method, which only activating it again tells.
        if enabling
            && text_input.active.as_ref() == Some(id)
            && let Some(method) = &mut text_input.method
        {
            method.told_active = false;
        }
        let active = &mut text_input.active;
        match (active.as_ref() == Some(id), enabled) {
            (true, false) => {
                *active = None;
                self.tell_method();
            }
            (false, true) if active.is_none() => {
                *active = Some(id.clone());
                self.tell_method();
            }
            (true, true) => self.tell_method(),
            _ => {}
        }
        let active = self.shell.text_input.active.as_ref() == Some(id);
        if active && !had_own_keys && self.shell.text_input.active_has_own_keys() {
            self.keys_not_wanted();
        }
        self.place_method_popups();
    }

    pub(crate) fn text_input_pressed(&mut self, surface: &WlSurface) {
        let text_input = &mut self.shell.text_input;
        let pressed = text_input
            .active_field()
            .is_some_and(|field| field.object.same_client_as(surface));
        let Some(method) = &mut text_input.method else {
            return;
        };
        if pressed && method.told_active {
            method.told_active = false;
            self.tell_method();
        }
    }

    fn field_gone(&mut self, id: &ObjectId) {
        self.shell
            .text_input
            .fields
            .retain(|field| field.object.id() != *id);
        if self.shell.text_input.active.as_ref() == Some(id) {
            self.shell.text_input.active = None;
            self.tell_method();
        }
    }

    fn end_active_field(&mut self) {
        if self.shell.text_input.active.take().is_some() {
            self.tell_method();
        }
    }

    fn tell_method(&mut self) {
        let active = self.shell.text_input.active_field();
        let (said, in_use) = (
            active.map(|field| field.state.clone()),
            active.map(|field| field.object.id()),
        );
        self.text_field_in_use(in_use);
        let Some(method) = &mut self.shell.text_input.method else {
            return;
        };
        match said {
            Some(said) => {
                if !method.told_active {
                    method.object.activate();
                    method.told_active = true;
                    method.told = Said::default();
                }
                if said.surrounding != method.told.surrounding
                    && let Some((text, cursor, anchor)) = &said.surrounding
                {
                    method
                        .object
                        .surrounding_text(text.clone(), *cursor, *anchor);
                }
                if let Some(cause) = said.cause {
                    method.object.text_change_cause(cause);
                }
                if said.content != method.told.content
                    && let Some((hint, purpose)) = said.content
                {
                    method.object.content_type(hint, purpose);
                }
                method.told = said;
            }
            None if method.told_active => {
                method.object.deactivate();
                method.told_active = false;
            }
            None => return,
        }
        method.object.done();
        method.done += 1;
        self.queue_frame();
    }

    fn deliver(&mut self, composed: Composed, current: bool) {
        let Some(id) = self.shell.text_input.active.clone() else {
            return;
        };
        if let Some(field) = self.shell.text_input.field_mut(&id) {
            field.deliver(composed, current);
        }
    }
}

impl Field {
    fn new(object: Object) -> Self {
        Self {
            object,
            pending: Said::default(),
            state: Said::default(),
            serial: 0,
            activated_on: None,
            preediting: false,
        }
    }

    fn has_own_keys(&self) -> bool {
        self.state
            .content
            .is_some_and(|(hint, _)| hint.contains(ContentHint::OnScreenInputProvided))
    }

    fn enter(&self, surface: &WlSurface) {
        if !self.object.same_client_as(surface) {
            return;
        }
        match &self.object {
            Object::V3(object) => object.enter(surface),
            Object::V1(object) if self.activated_on.as_ref() == Some(surface) => {
                object.enter(surface);
            }
            Object::V1(_) => {}
        }
    }

    fn leave(&self, surface: &WlSurface) {
        if !self.object.same_client_as(surface) {
            return;
        }
        match &self.object {
            Object::V3(object) => object.leave(surface),
            Object::V1(object) if self.activated_on.as_ref() == Some(surface) => object.leave(),
            Object::V1(_) => {}
        }
    }

    fn deliver(&mut self, composed: Composed, current: bool) {
        match &self.object {
            Object::V3(object) => {
                if let Some((before, after)) = composed.delete {
                    object.delete_surrounding_text(before, after);
                }
                if let Some(text) = composed.commit {
                    object.commit_string(Some(text));
                }
                match composed.preedit {
                    Some((text, begin, end)) => object.preedit_string(Some(text), begin, end),
                    None => object.preedit_string(None, 0, 0),
                }
                object.done(if current { self.serial } else { 0 });
            }
            Object::V1(object) => {
                if !current {
                    return;
                }
                let serial = self.serial;
                if let Some((before, after)) = composed.delete {
                    let index = i32::try_from(before).unwrap_or(i32::MAX);
                    object.delete_surrounding_text(-index, before.saturating_add(after));
                }
                if composed.commit.is_some() || composed.delete.is_some() {
                    object.commit_string(serial, composed.commit.unwrap_or_default());
                    self.preediting = false;
                }
                match composed.preedit {
                    Some((text, begin, _)) if !text.is_empty() => {
                        object.preedit_cursor(begin);
                        object.preedit_string(serial, text, String::new());
                        self.preediting = true;
                    }
                    _ if self.preediting => {
                        object.preedit_string(serial, String::new(), String::new());
                        self.preediting = false;
                    }
                    _ => {}
                }
            }
        }
    }
}
