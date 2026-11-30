//! text-input-v1: the older text input browsers and the apps built on them
//! speak, a field activated on a surface by the app and saying its state
//! in commits of a serial of its own.

use wayland_protocols::wp::text_input::{
    zv1::server::{
        zwp_text_input_manager_v1::{self, ZwpTextInputManagerV1},
        zwp_text_input_v1::{self, ContentPurpose as Purpose, ZwpTextInputV1},
    },
    zv3::server::zwp_text_input_v3::{ContentHint, ContentPurpose},
};
use wayland_server::{Client, DataInit, DisplayHandle, New, Resource, WEnum, backend::ClientId};

use super::{Field, Object, Said};
use crate::{
    dispatch::{Binds, Requests},
    geometry::Rectangle,
    state::State,
};

pub(super) fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwpTextInputManagerV1, _>(1, ManagerGlobal);
}

fn purpose(purpose: WEnum<Purpose>) -> ContentPurpose {
    match purpose.into_result().unwrap_or(Purpose::Normal) {
        Purpose::Alpha => ContentPurpose::Alpha,
        Purpose::Digits => ContentPurpose::Digits,
        Purpose::Number => ContentPurpose::Number,
        Purpose::Phone => ContentPurpose::Phone,
        Purpose::Url => ContentPurpose::Url,
        Purpose::Email => ContentPurpose::Email,
        Purpose::Name => ContentPurpose::Name,
        Purpose::Password => ContentPurpose::Password,
        Purpose::Date => ContentPurpose::Date,
        Purpose::Time => ContentPurpose::Time,
        Purpose::Datetime => ContentPurpose::Datetime,
        Purpose::Terminal => ContentPurpose::Terminal,
        _ => ContentPurpose::Normal,
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<ZwpTextInputManagerV1> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpTextInputManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

#[derive(Debug)]
struct Manager;

impl Requests<ZwpTextInputManagerV1> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwpTextInputManagerV1,
        request: zwp_text_input_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let zwp_text_input_manager_v1::Request::CreateTextInput { id } = request else {
            return;
        };
        let object = data_init.init(id, FieldData);
        state
            .shell
            .text_input
            .fields
            .push(Field::new(Object::V1(object)));
    }
}

#[derive(Debug)]
struct FieldData;

impl Requests<ZwpTextInputV1> for FieldData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwpTextInputV1,
        request: zwp_text_input_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let id = resource.id();
        let focus = state.shell.text_input.focus.clone();
        let Some(field) = state.shell.text_input.field_mut(&id) else {
            return;
        };
        match request {
            zwp_text_input_v1::Request::Activate { surface, .. } => {
                field.activated_on = Some(surface.clone());
                field.preediting = false;
                if focus.as_ref() != Some(&surface) {
                    return;
                }
                resource.enter(&surface);
                field.state = Said {
                    enabled: Some(true),
                    ..Said::default()
                };
                state.shell.text_input.active = Some(id);
                state.tell_method();
            }
            zwp_text_input_v1::Request::Deactivate { .. } => {
                if field.activated_on.take().is_some() {
                    resource.leave();
                }
                field.state.enabled = Some(false);
                if state.shell.text_input.active.as_ref() == Some(&id) {
                    state.end_active_field();
                }
            }
            zwp_text_input_v1::Request::SetSurroundingText {
                text,
                cursor,
                anchor,
            } => field.pending.surrounding = Some((text, cursor, anchor)),
            zwp_text_input_v1::Request::SetContentType { hint, purpose: of } => {
                let hint = ContentHint::from_bits_truncate(u32::from(hint));
                field.pending.content = Some((hint, purpose(of)));
            }
            zwp_text_input_v1::Request::SetCursorRectangle {
                x,
                y,
                width,
                height,
            } => {
                field.pending.cursor = Some(Rectangle::new((x, y).into(), (width, height).into()));
            }
            zwp_text_input_v1::Request::CommitState { serial } => {
                field.serial = serial;
                state.field_committed(&id);
            }
            zwp_text_input_v1::Request::Reset => state.field_committed(&id),
            zwp_text_input_v1::Request::ShowInputPanel => state.keys_asked(&id, true),
            zwp_text_input_v1::Request::HideInputPanel => state.keys_asked(&id, false),
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpTextInputV1) {
        state.field_gone(&resource.id());
    }
}
