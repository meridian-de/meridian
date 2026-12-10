//! text-input-v3: what toolkits speak, a text field told when its surface
//! has the keyboard and saying its state in commits.

use wayland_protocols::wp::text_input::zv3::server::{
    zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
    zwp_text_input_v3::{self, ChangeCause, ContentHint, ContentPurpose, ZwpTextInputV3},
};
use wayland_server::{Client, DataInit, DisplayHandle, New, Resource, backend::ClientId};

use super::{Field, Object, Said};
use crate::{
    dispatch::{Binds, Requests},
    geometry::Rectangle,
    state::State,
};

pub(super) fn create_global(display: &DisplayHandle) {
    display.create_global::<State, ZwpTextInputManagerV3, _>(2, ManagerGlobal);
}

#[derive(Debug)]
struct ManagerGlobal;

impl Binds<ZwpTextInputManagerV3> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<ZwpTextInputManagerV3>,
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

impl Requests<ZwpTextInputManagerV3> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &ZwpTextInputManagerV3,
        request: zwp_text_input_manager_v3::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let zwp_text_input_manager_v3::Request::GetTextInput { id, .. } = request else {
            return;
        };
        let object = data_init.init(id, FieldData);
        let field = Field::new(Object::V3(object));
        if let Some(focus) = &state.shell.text_input.focus {
            field.enter(focus);
        }
        state.shell.text_input.fields.push(field);
    }
}

#[derive(Debug)]
struct FieldData;

impl Requests<ZwpTextInputV3> for FieldData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &ZwpTextInputV3,
        request: zwp_text_input_v3::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let id = resource.id();
        let Some(field) = state.shell.text_input.field_mut(&id) else {
            return;
        };
        let pending = &mut field.pending;
        match request {
            zwp_text_input_v3::Request::Enable => {
                *pending = Said {
                    enabled: Some(true),
                    ..Said::default()
                };
            }
            zwp_text_input_v3::Request::Disable => pending.enabled = Some(false),
            zwp_text_input_v3::Request::SetSurroundingText {
                text,
                cursor,
                anchor,
            } => {
                pending.surrounding = Some((text, cursor.max(0) as u32, anchor.max(0) as u32));
            }
            zwp_text_input_v3::Request::SetTextChangeCause { cause } => {
                pending.cause = Some(cause.into_result().unwrap_or(ChangeCause::Other));
            }
            zwp_text_input_v3::Request::SetContentType { hint, purpose } => {
                pending.content = Some((
                    ContentHint::from_bits_truncate(u32::from(hint)),
                    purpose.into_result().unwrap_or(ContentPurpose::Normal),
                ));
            }
            zwp_text_input_v3::Request::SetCursorRectangle {
                x,
                y,
                width,
                height,
            } => pending.cursor = Some(Rectangle::new((x, y).into(), (width, height).into())),
            zwp_text_input_v3::Request::Commit => {
                field.serial += 1;
                state.field_committed(&id);
            }
            zwp_text_input_v3::Request::ShowInputPanel => state.keys_asked(&id, true),
            zwp_text_input_v3::Request::HideInputPanel => state.keys_asked(&id, false),
            zwp_text_input_v3::Request::SetAvailableActions { available_actions } => {
                let actions: Vec<u32> = available_actions
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|bytes| u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
                    .collect();
                let repeated = actions
                    .iter()
                    .enumerate()
                    .any(|(at, action)| actions[..at].contains(action));
                if actions.contains(&0) || repeated {
                    resource.post_error(
                        zwp_text_input_v3::Error::InvalidAction,
                        format!("actions none or repeated: {actions:?}"),
                    );
                }
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &ZwpTextInputV3) {
        state.field_gone(&resource.id());
    }
}
