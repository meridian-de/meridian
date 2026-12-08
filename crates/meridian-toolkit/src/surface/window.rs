//! Windows, their states, controls and the keyboard shortcuts they inhibit.

use std::{
    cell::{Cell, RefCell},
    sync::{Arc, PoisonError},
    time::Instant,
};

use meridian_canvas::Edit;
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    protocol::{wl_seat::WlSeat, wl_surface::WlSurface},
};
use wayland_protocols::{
    wp::keyboard_shortcuts_inhibit::zv1::client::{
        zwp_keyboard_shortcuts_inhibitor_v1,
        zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
    },
    xdg::{
        foreign::zv2::client::{zxdg_imported_v2, zxdg_imported_v2::ZxdgImportedV2},
        shell::client::{xdg_toplevel, xdg_toplevel::XdgToplevel},
    },
};

use super::{CORNER_REACH, Painted, Shared, Showing, WindowOptions, WindowState, WindowSurface};
#[cfg(feature = "own-drawing")]
use super::{Canvas, FRAME_ROOM};
#[cfg(feature = "own-drawing")]
use crate::drawing::Frame;
use crate::{
    display::{Display, Heard},
    seat::Input,
    view::{Cursor, Finger, Modifiers},
};

impl Showing for WindowSurface {
    fn size(&self) -> Option<(u32, u32)> {
        self.painted.told().size
    }

    fn closed(&self) -> bool {
        self.painted.told().closed
    }

    fn pending(&self) -> bool {
        self.painted.told().awaits_commit()
    }

    fn take_settled(&self) -> Vec<u32> {
        std::mem::take(&mut self.painted.told().settled)
    }

    fn take_input(&self) -> Vec<(Input, Instant)> {
        let input = std::mem::take(&mut self.painted.told().input);
        let before = self.on_frame.get();
        let input = input
            .into_iter()
            .filter(|(input, _)| match *input {
                Input::Down { x, y, .. } => {
                    let Some(edge) = self.edge_at((x, y)) else {
                        return true;
                    };
                    if let Some((seat, serial)) = self.painted.display.pressed() {
                        self.toplevel.resize(&seat, serial, edge);
                    }
                    false
                }
                Input::Moved {
                    by: Finger::Pointer,
                    x,
                    y,
                } => {
                    self.on_frame.set(self.edge_at((x, y)).map(edge_cursor));
                    true
                }
                Input::Left => {
                    self.on_frame.set(None);
                    true
                }
                _ => true,
            })
            .collect();
        if self.on_frame.get() != before {
            self.want_cursor(self.cursor.get());
            self.painted.display.show_cursors();
        }
        input
    }

    fn put_back(&self, mut input: Vec<(Input, Instant)>) {
        let mut told = self.painted.told();
        input.append(&mut told.input);
        told.input = input;
    }

    fn edit(&self, edits: &[Edit]) {
        #[cfg(feature = "own-drawing")]
        if let Some(Canvas::Own(canvas)) = &self.painted.canvas {
            canvas.set_frame(self.frame());
            self.set_geometry(self.content.get());
        }
        self.painted
            .edit(edits, |serial| self.xdg.ack_configure(serial));
    }

    fn take_frame(&self) -> bool {
        self.painted.take_frame()
    }

    fn await_frame(&self) {
        self.painted.await_frame();
    }

    fn wl_surface(&self) -> &WlSurface {
        &self.painted.surface
    }

    fn want_cursor(&self, cursor: Option<Cursor>) {
        self.cursor.set(cursor);
        self.painted.told().cursor = self.on_frame.get().or(cursor);
    }
}

impl WindowSurface {
    pub(crate) fn toplevel(&self) -> &XdgToplevel {
        &self.toplevel
    }

    pub(crate) fn output(&self) -> Option<wayland_client::protocol::wl_output::WlOutput> {
        self.painted.output()
    }

    pub(crate) fn new(
        display: &Display,
        options: &WindowOptions,
        least: (u32, u32),
        parent_toplevel: Option<&XdgToplevel>,
    ) -> Self {
        let mut painted = Painted::new(display);
        let shared = display.shared();
        let handle = &shared.handle;
        let xdg = shared.globals.wm_base.get_xdg_surface(
            &painted.surface,
            handle,
            Arc::clone(&painted.told),
        );
        let toplevel = xdg.get_toplevel(handle, Arc::clone(&painted.told));
        toplevel.set_title(options.title.clone());
        toplevel.set_app_id(options.app_id.clone());
        if let Some(parent) = parent_toplevel {
            toplevel.set_parent(Some(parent));
        }
        let pixels = |length: u32| i32::try_from(length).unwrap_or(i32::MAX);
        toplevel.set_min_size(pixels(least.0), pixels(least.1));
        if options.maximized {
            toplevel.set_maximized();
        }
        let heard = shared.heard.borrow();
        let imported =
            options
                .parent
                .as_ref()
                .zip(heard.importer.as_ref())
                .map(|(parent, importer)| {
                    let imported =
                        importer.import_toplevel(parent.clone(), handle, Arc::clone(&painted.told));
                    imported.set_parent_of(&painted.surface);
                    imported
                });
        let dialog = heard
            .dialogs
            .as_ref()
            .filter(|_| options.modal)
            .map(|dialogs| {
                let dialog = dialogs.get_xdg_dialog(&toplevel, handle, ());
                dialog.set_modal();
                dialog
            });
        if let (Some(tags), Some(tag)) = (
            heard.toplevel_tags.as_ref(),
            options.tag.as_deref().filter(|tag| !tag.is_empty()),
        ) {
            tags.set_toplevel_tag(&toplevel, tag.to_owned());
        }
        drop(heard);
        painted.paint();
        painted.round(options.corners);
        painted.surface.commit();
        display.flush();
        Self {
            toplevel,
            xdg,
            dialog,
            imported,
            inhibitor: RefCell::default(),
            painted,
            corners: Cell::new(options.corners),
            least: Cell::new(least),
            content: Cell::default(),
            geometry: Cell::default(),
            cursor: Cell::default(),
            on_frame: Cell::default(),
        }
    }

    #[cfg_attr(
        not(feature = "own-drawing"),
        expect(clippy::unused_self, reason = "uses self when own-drawing is enabled")
    )]
    pub(crate) fn frame_room(&self) -> u32 {
        #[cfg(feature = "own-drawing")]
        {
            let own = matches!(self.painted.canvas, Some(Canvas::Own(_)));
            let told = self.painted.told();
            let state = told.window.unwrap_or_default();
            if own && !told.tiled && !state.maximized && !state.fullscreen {
                FRAME_ROOM
            } else {
                0
            }
        }
        #[cfg(not(feature = "own-drawing"))]
        {
            0
        }
    }

    #[cfg(feature = "own-drawing")]
    fn frame(&self) -> Option<Frame> {
        let room = self.frame_room();
        (room > 0).then(|| Frame {
            room,
            radius: match self.corners.get() {
                0 => meridian_style::WINDOW_RADIUS,
                corners => corners as f32,
            },
            active: self.state().active,
        })
    }

    #[cfg_attr(
        not(feature = "own-drawing"),
        expect(clippy::unused_self, reason = "uses self when own-drawing is enabled")
    )]
    fn corner_reach(&self) -> f32 {
        #[cfg(feature = "own-drawing")]
        {
            let radius = self
                .frame()
                .zip(match &self.painted.canvas {
                    Some(Canvas::Own(canvas)) => Some(canvas.corner_scale()),
                    _ => None,
                })
                .map_or(0.0, |(frame, scale)| frame.radius * scale);
            CORNER_REACH.max(radius)
        }
        #[cfg(not(feature = "own-drawing"))]
        {
            CORNER_REACH
        }
    }

    fn edge_at(&self, (x, y): (f32, f32)) -> Option<xdg_toplevel::ResizeEdge> {
        use xdg_toplevel::ResizeEdge;
        let room = self.frame_room() as f32;
        if room == 0.0 {
            return None;
        }
        let (width, height) = self.content.get();
        let (width, height) = (width as f32, height as f32);
        let (x, y) = (x - room, y - room);
        let (left, right, top, bottom) = (x < 0.0, x >= width, y < 0.0, y >= height);
        let reach = self.corner_reach();
        let near = |at: f32, length: f32| (at < reach, at >= length - reach);
        let ((near_left, near_right), (near_top, near_bottom)) = (near(x, width), near(y, height));
        Some(if (top && near_left) || (left && near_top) {
            ResizeEdge::TopLeft
        } else if (top && near_right) || (right && near_top) {
            ResizeEdge::TopRight
        } else if (bottom && near_left) || (left && near_bottom) {
            ResizeEdge::BottomLeft
        } else if (bottom && near_right) || (right && near_bottom) {
            ResizeEdge::BottomRight
        } else if top {
            ResizeEdge::Top
        } else if bottom {
            ResizeEdge::Bottom
        } else if left {
            ResizeEdge::Left
        } else if right {
            ResizeEdge::Right
        } else {
            return None;
        })
    }

    pub(crate) fn keep_shortcuts(&self, keep: bool) {
        let mut inhibitor = self.inhibitor.borrow_mut();
        if keep == inhibitor.is_some() {
            return;
        }
        if let Some(inhibitor) = inhibitor.take() {
            inhibitor.destroy();
            let mut told = self.painted.told();
            told.keeps_shortcuts = false;
            told.shortcuts_taken_back = None;
            return;
        }
        let shared = self.painted.display.shared();
        let made = shared
            .heard
            .borrow()
            .shortcuts_inhibit
            .clone()
            .zip(self.painted.display.seat())
            .map(|(manager, seat)| {
                manager.inhibit_shortcuts(
                    &self.painted.surface,
                    &seat,
                    &shared.handle,
                    Arc::clone(&self.painted.told),
                )
            });
        *inhibitor = made;
    }

    pub(crate) fn take_shortcuts_taken_back(&self) -> Option<Modifiers> {
        self.painted.told().shortcuts_taken_back.take()
    }

    pub(crate) fn configured(&self) -> Option<(u32, u32)> {
        self.painted.told().size
    }

    pub(crate) fn state(&self) -> WindowState {
        self.painted.told().window.unwrap_or_default()
    }

    pub(crate) fn take_close_asked(&self) -> bool {
        let mut told = self.painted.told();
        std::mem::take(&mut told.close_asked) | std::mem::take(&mut told.orphaned)
    }

    pub(crate) fn reconfigure(&self, was: &WindowOptions, now: &WindowOptions, least: (u32, u32)) {
        if was.title != now.title {
            self.toplevel.set_title(now.title.clone());
        }
        if was.corners != now.corners {
            self.painted.round(now.corners);
            self.corners.set(now.corners);
        }
        self.least.set(least);
        let pixels = |length: u32| i32::try_from(length).unwrap_or(i32::MAX);
        self.toplevel.set_min_size(pixels(least.0), pixels(least.1));
        self.painted.told().uncommitted = true;
    }

    pub(crate) fn set_least(&self, least: (u32, u32)) {
        if self.least.replace(least) == least {
            return;
        }
        let pixels = |length: u32| i32::try_from(length).unwrap_or(i32::MAX);
        self.toplevel.set_min_size(pixels(least.0), pixels(least.1));
        self.painted.told().uncommitted = true;
    }

    pub(crate) fn set_geometry(&self, size: (u32, u32)) {
        self.content.set(size);
        let pixels = |length: u32| i32::try_from(length).unwrap_or(i32::MAX);
        let room = pixels(self.frame_room());
        let geometry = (room, room, pixels(size.0), pixels(size.1));
        if self.geometry.replace(Some(geometry)) != Some(geometry) {
            self.xdg
                .set_window_geometry(geometry.0, geometry.1, geometry.2, geometry.3);
        }
    }

    pub(crate) fn start_move(&self, seat: &WlSeat, serial: u32) {
        self.toplevel._move(seat, serial);
    }

    pub(crate) fn toggle_maximized(&self) {
        if self.state().maximized {
            self.toplevel.unset_maximized();
        } else {
            self.toplevel.set_maximized();
        }
    }

    pub(crate) fn set_fullscreen(&self, fullscreen: bool) {
        if fullscreen {
            self.toplevel.set_fullscreen(None);
        } else {
            self.toplevel.unset_fullscreen();
        }
    }

    pub(crate) fn minimize(&self) {
        self.toplevel.set_minimized();
    }

    pub(crate) fn show_menu(&self, seat: &WlSeat, serial: u32, at: (f32, f32)) {
        self.toplevel
            .show_window_menu(seat, serial, at.0.round() as i32, at.1.round() as i32);
    }
}

impl Drop for WindowSurface {
    fn drop(&mut self) {
        if let Some(dialog) = &self.dialog {
            dialog.destroy();
        }
        if let Some(imported) = &self.imported {
            imported.destroy();
        }
        if let Some(inhibitor) = self.inhibitor.take() {
            inhibitor.destroy();
        }
        self.toplevel.destroy();
        self.xdg.destroy();
    }
}

fn edge_cursor(edge: xdg_toplevel::ResizeEdge) -> Cursor {
    use xdg_toplevel::ResizeEdge;
    match edge {
        ResizeEdge::Top => Cursor::NorthResize,
        ResizeEdge::TopRight => Cursor::NorthEastResize,
        ResizeEdge::Right => Cursor::EastResize,
        ResizeEdge::BottomRight => Cursor::SouthEastResize,
        ResizeEdge::Bottom => Cursor::SouthResize,
        ResizeEdge::BottomLeft => Cursor::SouthWestResize,
        ResizeEdge::Left => Cursor::WestResize,
        _ => Cursor::NorthWestResize,
    }
}

impl Dispatch<ZwpKeyboardShortcutsInhibitorV1, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &ZwpKeyboardShortcutsInhibitorV1,
        event: zwp_keyboard_shortcuts_inhibitor_v1::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Active => told.keeps_shortcuts = true,
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => {
                if std::mem::take(&mut told.keeps_shortcuts) {
                    told.shortcuts_taken_back = Some(heard.keys.modifiers());
                }
            }
            _ => return,
        }
        heard.changed = true;
    }
}

impl Dispatch<XdgToplevel, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                let side = |side: i32| u32::try_from(side).unwrap_or(0);
                told.size = Some((side(width), side(height)));
                let mut state = WindowState {
                    no_maximize: told.no_maximize,
                    ..WindowState::default()
                };
                told.tiled = false;
                told.suspended = false;
                told.resizing = false;
                for named in states
                    .chunks_exact(4)
                    .filter_map(|bytes| bytes.try_into().ok())
                    .map(u32::from_ne_bytes)
                    .filter_map(|named| xdg_toplevel::State::try_from(named).ok())
                {
                    match named {
                        xdg_toplevel::State::Activated => state.active = true,
                        xdg_toplevel::State::Maximized => state.maximized = true,
                        xdg_toplevel::State::Fullscreen => state.fullscreen = true,
                        xdg_toplevel::State::Resizing => told.resizing = true,
                        xdg_toplevel::State::TiledLeft
                        | xdg_toplevel::State::TiledRight
                        | xdg_toplevel::State::TiledTop
                        | xdg_toplevel::State::TiledBottom => told.tiled = true,
                        xdg_toplevel::State::Suspended => {
                            told.suspended = true;
                            state.suspended = true;
                        }
                        _ => {}
                    }
                }
                told.window = Some(state);
            }
            xdg_toplevel::Event::WmCapabilities { capabilities } => {
                let maximize = u32::from(xdg_toplevel::WmCapabilities::Maximize);
                told.no_maximize = !capabilities
                    .chunks_exact(4)
                    .filter_map(|bytes| bytes.try_into().ok())
                    .any(|bytes| u32::from_ne_bytes(bytes) == maximize);
            }
            xdg_toplevel::Event::Close => told.close_asked = true,
            _ => return,
        }
        heard.changed = true;
    }
}

impl Dispatch<ZxdgImportedV2, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &ZxdgImportedV2,
        event: zxdg_imported_v2::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zxdg_imported_v2::Event::Destroyed = event {
            told.lock().unwrap_or_else(PoisonError::into_inner).orphaned = true;
            heard.changed = true;
        }
    }
}
