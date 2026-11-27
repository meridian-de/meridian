//! A surface's canvas and the buffers it is painted into.

use std::{
    sync::{Arc, PoisonError},
    time::Instant,
};

use meridian_canvas::Edit;
use wayland_client::{
    Proxy,
    protocol::{wl_output::WlOutput, wl_seat::WlSeat},
};

use super::{CHUNK, Canvas, Painted, Seen, Shared, Told};
use crate::{
    display::{Canvases, Display},
    protocol::{meridian_canvas_v1, meridian_canvas_v1::MeridianCanvasV1},
    view::Pulled,
};

impl Painted {
    pub(super) fn output(&self) -> Option<WlOutput> {
        self.told().entered.first().cloned()
    }

    pub(super) fn new(display: &Display) -> Self {
        let shared = display.shared();
        let told = Shared::default();
        let surface = shared
            .globals
            .compositor
            .create_surface(&shared.handle, Arc::clone(&told));
        Self {
            display: display.clone(),
            surface,
            canvas: None,
            told,
            seen: Seen::new(),
            shown: true,
        }
    }

    /// Whether the compositor showed what it last committed, so that what
    /// is drawn now is not held behind that: the frame then taken for the
    /// component to draw.
    pub(super) fn take_frame(&self) -> bool {
        match &self.canvas {
            Some(Canvas::Own(canvas)) => canvas.take_frame(),
            _ => self.seen.take_shown(),
        }
    }

    pub(super) fn await_frame(&self) {
        match &self.canvas {
            Some(Canvas::Own(canvas)) => canvas.await_frame(),
            _ => self.seen.await_shown(),
        }
    }

    pub(super) fn show(&mut self) {
        self.paint();
        self.surface.commit();
        self.display.flush();
    }

    pub(super) fn paint(&mut self) {
        self.paint_shown(true);
    }

    pub(super) fn paint_shown(&mut self, shown: bool) {
        self.shown = shown;
        let shared = self.display.shared();
        self.canvas = Some(match &shared.globals.canvases {
            Canvases::Compositor(manager) => {
                let canvas =
                    manager.get_canvas(&self.surface, &shared.handle, Arc::clone(&self.told));
                self.display.register_canvas(&self.surface, &canvas);
                Canvas::Compositor(canvas)
            }
            Canvases::Own(drawing) => {
                Canvas::Own(drawing.canvas(&self.surface, Arc::clone(&self.told), shown))
            }
        });
    }

    pub(super) fn compositor(&self, version: u32) -> Option<&MeridianCanvasV1> {
        match &self.canvas {
            Some(Canvas::Compositor(canvas)) if canvas.version() >= version => Some(canvas),
            _ => None,
        }
    }

    pub(super) fn round(&self, radius: u32) {
        if let Some(canvas) = self.compositor(3) {
            canvas.round(radius);
        }
    }

    pub(super) fn pull_shut(&self, seat: &WlSeat, serial: u32) {
        if let Some(canvas) = self.compositor(5) {
            canvas.pull_shut(seat, serial);
        }
    }

    pub(super) fn pull_open(&self, seat: &WlSeat, serial: u32, pulled: Pulled) {
        if let Some(canvas) = self.compositor(7) {
            let pulled = match pulled {
                Pulled::Search => meridian_canvas_v1::Pulled::Search,
                Pulled::ControlCenter => meridian_canvas_v1::Pulled::ControlCenter,
            };
            canvas.pull_open(seat, serial, pulled);
        }
    }

    pub(super) fn pull_extent(&self, extent: u32) {
        if let Some(canvas) = self.compositor(8) {
            canvas.pull_extent(extent);
        }
    }

    pub(super) fn launch_from(&self, serial: u32, [x, y, width, height]: [f32; 4]) {
        if let Some(canvas) = self.compositor(6) {
            canvas.launch_from(
                serial,
                f64::from(x),
                f64::from(y),
                f64::from(width),
                f64::from(height),
            );
        }
    }

    /// Has what is behind all of it, `size` large, measured from now on,
    /// or no longer with none; committed at once, there being nothing else
    /// to commit with it.
    pub(super) fn gauge(&self, size: Option<(u32, u32)>) {
        let Some(canvas) = self.compositor(6) else {
            return;
        };
        let (width, height) = size.unwrap_or_default();
        canvas.gauge(0.0, 0.0, f64::from(width), f64::from(height));
        self.surface.commit();
        self.display.flush();
    }

    pub(super) fn tint(&self, asked: Option<(u32, u32, u32)>) {
        let Some(canvas) = self.compositor(6) else {
            return;
        };
        let (width, height, below) = asked.unwrap_or_default();
        canvas.tint(0.0, f64::from(height), f64::from(width), f64::from(below));
        self.surface.commit();
        self.display.flush();
    }

    pub(super) fn told(&self) -> std::sync::MutexGuard<'_, Told> {
        self.told.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn edit(&self, edits: &[Edit], ack: impl FnOnce(u32)) {
        let mut bytes = Vec::new();
        for edit in edits {
            edit.write_within_limits(&mut bytes);
        }
        match &self.canvas {
            Some(Canvas::Compositor(canvas)) => {
                for chunk in bytes.chunks(CHUNK) {
                    canvas.edit(chunk.to_vec());
                }
                // One never shown never hears of a frame.
                if self.shown {
                    self.seen.ask(&self.surface, &self.display.shared().handle);
                }
            }
            Some(Canvas::Own(canvas)) => {
                let now = Instant::now();
                canvas.apply(&bytes, now);
                if !canvas.framed() && !self.told().awaits_commit() {
                    return;
                }
                canvas.draw(now);
            }
            None => {}
        }
        let configure = {
            let mut told = self.told();
            told.uncommitted = false;
            told.configure.take()
        };
        if let Some(serial) = configure {
            ack(serial);
        }
        self.surface.commit();
        self.display.flush();
    }
}

impl Drop for Painted {
    fn drop(&mut self) {
        if let Some(Canvas::Compositor(canvas)) = &self.canvas {
            self.display.unregister_canvas(&self.surface);
            canvas.destroy();
        }
        self.canvas = None;
        self.surface.destroy();
        self.display.flush();
    }
}
