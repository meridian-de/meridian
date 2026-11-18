//! Layer surfaces and their role.

use std::{
    cell::RefCell,
    sync::{Arc, PoisonError},
};

use meridian_canvas::Edit;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    protocol::{wl_output::WlOutput, wl_seat::WlSeat},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_surface_v1, zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
};

use super::{Bounds, LayerOptions, LayerRole, LayerSurface, Painted, Shared, Showing, Tint};
use crate::{
    display::{Display, Heard},
    view::Pulled,
};

impl LayerRole {
    pub(super) fn ack_configure(&self, serial: u32) {
        if let Some(layer) = &self.0 {
            layer.ack_configure(serial);
        }
    }
}

impl LayerSurface {
    pub(crate) fn pull_shut(&self, seat: &WlSeat, serial: u32) {
        self.painted.pull_shut(seat, serial);
    }

    pub(crate) fn pull_open(&self, seat: &WlSeat, serial: u32, pulled: Pulled) {
        self.painted.pull_open(seat, serial, pulled);
    }

    /// Whether something in front covers it whole, as a fullscreen window
    /// covers the top layer, so that it is not shown.
    pub(crate) fn covered(&self) -> bool {
        self.painted.told().covered
    }

    pub(crate) fn gauge(&self, size: Option<(u32, u32)>) {
        self.painted.gauge(size);
    }

    pub(crate) fn behind(&self) -> Option<u32> {
        self.painted.told().behind
    }

    pub(crate) fn tint(&self, asked: Option<(u32, u32, u32)>) {
        self.painted.tint(asked);
    }

    pub(crate) fn tinted(&self) -> Option<Tint> {
        self.painted.told().tinted
    }

    pub(crate) fn output(&self) -> Option<WlOutput> {
        self.painted.output()
    }

    /// The surface, its first commit sent: it has a size once the
    /// compositor configures it.
    pub fn new(display: &Display, options: &LayerOptions) -> Self {
        let painted = Painted::new(display);
        let shared = display.shared();
        let output = options
            .output
            .as_deref()
            .and_then(|name| display.output(name));
        let Some(layer_shell) = &shared.globals.layer_shell else {
            tracing::warn!(
                "the compositor has no layer shell for {:?}",
                options.namespace
            );
            painted.told().closed = true;
            return Self {
                layer: LayerRole(None),
                painted,
                reach: RefCell::new(None),
            };
        };
        let layer = layer_shell.get_layer_surface(
            &painted.surface,
            output.as_ref(),
            options.layer,
            options.namespace.clone(),
            &shared.handle,
            Arc::clone(&painted.told),
        );
        layer.set_size(options.size.0, options.size.1);
        layer.set_anchor(options.anchor);
        layer.set_exclusive_zone(options.exclusive_zone);
        let [top, right, bottom, left] = options.margins;
        layer.set_margin(top, right, bottom, left);
        layer.set_keyboard_interactivity(options.keyboard);
        let mut surface = Self {
            layer: LayerRole(Some(layer)),
            painted,
            reach: RefCell::new(None),
        };
        if options.passive {
            surface.reach(Some(Vec::new()));
        }
        surface.painted.show();
        if options.pull_extent > 0 {
            surface.painted.pull_extent(options.pull_extent);
            surface.painted.told().uncommitted = true;
        }
        surface
    }

    /// The size the compositor gave it, in logical pixels, once it did.
    pub fn size(&self) -> Option<(u32, u32)> {
        Showing::size(self)
    }

    /// Whether the compositor took it away for good.
    pub fn closed(&self) -> bool {
        Showing::closed(self)
    }

    /// Sends `edits` and commits them, with the size last configured.
    pub fn edit(&self, edits: &[Edit]) {
        Showing::edit(self, edits);
    }

    pub(crate) fn reconfigure(&self, was: &LayerOptions, now: &LayerOptions) {
        let Some(layer) = &self.layer.0 else {
            return;
        };
        if was.layer != now.layer && self.moves_between_layers() {
            layer.set_layer(now.layer);
        }
        if was.size != now.size {
            layer.set_size(now.size.0, now.size.1);
        }
        if was.anchor != now.anchor {
            layer.set_anchor(now.anchor);
        }
        if was.exclusive_zone != now.exclusive_zone {
            layer.set_exclusive_zone(now.exclusive_zone);
        }
        if was.margins != now.margins {
            let [top, right, bottom, left] = now.margins;
            layer.set_margin(top, right, bottom, left);
        }
        if was.keyboard != now.keyboard {
            layer.set_keyboard_interactivity(now.keyboard);
        }
        if was.passive != now.passive {
            self.reach(now.passive.then(Vec::new));
        }
        if was.pull_extent != now.pull_extent {
            self.painted.pull_extent(now.pull_extent);
        }
        self.painted.told().uncommitted = true;
    }

    pub(crate) fn moves_between_layers(&self) -> bool {
        self.layer
            .0
            .as_ref()
            .is_some_and(|layer| layer.version() >= 2)
    }

    pub(crate) fn let_go(&self) {
        self.reach(Some(Vec::new()));
    }

    pub(crate) fn take_back(&self, passive: bool) {
        self.reach(passive.then(Vec::new));
    }

    pub(crate) fn reach_solid(&self, solid: Vec<Bounds>) {
        if self.reach.borrow().as_ref() != Some(&solid) {
            self.reach(Some(solid));
        }
    }

    fn reach(&self, region: Option<Vec<Bounds>>) {
        let painted = &self.painted;
        match &region {
            None => painted.surface.set_input_region(None),
            Some(parts) => {
                let shared = painted.display.shared();
                let made = shared.globals.compositor.create_region(&shared.handle, ());
                for &(x, y, width, height) in parts {
                    made.add(x, y, width, height);
                }
                painted.surface.set_input_region(Some(&made));
                made.destroy();
            }
        }
        self.reach.replace(region);
        painted.told().uncommitted = true;
    }
}

impl Drop for LayerSurface {
    fn drop(&mut self) {
        if let Some(layer) = &self.layer.0 {
            layer.destroy();
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut told = told.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                told.configure = Some(serial);
                told.size = Some((width, height));
            }
            zwlr_layer_surface_v1::Event::Closed => told.closed = true,
            _ => return,
        }
        heard.changed = true;
    }
}
