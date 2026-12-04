//! Popups placed against their parent.

use std::sync::{Arc, PoisonError};

use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, protocol::wl_seat::WlSeat};
use wayland_protocols::xdg::shell::client::{
    xdg_popup::{self, XdgPopup},
    xdg_positioner::{self as positioner, ConstraintAdjustment, XdgPositioner},
};

use super::{Bounds, Painted, Parent, Placement, PopupSurface, Room, Shared, Showing};
use crate::{
    display::{Display, Heard},
    view::{Align, Side},
};

impl PopupSurface {
    pub(crate) fn new(
        display: &Display,
        parent: Parent<'_>,
        placement: Placement,
        grabbing: Option<(WlSeat, u32)>,
        register_menu: bool,
    ) -> Self {
        let mut painted = Painted::new(display);
        let shared = display.shared();
        let handle = &shared.handle;
        let xdg = shared.globals.wm_base.get_xdg_surface(
            &painted.surface,
            handle,
            Arc::clone(&painted.told),
        );
        let positioner = positioner(display, placement);
        let popup = match parent {
            Parent::Layer(layer) => {
                let popup = xdg.get_popup(None, &positioner, handle, Arc::clone(&painted.told));
                if let Some(role) = &layer.layer.0 {
                    role.get_popup(&popup);
                }
                popup
            }
            Parent::Window(window) => xdg.get_popup(
                Some(&window.xdg),
                &positioner,
                handle,
                Arc::clone(&painted.told),
            ),
            Parent::Popup(parent) => xdg.get_popup(
                Some(&parent.xdg),
                &positioner,
                handle,
                Arc::clone(&painted.told),
            ),
        };
        positioner.destroy();
        painted.told().opened_from = match parent {
            Parent::Layer(layer) => Some(layer.wl_surface().id()),
            Parent::Window(window) => Some(window.wl_surface().id()),
            Parent::Popup(parent) => parent.painted.told().opened_from.clone(),
        };
        if let Some((seat, serial)) = &grabbing {
            popup.grab(seat, *serial);
        }
        if grabbing.is_some() || register_menu {
            shared
                .heard
                .borrow_mut()
                .menus
                .push(painted.surface.clone());
        }
        painted.show();
        Self {
            popup,
            xdg,
            painted,
            grab: grabbing,
        }
    }

    pub(crate) fn grab(&self) -> Option<(WlSeat, u32)> {
        self.grab.clone()
    }

    pub(crate) fn register_menu(&self) {
        let shared = self.painted.display.shared();
        let mut heard = shared.heard.borrow_mut();
        if !heard
            .menus
            .iter()
            .any(|surface| surface.id() == self.painted.surface.id())
        {
            heard.menus.push(self.painted.surface.clone());
        }
    }

    /// Removes this popup from the active menu list when it is retired, so a
    /// fading-out ungrabbed menu does not swallow presses on sibling windows.
    pub(crate) fn unregister_menu(&self) {
        let shared = self.painted.display.shared();
        let id = self.painted.surface.id();
        shared
            .heard
            .borrow_mut()
            .menus
            .retain(|surface| surface.id() != id);
    }

    pub(crate) fn reposition(&self, placement: Placement) {
        let positioner = positioner(&self.painted.display, placement);
        self.popup.reposition(&positioner, 0);
        positioner.destroy();
    }

    pub(crate) fn placed(&self) -> Option<Bounds> {
        self.painted.told().placed
    }

    pub(crate) fn shape(&self, room: Room, size: (u32, u32), passive: bool) {
        let painted = &self.painted;
        let pixels = |length: u32| i32::try_from(length).unwrap_or(i32::MAX);
        let (x, y, width, height) = (
            pixels(room.left),
            pixels(room.top),
            pixels(size.0),
            pixels(size.1),
        );
        self.xdg.set_window_geometry(x, y, width, height);
        let shared = painted.display.shared();
        let region = shared.globals.compositor.create_region(&shared.handle, ());
        if !passive {
            region.add(x, y, width, height);
        }
        painted.surface.set_input_region(Some(&region));
        region.destroy();
        painted.told().uncommitted = true;
    }
}

impl Drop for PopupSurface {
    fn drop(&mut self) {
        self.popup.destroy();
        self.xdg.destroy();
    }
}

fn positioner(display: &Display, placement: Placement) -> XdgPositioner {
    let shared = display.shared();
    let positioner = shared.globals.wm_base.create_positioner(&shared.handle, ());
    let (x, y, width, height) = placement.anchor;
    positioner.set_anchor_rect(x, y, width.max(1), height.max(1));
    let size = |side: u32| i32::try_from(side.max(1)).unwrap_or(i32::MAX);
    positioner.set_size(size(placement.size.0), size(placement.size.1));
    // With no room on either side it slides onto the output too, over
    // its view to stay inside the output, and one larger than the
    // output is cut to it, for what it holds to scroll.
    let slides = ConstraintAdjustment::SlideX
        | ConstraintAdjustment::SlideY
        | ConstraintAdjustment::ResizeX
        | ConstraintAdjustment::ResizeY;
    let (anchor, gravity, adjustment) = if placement.pointer {
        let end_x = matches!(placement.align, Align::End);
        let (anchor, gravity) = match (placement.side, end_x) {
            (Side::Top, false) => (positioner::Anchor::TopRight, positioner::Gravity::TopRight),
            (Side::Top, true) => (positioner::Anchor::TopLeft, positioner::Gravity::TopLeft),
            (_, false) => (
                positioner::Anchor::BottomRight,
                positioner::Gravity::BottomRight,
            ),
            (_, true) => (
                positioner::Anchor::BottomLeft,
                positioner::Gravity::BottomLeft,
            ),
        };
        (
            anchor,
            gravity,
            ConstraintAdjustment::FlipX | ConstraintAdjustment::FlipY | slides,
        )
    } else {
        let (anchor, gravity, adjustment) = match placement.side {
            Side::Top => (
                positioner::Anchor::Top,
                positioner::Gravity::Top,
                ConstraintAdjustment::FlipY | slides,
            ),
            Side::Bottom => (
                positioner::Anchor::Bottom,
                positioner::Gravity::Bottom,
                ConstraintAdjustment::FlipY | slides,
            ),
            Side::Left => (
                positioner::Anchor::Left,
                positioner::Gravity::Left,
                ConstraintAdjustment::FlipX | slides,
            ),
            Side::Right => (
                positioner::Anchor::Right,
                positioner::Gravity::Right,
                ConstraintAdjustment::FlipX | slides,
            ),
        };
        let (anchor, gravity) = aligned(anchor, gravity, placement.align);
        (anchor, gravity, adjustment)
    };
    positioner.set_anchor(anchor);
    positioner.set_gravity(gravity);
    positioner.set_offset(placement.offset.0, placement.offset.1);
    positioner.set_constraint_adjustment(adjustment);
    positioner
}

fn aligned(
    anchor: positioner::Anchor,
    gravity: positioner::Gravity,
    align: Align,
) -> (positioner::Anchor, positioner::Gravity) {
    use positioner::{Anchor as A, Gravity as G};
    match (anchor, align) {
        (A::Top, Align::Start) => (A::TopLeft, G::TopRight),
        (A::Top, Align::End) => (A::TopRight, G::TopLeft),
        (A::Bottom, Align::Start) => (A::BottomLeft, G::BottomRight),
        (A::Bottom, Align::End) => (A::BottomRight, G::BottomLeft),
        (A::Left, Align::Start) => (A::TopLeft, G::BottomLeft),
        (A::Left, Align::End) => (A::BottomLeft, G::TopLeft),
        (A::Right, Align::Start) => (A::TopRight, G::BottomRight),
        (A::Right, Align::End) => (A::BottomRight, G::TopRight),
        // The middle, or a corner already.
        _ => (anchor, gravity),
    }
}

impl Dispatch<XdgPopup, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &XdgPopup,
        event: xdg_popup::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            xdg_popup::Event::Configure {
                x,
                y,
                width,
                height,
            } => {
                let side = |side: i32| u32::try_from(side).unwrap_or(0);
                told.size = Some((side(width), side(height)));
                told.placed = Some((x, y, width, height));
            }
            xdg_popup::Event::PopupDone => told.closed = true,
            _ => return,
        }
        heard.changed = true;
    }
}
