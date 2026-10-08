//! xdg-toplevel-drag: a window carried along by a drag, as browsers do with
//! a tab dragged out of their window. It follows the pointer, stays where
//! the drag ends, and is not what the drag is dropped on.

use std::sync::Mutex;

use smithay::{
    reexports::{
        wayland_protocols::xdg::{
            shell::server::xdg_toplevel::XdgToplevel,
            toplevel_drag::v1::server::{
                xdg_toplevel_drag_manager_v1::{self, XdgToplevelDragManagerV1},
                xdg_toplevel_drag_v1::{self, XdgToplevelDragV1},
            },
        },
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
            protocol::wl_data_source::WlDataSource,
        },
    },
    utils::{Logical, Point},
    wayland::{Dispatch2, GlobalDispatch2},
};

use crate::{state::State, window::WindowId};

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, XdgToplevelDragManagerV1, _>(1, ManagerGlobal);
}

impl State {
    pub(crate) fn carry_with(&mut self, source: &WlDataSource) {
        self.carried = self
            .toplevel_drags
            .iter()
            .find(|drag| {
                drag.data::<Dragging>()
                    .is_some_and(|dragging| dragging.source == *source)
            })
            .cloned();
    }

    fn carried(&self) -> Option<(WindowId, Point<i32, Logical>)> {
        let dragging = self.carried.as_ref()?.data::<Dragging>()?;
        let (toplevel, offset) = dragging
            .attached
            .lock()
            .expect("the window dragged")
            .clone()?;
        let window = self.shell.windows.iter().find(|window| {
            window.mapped
                && window
                    .toplevel()
                    .is_some_and(|window| window.xdg_toplevel() == &toplevel)
        })?;
        Some((window.id, offset))
    }

    pub(crate) fn carried_window(&self) -> Option<WindowId> {
        self.carried().map(|(id, _)| id)
    }

    pub(crate) fn carry_window(&mut self) {
        let Some((id, offset)) = self.carried() else {
            return;
        };
        let Some(window) = self.shell.window(id) else {
            return;
        };
        let content = window.content_origin() - window.location;
        let at = self.shell.pointer.to_i32_round() - offset - content;
        if at != window.location {
            self.move_to(id, at);
        }
    }
}

#[derive(Debug)]
struct Dragging {
    source: WlDataSource,
    attached: Mutex<Option<(XdgToplevel, Point<i32, Logical>)>>,
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<XdgToplevelDragManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<XdgToplevelDragManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<XdgToplevelDragManagerV1, State> for Manager {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &XdgToplevelDragManagerV1,
        request: xdg_toplevel_drag_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let xdg_toplevel_drag_manager_v1::Request::GetXdgToplevelDrag { id, data_source } = request
        else {
            return;
        };
        let taken = state.toplevel_drags.iter().any(|drag| {
            drag.data::<Dragging>()
                .is_some_and(|dragging| dragging.source == data_source)
        });
        if taken {
            resource.post_error(
                xdg_toplevel_drag_manager_v1::Error::InvalidSource,
                "the data source already has a toplevel drag",
            );
            return;
        }
        let drag = data_init.init(
            id,
            Dragging {
                source: data_source,
                attached: Mutex::new(None),
            },
        );
        state.toplevel_drags.push(drag);
    }
}

impl Dispatch2<XdgToplevelDragV1, State> for Dragging {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &XdgToplevelDragV1,
        request: xdg_toplevel_drag_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            xdg_toplevel_drag_v1::Request::Attach {
                toplevel,
                x_offset,
                y_offset,
            } => {
                let mut attached = self.attached.lock().expect("the window dragged");
                let held = attached.as_ref().is_some_and(|(held, _)| {
                    held.is_alive()
                        && state.shell.windows.iter().any(|window| {
                            window.mapped
                                && window
                                    .toplevel()
                                    .is_some_and(|window| window.xdg_toplevel() == held)
                        })
                });
                if held {
                    resource.post_error(
                        xdg_toplevel_drag_v1::Error::ToplevelAttached,
                        "a window is attached to the drag already",
                    );
                    return;
                }
                *attached = Some((toplevel, (x_offset, y_offset).into()));
            }
            xdg_toplevel_drag_v1::Request::Destroy if state.carried.as_ref() == Some(resource) => {
                resource.post_error(
                    xdg_toplevel_drag_v1::Error::OngoingDrag,
                    "the drag has not ended",
                );
            }
            _ => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &XdgToplevelDragV1) {
        state.toplevel_drags.retain(|drag| drag != resource);
        if state.carried.as_ref() == Some(resource) {
            state.carried = None;
        }
    }
}
