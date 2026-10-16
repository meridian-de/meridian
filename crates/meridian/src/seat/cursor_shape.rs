//! cursor-shape: a client naming a cursor from the theme for the pointer or
//! a tablet tool over its surfaces without supplying a custom buffer.

use smithay::{
    input::{
        SeatHandler,
        pointer::{CursorIcon, CursorImageStatus},
    },
    reexports::{
        wayland_protocols::wp::{
            cursor_shape::v1::server::{
                wp_cursor_shape_device_v1::{self, Shape, WpCursorShapeDeviceV1},
                wp_cursor_shape_manager_v1::{self, WpCursorShapeManagerV1},
            },
            tablet::zv2::server::zwp_tablet_tool_v2::ZwpTabletToolV2,
        },
        wayland_server::{Client, DataInit, DisplayHandle, New, Resource, WEnum, Weak},
    },
    utils::Serial,
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::state::State;

const VERSION: u32 = 2;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpCursorShapeManagerV1, _>(VERSION, ManagerGlobal);
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<WpCursorShapeManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpCursorShapeManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<WpCursorShapeManagerV1, State> for Manager {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WpCursorShapeManagerV1,
        request: wp_cursor_shape_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wp_cursor_shape_manager_v1::Request::GetPointer {
                cursor_shape_device,
                ..
            } => {
                data_init.init(cursor_shape_device, Device::Pointer);
            }
            wp_cursor_shape_manager_v1::Request::GetTabletToolV2 {
                cursor_shape_device,
                tablet_tool,
            } => {
                data_init.init(cursor_shape_device, Device::Tool(tablet_tool.downgrade()));
            }
            _ => {}
        }
    }
}

#[derive(Debug)]
enum Device {
    Pointer,
    Tool(Weak<ZwpTabletToolV2>),
}

impl Dispatch2<WpCursorShapeDeviceV1, State> for Device {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WpCursorShapeDeviceV1,
        request: wp_cursor_shape_device_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let wp_cursor_shape_device_v1::Request::SetShape { serial, shape } = request else {
            return;
        };
        let serial = Serial::from(serial);
        let Some(icon) = icon_of(shape, resource.version()) else {
            resource.post_error(
                wp_cursor_shape_device_v1::Error::InvalidShape,
                "no such shape",
            );
            return;
        };
        let image = CursorImageStatus::Named(icon);
        match self {
            Self::Pointer => {
                if state.pointer_cursor_allowed(resource, serial) {
                    let seat = state.seat.clone();
                    state.cursor_image(&seat, image);
                }
            }
            Self::Tool(tool) => {
                if let Ok(tool) = tool.upgrade()
                    && state.tool_cursor_allowed(&tool, serial)
                {
                    state.shell.cursor.set(image);
                }
            }
        }
    }
}

impl State {
    fn pointer_cursor_allowed(&self, object: &impl Resource, serial: Serial) -> bool {
        let Some(pointer) = self.seat.get_pointer() else {
            return false;
        };
        let same_client =
            |surface: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface| {
                surface.id().same_client_as(&object.id())
            };
        if pointer
            .grab_start_data()
            .and_then(|start| start.focus)
            .is_some_and(|(surface, _)| same_client(&surface))
        {
            return true;
        }
        pointer.last_enter() == Some(serial)
            && pointer
                .current_focus()
                .is_some_and(|surface| same_client(&surface))
    }
}

fn icon_of(shape: WEnum<Shape>, version: u32) -> Option<CursorIcon> {
    let WEnum::Value(shape) = shape else {
        return None;
    };
    if matches!(shape, Shape::DndAsk | Shape::AllResize) && version < 2 {
        return None;
    }
    Some(match shape {
        Shape::Default => CursorIcon::Default,
        Shape::ContextMenu => CursorIcon::ContextMenu,
        Shape::Help => CursorIcon::Help,
        Shape::Pointer => CursorIcon::Pointer,
        Shape::Progress => CursorIcon::Progress,
        Shape::Wait => CursorIcon::Wait,
        Shape::Cell => CursorIcon::Cell,
        Shape::Crosshair => CursorIcon::Crosshair,
        Shape::Text => CursorIcon::Text,
        Shape::VerticalText => CursorIcon::VerticalText,
        Shape::Alias => CursorIcon::Alias,
        Shape::Copy => CursorIcon::Copy,
        Shape::Move => CursorIcon::Move,
        Shape::NoDrop => CursorIcon::NoDrop,
        Shape::NotAllowed => CursorIcon::NotAllowed,
        Shape::Grab => CursorIcon::Grab,
        Shape::Grabbing => CursorIcon::Grabbing,
        Shape::EResize => CursorIcon::EResize,
        Shape::NResize => CursorIcon::NResize,
        Shape::NeResize => CursorIcon::NeResize,
        Shape::NwResize => CursorIcon::NwResize,
        Shape::SResize => CursorIcon::SResize,
        Shape::SeResize => CursorIcon::SeResize,
        Shape::SwResize => CursorIcon::SwResize,
        Shape::WResize => CursorIcon::WResize,
        Shape::EwResize => CursorIcon::EwResize,
        Shape::NsResize => CursorIcon::NsResize,
        Shape::NeswResize => CursorIcon::NeswResize,
        Shape::NwseResize => CursorIcon::NwseResize,
        Shape::ColResize => CursorIcon::ColResize,
        Shape::RowResize => CursorIcon::RowResize,
        Shape::AllScroll => CursorIcon::AllScroll,
        Shape::ZoomIn => CursorIcon::ZoomIn,
        Shape::ZoomOut => CursorIcon::ZoomOut,
        Shape::DndAsk => CursorIcon::DndAsk,
        Shape::AllResize => CursorIcon::AllResize,
        _ => return None,
    })
}
