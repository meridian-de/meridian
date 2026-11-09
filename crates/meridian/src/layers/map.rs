//! Where the layer surfaces of an output go: anchored to its edges, apart
//! by their margins, each kept out of the zones the others before it keep.
//! Those over the windows that take the keyboard are kept above the
//! on-screen keyboard while it is up, so what is typed into stays in view.

use std::sync::{Mutex, MutexGuard};

use wayland_protocols_wlr::layer_shell::v1::server::zwlr_layer_surface_v1::Anchor;
use wayland_server::{Resource, protocol::wl_surface::WlSurface};

use super::shell::{KeyboardInteractivity, Layer, LayerSurface};
use crate::{
    compositor::{TraversalAction, with_surface_tree_downward},
    geometry::{Logical, Point, Rectangle, Size},
    on_screen_keyboard,
    outputs::Output,
    shell::output_area,
};

/// The layer surfaces of an output, in the order they came, and what of it
/// their zones leave.
#[derive(Debug)]
pub struct LayerMap {
    layers: Vec<LayerSurface>,
    usable: Rectangle<i32, Logical>,
}

/// The layer map of `output`.
pub fn map_of(output: &Output) -> MutexGuard<'_, LayerMap> {
    output.user_data().insert_if_missing(|| {
        Mutex::new(LayerMap {
            layers: Vec::new(),
            usable: Rectangle::from_size(output_area(output).size),
        })
    });
    output
        .user_data()
        .get::<Mutex<LayerMap>>()
        .expect("inserted above")
        .lock()
        .expect("an output's layer map")
}

impl LayerMap {
    pub fn layers(&self) -> impl DoubleEndedIterator<Item = &LayerSurface> {
        self.layers.iter()
    }

    pub fn layers_on(&self, layer: Layer) -> impl DoubleEndedIterator<Item = &LayerSurface> {
        self.layers
            .iter()
            .filter(move |surface| surface.layer() == layer)
    }

    /// The layer surface whose surface is `surface`.
    pub fn layer_of(&self, surface: &WlSurface) -> Option<&LayerSurface> {
        self.layers
            .iter()
            .find(|layer| layer.wl_surface() == surface)
    }

    /// What of the output, in its own coordinates, no layer surface keeps
    /// for itself.
    pub fn usable(&self) -> Rectangle<i32, Logical> {
        self.usable
    }

    pub fn map(&mut self, layer: &LayerSurface, output: &Output) {
        if !self.layers.contains(layer) {
            self.layers.push(layer.clone());
        }
        self.arrange(output);
    }

    pub fn unmap(&mut self, layer: &LayerSurface, output: &Output) {
        let Some(at) = self.layers.iter().position(|kept| kept == layer) else {
            return;
        };
        self.layers.remove(at);
        layer.place(None);
        if layer.wl_surface().is_alive() {
            for_tree(layer.wl_surface(), |surface| output.leave(surface));
        }
        self.arrange(output);
    }

    /// Places every layer surface and tells those configured before of a
    /// new size: those keeping a zone first, along the top and the bottom
    /// before the sides, then the rest in what they leave, but for those
    /// asking to reach past the zones.
    pub fn arrange(&mut self, output: &Output) {
        self.layers.retain(LayerSurface::alive);
        let whole = Rectangle::from_size(output_area(output).size);
        let keys = on_screen_keyboard::keyboard_room(output);
        let mut usable = whole;
        let (mut keeping, rest): (Vec<_>, Vec<_>) = self
            .layers
            .iter()
            .partition(|layer| layer.asked().exclusive_edge().is_some());
        // Bars along the top and the bottom span the output, and those
        // along a side fit between them, whichever came first.
        keeping.sort_by_key(|layer| {
            layer
                .asked()
                .exclusive_edge()
                .is_some_and(|edge| edge == Anchor::Left || edge == Anchor::Right)
        });
        for layer in keeping.into_iter().chain(rest) {
            for_tree(layer.wl_surface(), |surface| output.enter(surface));
            let asked = layer.asked();
            // Docked keys take the dock's place, which gives it up to them.
            let docked_keys = layer.namespace() == on_screen_keyboard::NAMESPACE
                && on_screen_keyboard::docked(layer);
            let mut bounds = if asked.exclusive_zone < 0 || docked_keys {
                whole
            } else {
                usable
            };
            let typed_into = matches!(asked.layer, Layer::Top | Layer::Overlay)
                && asked.keyboard_interactivity != KeyboardInteractivity::None
                && layer.namespace() != on_screen_keyboard::NAMESPACE;
            if typed_into {
                let bottom = (bounds.loc.y + bounds.size.h).min(whole.size.h - keys);
                bounds.size.h = (bottom - bounds.loc.y).max(0);
            }
            let margin = asked.margin;
            let (x, width) = span(
                (bounds.loc.x, bounds.size.w),
                asked.size.w,
                (asked.anchor.contains(Anchor::Left), margin.left),
                (asked.anchor.contains(Anchor::Right), margin.right),
            );
            let (y, height) = span(
                (bounds.loc.y, bounds.size.h),
                asked.size.h,
                (asked.anchor.contains(Anchor::Top), margin.top),
                (asked.anchor.contains(Anchor::Bottom), margin.bottom),
            );
            layer.place(Some(Rectangle::new(
                Point::from((x, y)),
                Size::from((width, height)),
            )));
            layer.configure(false);
            let Some(edge) = asked.exclusive_edge() else {
                continue;
            };
            let kept = |margin: i32| asked.exclusive_zone.saturating_add(margin);
            if edge == Anchor::Top {
                let kept = kept(margin.top);
                usable.loc.y = usable.loc.y.saturating_add(kept);
                usable.size.h = usable.size.h.saturating_sub(kept);
            } else if edge == Anchor::Bottom {
                usable.size.h = usable.size.h.saturating_sub(kept(margin.bottom));
            } else if edge == Anchor::Left {
                let kept = kept(margin.left);
                usable.loc.x = usable.loc.x.saturating_add(kept);
                usable.size.w = usable.size.w.saturating_sub(kept);
            } else if edge == Anchor::Right {
                usable.size.w = usable.size.w.saturating_sub(kept(margin.right));
            }
        }
        usable.size.w = usable.size.w.max(0);
        usable.size.h = usable.size.h.max(0);
        self.usable = usable;
    }
}

fn span(
    (start, length): (i32, i32),
    asked: i32,
    (near, near_margin): (bool, i32),
    (far, far_margin): (bool, i32),
) -> (i32, i32) {
    let near_margin = if near { near_margin } else { 0 };
    let far_margin = if far { far_margin } else { 0 };
    let room = length
        .saturating_sub(near_margin)
        .saturating_sub(far_margin)
        .max(0);
    let size = if asked == 0 { room } else { asked.min(room) };
    let at = match (near, far) {
        (true, false) => start.saturating_add(near_margin),
        (false, true) => start
            .saturating_add(length)
            .saturating_sub(far_margin)
            .saturating_sub(size),
        _ => start
            .saturating_add(near_margin)
            .saturating_add((room - size) / 2),
    };
    (at, size)
}

fn for_tree(root: &WlSurface, mut each: impl FnMut(&WlSurface)) {
    let mut walk = |root: &WlSurface| {
        with_surface_tree_downward(
            root,
            &(),
            |_, _, ()| TraversalAction::DoChildren(()),
            |surface, _, ()| each(surface),
            |_, _, ()| true,
        );
    };
    walk(root);
    for (popup, _) in crate::xdg::popups_of(root) {
        walk(popup.wl_surface());
    }
}
