//! What a dock is told of the windows wlr-foreign-toplevel-management lists
//! beyond what that protocol has words for: where each window is, the icon
//! it set, and a picture of it as it was minimized, then, when docks show
//! minimized windows live, drawn anew into buffers on the GPU as it changes.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Write},
    os::fd::{AsFd, OwnedFd},
    sync::Arc,
};

use wayland_server::{Client, DataInit, DisplayHandle, New, Resource, backend::ClientId};

use super::{
    icon::{self, ToplevelIcon},
    management::window_of,
};
use crate::{
    compositor::{client_scale_of, from_client_rect},
    control::Image,
    dispatch::{Binds, Requests},
    dmabuf::Dmabuf,
    geometry::{Logical, Rectangle, Size},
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
    scene,
    security::unsandboxed,
    state::State,
    tiling::Fit,
    window::{Window, WindowId},
    xdg::popups_of,
};

const BOXES_VERSION: u32 = 6;
const ICONS_VERSION: u32 = 4;
const LIVE_BUFFERS: usize = 3;

#[derive(Debug, Default)]
pub struct Dock {
    managers: Vec<(MeridianWindowBoxesV1, Option<Rectangle<i32, Logical>>)>,
    boxes: Vec<WindowBox>,
    icons: Vec<WindowIcon>,
    next_buffer: u32,
}

#[derive(Debug)]
struct WindowBox {
    resource: MeridianWindowBoxV1,
    window: WindowId,
    told: Option<Rectangle<i32, Logical>>,
    told_corners: Option<i32>,
    told_tiled: Option<bool>,
    told_identifier: bool,
    told_workspace: Option<(String, usize)>,
}

#[derive(Debug)]
struct WindowIcon {
    resource: MeridianWindowIconV1,
    window: WindowId,
    told: Option<Icon>,
    told_attention: Option<bool>,
    previewed: u64,
    live: Vec<LiveBuffer>,
    drawn: u64,
}

#[derive(Debug)]
struct LiveBuffer {
    index: u32,
    dmabuf: Dmabuf,
    held: bool,
}

#[derive(Debug, Clone)]
struct Icon {
    set: Option<Arc<ToplevelIcon>>,
    program: Option<Arc<Image>>,
}

impl PartialEq for Icon {
    fn eq(&self, other: &Self) -> bool {
        fn same<T>(one: Option<&Arc<T>>, other: Option<&Arc<T>>) -> bool {
            match (one, other) {
                (Some(one), Some(other)) => Arc::ptr_eq(one, other),
                (one, other) => one.is_none() && other.is_none(),
            }
        }
        same(self.set.as_ref(), other.set.as_ref())
            && same(self.program.as_ref(), other.program.as_ref())
    }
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
        let popup_box = self.active_window_popup_box();
        self.dock.managers.retain_mut(|(manager, told)| {
            if !manager.is_alive() {
                return false;
            }
            if manager.version() >= 6 && *told != Some(popup_box) {
                *told = Some(popup_box);
                manager.popup(
                    popup_box.loc.x,
                    popup_box.loc.y,
                    popup_box.size.w,
                    popup_box.size.h,
                );
            }
            true
        });

        let mut boxes = std::mem::take(&mut self.dock.boxes);
        boxes.retain_mut(|window_box| {
            let Some(window) = self.shell.window(window_box.window) else {
                return false;
            };
            self.tell_box(window_box, window);
            true
        });
        self.dock.boxes = boxes;

        // The dock draws what it is given, and is captured as it shows:
        // windows kept out of captures it is given no pictures of, live or
        // not.
        let kept_out = self.shell.kept_out();
        let programs = self
            .x11
            .as_ref()
            .map(|x11| x11.icons.clone())
            .unwrap_or_default();
        let mut icons = std::mem::take(&mut self.dock.icons);
        icons.retain_mut(|window_icon| {
            let Some(window) = self.shell.window(window_icon.window) else {
                return false;
            };
            let icon = icon_of(window, &programs);
            let preview = (window.minimized
                && window.minimizations != window_icon.previewed
                && !kept_out.contains(&window.id))
            .then(|| (window.minimizations, window.preview.clone()));
            let attention = window.attention;
            if window_icon.told.as_ref() != Some(&icon) {
                Self::tell_icon(&window_icon.resource, &icon);
                window_icon.told = Some(icon);
            }
            if window_icon.resource.version() >= 4 && window_icon.told_attention != Some(attention)
            {
                window_icon.told_attention = Some(attention);
                window_icon.resource.attention(u32::from(attention));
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

    fn tell_box(&self, window_box: &mut WindowBox, window: &Window) {
        let frame = self.box_of(window);
        let corners = if window.square() {
            0
        } else {
            window.corner_radius()
        };
        if window_box.resource.version() >= 2 && window_box.told_corners != Some(corners) {
            window_box.told_corners = Some(corners);
            window_box.resource.corners(corners);
        }
        let tiled = window.fit != Fit::Floating;
        if window_box.resource.version() >= 3 && window_box.told_tiled != Some(tiled) {
            window_box.told_tiled = Some(tiled);
            window_box.resource.tiled(u32::from(tiled));
        }
        if window_box.resource.version() >= 4
            && !window_box.told_identifier
            && let Some(identifier) = self.toplevels.identifier_of(window.id)
        {
            window_box.told_identifier = true;
            window_box.resource.identifier(identifier);
        }
        let workspace = self
            .shell
            .workspaces
            .output_of(window.workspace)
            .map(|output| (output.to_owned(), self.workspace_number(window)));
        if window_box.resource.version() >= 5
            && let Some(workspace) = workspace
            && window_box.told_workspace.as_ref() != Some(&workspace)
        {
            window_box
                .resource
                .workspace(workspace.0.clone(), workspace.1.to_string());
            window_box.told_workspace = Some(workspace);
        }
        if window_box.told != Some(frame) {
            window_box.told = Some(frame);
            window_box
                .resource
                ._box(frame.loc.x, frame.loc.y, frame.size.w, frame.size.h);
        }
    }

    fn box_of(&self, window: &Window) -> Rectangle<i32, Logical> {
        let frame = window.frame();
        if self.shell.workspaces.shows(window) && !window.aside {
            frame
        } else {
            Rectangle::new(frame.loc, (0, 0).into())
        }
    }

    fn active_window_popup_box(&self) -> Rectangle<i32, Logical> {
        let mut union: Option<Rectangle<i32, Logical>> = None;
        if let Some(menus) = self.open_menus()
            && let Some(window) = self.shell.window_by_surface(menus.root())
        {
            let origin = window.content_origin();
            for (popup, offset) in popups_of(window.wl_surface()) {
                if popup.dismissed() || !scene::is_mapped(popup.wl_surface()) {
                    continue;
                }
                let scale = client_scale_of(popup.wl_surface());
                let geom = from_client_rect(popup.window_geometry(), scale);
                if geom.size.w <= 0 || geom.size.h <= 0 {
                    continue;
                }
                let rect = Rectangle::new(origin + offset + geom.loc, geom.size);
                union = Some(union.map_or(rect, |acc| acc.merge(rect)));
            }
        }
        if self.shell.overview.is_none() {
            for menu in &self.shell.x11_menus {
                if menu.wl_surface().is_none() {
                    continue;
                }
                let rect = menu.last_configure();
                if rect.size.w > 0 && rect.size.h > 0 {
                    union = Some(union.map_or(rect, |acc| acc.merge(rect)));
                }
            }
        }
        union.unwrap_or_default()
    }

    fn tell_icon(resource: &MeridianWindowIconV1, icon: &Icon) {
        if let Some(name) = icon.set.as_ref().and_then(|set| set.name.as_ref()) {
            resource.name(name.clone());
        }
        let image = icon
            .set
            .as_ref()
            .and_then(|set| set.picture.as_ref())
            .or(icon.program.as_ref());
        if let Some(image) = image {
            send_image(image, |fd, width, height, stride| {
                resource.image(fd, width, height, stride);
            });
        }
        resource.done();
    }

    /// Draws each minimized window that changed since it was last drawn
    /// into a buffer of each dock showing it live. True while there are
    /// such windows: then they may draw again.
    pub(crate) fn draw_live_pictures(&mut self) -> bool {
        if !self.shell.desktop.live_previews {
            return false;
        }
        let kept_out = self.shell.kept_out();
        let mut live = false;
        let mut icons = std::mem::take(&mut self.dock.icons);
        for window_icon in &mut icons {
            let Some(window) = self.shell.window(window_icon.window) else {
                continue;
            };
            if window_icon.resource.version() < 3
                || !window.mapped
                || !window.minimized
                || kept_out.contains(&window.id)
            {
                continue;
            }
            // Live, so that it keeps drawing, though the picture as it was
            // minimized goes first, sent after this frame.
            live = true;
            if window.motion.is_none()
                && window.minimizations == window_icon.previewed
                && window.commits != window_icon.drawn
            {
                window_icon.drawn = window.commits;
                let size = picture_size(window);
                self.draw_live_picture(window_icon, size);
            }
        }
        self.dock.icons = icons;
        live
    }

    fn draw_live_picture(&mut self, window_icon: &mut WindowIcon, size: Size<i32, Logical>) {
        let fits = |dmabuf: &Dmabuf| dmabuf.size() == Size::new(size.w, size.h);
        window_icon.live.retain(|buffer| fits(&buffer.dmabuf));
        let free = match window_icon.live.iter().position(|buffer| !buffer.held) {
            Some(free) => free,
            None if window_icon.live.len() < LIVE_BUFFERS => {
                let Some(dmabuf) = self.backend.gpu_mut().picture_buffer(size) else {
                    return;
                };
                let index = self.dock.next_buffer;
                self.dock.next_buffer += 1;
                give_buffer(&window_icon.resource, index, &dmabuf);
                window_icon.live.push(LiveBuffer {
                    index,
                    dmabuf,
                    held: false,
                });
                window_icon.live.len() - 1
            }
            None => return,
        };
        let buffer = &mut window_icon.live[free];
        if self
            .backend
            .gpu_mut()
            .draw_picture_into(&mut self.shell, window_icon.window, size, &buffer.dmabuf)
            .is_some()
        {
            buffer.held = true;
            window_icon.resource.picture(buffer.index);
        }
    }

    pub(crate) fn take_preview(&mut self, id: WindowId) {
        let Some(size) = self.shell.window(id).map(picture_size) else {
            return;
        };
        let preview = self
            .backend
            .gpu_mut()
            .picture(&mut self.shell, id, size)
            .map(std::sync::Arc::new);
        if let Some(window) = self.shell.window_mut(id) {
            window.minimizations += 1;
            window.preview = preview;
        }
    }
}

fn picture_size(window: &Window) -> Size<i32, Logical> {
    const LARGEST: f64 = 256.0;
    let frame = window.frame();
    let longest = f64::from(frame.size.w.max(frame.size.h).max(1));
    let scale = (LARGEST / longest).min(1.0);
    (
        ((f64::from(frame.size.w) * scale).round() as i32).max(1),
        ((f64::from(frame.size.h) * scale).round() as i32).max(1),
    )
        .into()
}

fn give_buffer(resource: &MeridianWindowIconV1, index: u32, dmabuf: &Dmabuf) {
    let Some(plane) = dmabuf.planes().first() else {
        return;
    };
    let (format, size) = (dmabuf.format(), dmabuf.size());
    resource.picture_buffer(
        index,
        plane.fd.as_fd(),
        size.w.cast_unsigned(),
        size.h.cast_unsigned(),
        format.fourcc,
        (format.modifier >> 32) as u32,
        format.modifier as u32,
        plane.stride,
        plane.offset,
    );
}

fn icon_of(window: &Window, programs: &HashMap<u32, Arc<Image>>) -> Icon {
    let program = window
        .x11()
        .and_then(|x11| programs.get(&x11.window_id()))
        .cloned();
    Icon {
        set: icon::icon_of(window.wl_surface()),
        program,
    }
}

fn send_image(image: &Image, send: impl FnOnce(std::os::fd::BorrowedFd<'_>, u32, u32, u32)) {
    let expected = image
        .width
        .checked_mul(image.height)
        .and_then(|pixels| pixels.checked_mul(4))
        .and_then(|bytes| usize::try_from(bytes).ok());
    if image.width == 0 || image.height == 0 || expected != Some(image.pixels.len()) {
        return;
    }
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
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|pixel| [pixel[2], pixel[1], pixel[0], pixel[3]])
        .collect();
    file.write_all(&pixels)?;
    Ok(file.into())
}

#[derive(Debug)]
struct BoxesGlobal;

impl Binds<MeridianWindowBoxesV1> for BoxesGlobal {
    fn bind(
        &self,
        state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<MeridianWindowBoxesV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let manager = data_init.init(resource, Boxes);
        let mut told = None;
        if manager.version() >= 6 {
            let popup_box = state.active_window_popup_box();
            manager.popup(
                popup_box.loc.x,
                popup_box.loc.y,
                popup_box.size.w,
                popup_box.size.h,
            );
            told = Some(popup_box);
        }
        state.dock.managers.push((manager, told));
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Boxes;

impl Requests<MeridianWindowBoxesV1> for Boxes {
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
                let mut window_box = WindowBox {
                    resource,
                    window,
                    told: None,
                    told_corners: None,
                    told_tiled: None,
                    told_identifier: false,
                    told_workspace: None,
                };
                // Sent immediately without waiting for the next frame, which may
                // be a long way off when nothing moves.
                if let Some(window) = state.shell.window(window) {
                    state.tell_box(&mut window_box, window);
                }
                state.dock.boxes.push(window_box);
            }
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &MeridianWindowBoxesV1) {
        state
            .dock
            .managers
            .retain(|(manager, _)| manager != resource);
    }
}

#[derive(Debug)]
struct BoxData;

impl Requests<MeridianWindowBoxV1> for BoxData {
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

impl Binds<MeridianWindowIconsV1> for IconsGlobal {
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

impl Requests<MeridianWindowIconsV1> for Icons {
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
                    told_attention: None,
                    previewed: 0,
                    live: Vec::new(),
                    drawn: 0,
                });
            }
        }
    }
}

#[derive(Debug)]
struct IconData;

impl Requests<MeridianWindowIconV1> for IconData {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &MeridianWindowIconV1,
        request: meridian_window_icon_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        let meridian_window_icon_v1::Request::Release { index } = request else {
            return;
        };
        if let Some(buffer) = state
            .dock
            .icons
            .iter_mut()
            .filter(|window_icon| window_icon.resource == *resource)
            .flat_map(|window_icon| &mut window_icon.live)
            .find(|buffer| buffer.index == index)
        {
            buffer.held = false;
        }
    }

    fn destroyed(&self, state: &mut State, _client: ClientId, resource: &MeridianWindowIconV1) {
        state
            .dock
            .icons
            .retain(|window_icon| window_icon.resource != *resource);
    }
}

#[cfg(test)]
mod tests {
    use super::send_image;
    use crate::control::Image;

    #[test]
    fn zero_dimension_or_mismatched_image_is_not_sent() {
        let invalid = [
            Image {
                width: 16,
                height: 0,
                pixels: Vec::new(),
            },
            Image {
                width: 0,
                height: 16,
                pixels: Vec::new(),
            },
            Image {
                width: 2,
                height: 2,
                pixels: vec![0; 4],
            },
        ];
        for image in &invalid {
            let mut sent = false;
            send_image(image, |_, _, _, _| sent = true);
            assert!(
                !sent,
                "invalid image {:?}x{} was sent",
                image.width, image.height
            );
        }
        let valid = Image {
            width: 1,
            height: 1,
            pixels: vec![1, 2, 3, 4],
        };
        let mut received = None;
        send_image(&valid, |_, width, height, stride| {
            received = Some((width, height, stride));
        });
        assert_eq!(received, Some((1, 1, 4)));
    }
}
