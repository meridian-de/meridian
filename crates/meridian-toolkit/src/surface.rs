//! Surfaces that show a canvas: layer surfaces, along the edges of an
//! output or over everything.

use std::sync::{Arc, Mutex, PoisonError};

use meridian_canvas::Edit;
use wayland_client::{Connection, Dispatch, QueueHandle, protocol::wl_surface::WlSurface};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::{
    self, ZwlrLayerSurfaceV1,
};

pub use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer, zwlr_layer_surface_v1::Anchor,
    zwlr_layer_surface_v1::KeyboardInteractivity,
};

use crate::{
    display::{Display, Heard},
    protocol::meridian_canvas_v1::{self, MeridianCanvasV1},
    seat::Input,
};

/// The most bytes of edits one request carries, inside Wayland's 4 KiB a
/// message.
const CHUNK: usize = 3000;

/// Where a layer surface goes and how it takes the keyboard.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerOptions {
    pub layer: Layer,
    pub anchor: Anchor,
    /// In logical pixels; 0 across or down stretches it between the edges
    /// it is anchored to.
    pub size: (u32, u32),
    /// The room it keeps from windows along its edge, or -1 to go over
    /// what others keep.
    pub exclusive_zone: i32,
    /// From the top, right, bottom and left edges.
    pub margins: [i32; 4],
    pub keyboard: KeyboardInteractivity,
    /// What it is, for the compositor's rules.
    pub namespace: String,
}

impl Default for LayerOptions {
    fn default() -> Self {
        Self {
            layer: Layer::Top,
            anchor: Anchor::empty(),
            size: (0, 0),
            exclusive_zone: 0,
            margins: [0; 4],
            keyboard: KeyboardInteractivity::None,
            namespace: String::new(),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Told {
    configure: Option<u32>,
    size: Option<(u32, u32)>,
    closed: bool,
    pub(crate) input: Vec<Input>,
    settled: Vec<u32>,
}

pub(crate) type Shared = Arc<Mutex<Told>>;

/// A layer surface showing a canvas.
pub struct LayerSurface {
    display: Display,
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    canvas: MeridianCanvasV1,
    told: Shared,
}

impl LayerSurface {
    /// The surface, its first commit sent: it has a size once the
    /// compositor configures it.
    pub fn new(display: &Display, options: &LayerOptions) -> Self {
        let shared = display.shared();
        let handle = &shared.handle;
        let told = Shared::default();
        let surface = shared
            .globals
            .compositor
            .create_surface(handle, Arc::clone(&told));
        let layer = shared.globals.layer_shell.get_layer_surface(
            &surface,
            None,
            options.layer,
            options.namespace.clone(),
            handle,
            Arc::clone(&told),
        );
        layer.set_size(options.size.0, options.size.1);
        layer.set_anchor(options.anchor);
        layer.set_exclusive_zone(options.exclusive_zone);
        let [top, right, bottom, left] = options.margins;
        layer.set_margin(top, right, bottom, left);
        layer.set_keyboard_interactivity(options.keyboard);
        let canvas = shared
            .globals
            .canvases
            .get_canvas(&surface, handle, Arc::clone(&told));
        surface.commit();
        display.flush();
        Self {
            display: display.clone(),
            surface,
            layer,
            canvas,
            told,
        }
    }

    fn told(&self) -> std::sync::MutexGuard<'_, Told> {
        self.told.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The size the compositor gave it, in logical pixels, once it did.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.told().size
    }

    /// Whether the compositor took it away for good.
    pub fn closed(&self) -> bool {
        self.told().closed
    }

    /// Whether it was configured since it last committed.
    pub(crate) fn configuring(&self) -> bool {
        self.told().configure.is_some()
    }

    pub(crate) fn take_settled(&self) -> Vec<u32> {
        std::mem::take(&mut self.told().settled)
    }

    pub(crate) fn take_input(&self) -> Vec<Input> {
        std::mem::take(&mut self.told().input)
    }

    pub(crate) fn reconfigure(&self, was: &LayerOptions, now: &LayerOptions) {
        if was.size != now.size {
            self.layer.set_size(now.size.0, now.size.1);
        }
        if was.anchor != now.anchor {
            self.layer.set_anchor(now.anchor);
        }
        if was.exclusive_zone != now.exclusive_zone {
            self.layer.set_exclusive_zone(now.exclusive_zone);
        }
        if was.margins != now.margins {
            let [top, right, bottom, left] = now.margins;
            self.layer.set_margin(top, right, bottom, left);
        }
        if was.keyboard != now.keyboard {
            self.layer.set_keyboard_interactivity(now.keyboard);
        }
    }

    /// Sends `edits` and commits them, with the size last configured.
    pub fn edit(&self, edits: &[Edit]) {
        let mut bytes = Vec::new();
        for edit in edits {
            edit.write(&mut bytes);
        }
        for chunk in bytes.chunks(CHUNK) {
            self.canvas.edit(chunk.to_vec());
        }
        if let Some(serial) = self.told().configure.take() {
            self.layer.ack_configure(serial);
        }
        self.surface.commit();
        self.display.flush();
    }
}

impl Drop for LayerSurface {
    fn drop(&mut self) {
        self.canvas.destroy();
        self.layer.destroy();
        self.surface.destroy();
        self.display.flush();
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

impl Dispatch<MeridianCanvasV1, Shared> for Heard {
    fn event(
        heard: &mut Self,
        _: &MeridianCanvasV1,
        event: meridian_canvas_v1::Event,
        told: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let meridian_canvas_v1::Event::Settled { cookie } = event {
            told.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .settled
                .push(cookie);
            heard.changed = true;
        }
    }
}

impl Dispatch<WlSurface, Shared> for Heard {
    fn event(
        _: &mut Self,
        _: &WlSurface,
        _: wayland_client::protocol::wl_surface::Event,
        _: &Shared,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
