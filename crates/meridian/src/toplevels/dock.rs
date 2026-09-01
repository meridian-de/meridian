//! What a dock is told of the windows wlr-foreign-toplevel-management lists
//! beyond what that protocol has words for: where each window is, the icon
//! it set, and a picture of it as it was minimized.

use std::{
    fs::File,
    io::{self, Write},
    os::fd::{AsFd, OwnedFd},
};

use smithay::{
    backend::renderer::buffer_dimensions,
    reexports::wayland_server::{
        Client, DataInit, DisplayHandle, New, backend::ClientId, protocol::wl_buffer::WlBuffer,
    },
    utils::{Logical, Rectangle},
    wayland::{
        Dispatch2, GlobalDispatch2, compositor::with_states,
        xdg_toplevel_icon::ToplevelIconCachedState,
    },
};

use super::management::window_of;
use crate::{
    control::Image,
    protocols::{
        window_boxes::{
            meridian_window_box_v1::{self, MeridianWindowBoxV1},
            meridian_window_boxes_v1::{self, MeridianWindowBoxesV1},
        },
        window_icons::{
            meridian_window_icon_v1::{self, MeridianWindowIconV1},
            meridian_window_icons_v1::{self, MeridianWindowIconsV1},
        },
    },
    security::unsandboxed,
    state::State,
    window::{Window, WindowId},
};

const BOXES_VERSION: u32 = 1;
const ICONS_VERSION: u32 = 2;

#[derive(Debug, Default)]
pub struct Dock {
    boxes: Vec<WindowBox>,
    icons: Vec<WindowIcon>,
}

#[derive(Debug)]
struct WindowBox {
    resource: MeridianWindowBoxV1,
    window: WindowId,
    told: Option<Rectangle<i32, Logical>>,
}

#[derive(Debug)]
struct WindowIcon {
    resource: MeridianWindowIconV1,
    window: WindowId,
    told: Option<Icon>,
    previewed: u64,
}

#[derive(Debug, Clone, PartialEq)]
struct Icon {
    name: Option<String>,
    buffers: Vec<(WlBuffer, i32)>,
}

impl Dock {
    pub fn new(display: &DisplayHandle) -> Self {
        display.create_global::<State, MeridianWindowBoxesV1, _>(BOXES_VERSION, BoxesGlobal);
        display.create_global::<State, MeridianWindowIconsV1, _>(ICONS_VERSION, IconsGlobal);
        Self::default()
    }
}

impl State {
    pub(crate) fn publish_dock(&mut self) {
        let mut boxes = std::mem::take(&mut self.dock.boxes);
        boxes.retain_mut(|window_box| {
            let Some(window) = self.shell.window(window_box.window) else {
                return false;
            };
            let frame = self.box_of(window);
            if window_box.told != Some(frame) {
                window_box.told = Some(frame);
                window_box
                    .resource
                    ._box(frame.loc.x, frame.loc.y, frame.size.w, frame.size.h);
            }
            true
        });
        self.dock.boxes = boxes;

        let mut icons = std::mem::take(&mut self.dock.icons);
        icons.retain_mut(|window_icon| {
            let Some(window) = self.shell.window(window_icon.window) else {
                return false;
            };
            let icon = icon_of(window);
            let preview = (window.minimized && window.minimizations != window_icon.previewed)
                .then(|| (window.minimizations, window.preview.clone()));
            if window_icon.told.as_ref() != Some(&icon) {
                self.tell_icon(&window_icon.resource, &icon);
                window_icon.told = Some(icon);
            }
            if let Some((minimizations, preview)) = preview {
                window_icon.previewed = minimizations;
                if let Some(preview) = preview {
                    send_image(&preview, |fd, width, height, stride| {
                        window_icon.resource.preview(fd, width, height, stride);
                    });
                }
            }
            true
        });
        self.dock.icons = icons;
    }

    fn box_of(&self, window: &Window) -> Rectangle<i32, Logical> {
        let frame = window.frame();
        if window.workspace == self.shell.workspaces.active() {
            frame
        } else {
            Rectangle::new(frame.loc, (0, 0).into())
        }
    }

    fn tell_icon(&mut self, resource: &MeridianWindowIconV1, icon: &Icon) {
        if let Some(name) = &icon.name {
            resource.name(name.clone());
        }
        let largest = icon
            .buffers
            .iter()
            .filter_map(|(buffer, _)| {
                buffer_dimensions(buffer).map(|size| (buffer, size.w * size.h))
            })
            .max_by_key(|&(_, area)| area)
            .map(|(buffer, _)| buffer);
        if let Some(image) = largest.and_then(|buffer| self.backend.gpu_mut().buffer_image(buffer))
        {
            send_image(&image, |fd, width, height, stride| {
                resource.image(fd, width, height, stride);
            });
        }
        resource.done();
    }

    pub(crate) fn take_preview(&mut self, id: WindowId) {
        const LARGEST: f64 = 256.0;
        let Some(frame) = self.shell.window(id).map(Window::frame) else {
            return;
        };
        let longest = f64::from(frame.size.w.max(frame.size.h).max(1));
        let scale = (LARGEST / longest).min(1.0);
        let size = (
            ((f64::from(frame.size.w) * scale).round() as i32).max(1),
            ((f64::from(frame.size.h) * scale).round() as i32).max(1),
        );
        let preview = self
            .backend
            .gpu_mut()
            .picture(&mut self.shell, id, size.into())
            .map(std::sync::Arc::new);
        if let Some(window) = self.shell.window_mut(id) {
            window.minimizations += 1;
            window.preview = preview;
        }
    }
}

fn icon_of(window: &Window) -> Icon {
    with_states(window.wl_surface(), |states| {
        let mut cached = states.cached_state.get::<ToplevelIconCachedState>();
        let current = cached.current();
        Icon {
            name: current.icon_name().map(str::to_owned),
            buffers: current.buffers().to_vec(),
        }
    })
}

fn send_image(image: &Image, send: impl FnOnce(std::os::fd::BorrowedFd<'_>, u32, u32, u32)) {
    match image_file(image) {
        Ok(fd) => send(fd.as_fd(), image.width, image.height, image.width * 4),
        Err(error) => tracing::warn!("could not hand a dock a picture: {error}"),
    }
}

fn image_file(image: &Image) -> io::Result<OwnedFd> {
    let fd = rustix::fs::memfd_create(c"meridian-picture", rustix::fs::MemfdFlags::CLOEXEC)?;
    let mut file = File::from(fd);
    // RGBA in memory to argb8888, which little-endian lays out as BGRA.
    let pixels: Vec<u8> = image
        .pixels
        .chunks_exact(4)
        .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]])
        .collect();
    file.write_all(&pixels)?;
    Ok(file.into())
}

#[derive(Debug)]
struct BoxesGlobal;

impl GlobalDispatch2<MeridianWindowBoxesV1, State> for BoxesGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianWindowBoxesV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Boxes);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Boxes;

impl Dispatch2<MeridianWindowBoxesV1, State> for Boxes {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianWindowBoxesV1,
        request: meridian_window_boxes_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let meridian_window_boxes_v1::Request::GetBox { id, toplevel } = request {
            let resource = data_init.init(id, BoxData);
            if let Some(window) = window_of(state, &toplevel) {
                state.dock.boxes.push(WindowBox {
                    resource,
                    window,
                    told: None,
                });
            }
        }
    }
}

#[derive(Debug)]
struct BoxData;

impl Dispatch2<MeridianWindowBoxV1, State> for BoxData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &MeridianWindowBoxV1,
        _request: meridian_window_box_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &MeridianWindowBoxV1) {
        state
            .dock
            .boxes
            .retain(|window_box| window_box.resource != *resource);
    }
}

#[derive(Debug)]
struct IconsGlobal;

impl GlobalDispatch2<MeridianWindowIconsV1, State> for IconsGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianWindowIconsV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Icons);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Icons;

impl Dispatch2<MeridianWindowIconsV1, State> for Icons {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        _resource: &MeridianWindowIconsV1,
        request: meridian_window_icons_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        if let meridian_window_icons_v1::Request::GetIcon { id, toplevel } = request {
            let resource = data_init.init(id, IconData);
            if let Some(window) = window_of(state, &toplevel) {
                state.dock.icons.push(WindowIcon {
                    resource,
                    window,
                    told: None,
                    previewed: 0,
                });
            }
        }
    }
}

#[derive(Debug)]
struct IconData;

impl Dispatch2<MeridianWindowIconV1, State> for IconData {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &MeridianWindowIconV1,
        _request: meridian_window_icon_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &MeridianWindowIconV1) {
        state
            .dock
            .icons
            .retain(|window_icon| window_icon.resource != *resource);
    }
}
