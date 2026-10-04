//! The desktop as one picture, put together from its outputs on the GPU.

use gtk::{gdk, graphene, gsk, prelude::*};
use wayland_client::protocol::wl_output::Transform;

use meridian_capture::Picture;

use crate::wayland::Area;

/// A picture of an output, and where the output sits in the layout.
pub struct Piece {
    pub picture: Picture,
    pub area: Area,
}

pub struct Composer {
    renderer: gsk::Renderer,
}

impl Composer {
    /// A renderer of its own, on the GPU unless there is none to be had.
    pub fn new(display: &gdk::Display) -> Self {
        let gpu = gsk::GLRenderer::new();
        let renderer: gsk::Renderer = if gpu.realize_for_display(display).is_ok() {
            gpu.upcast()
        } else {
            let cairo = gsk::CairoRenderer::new();
            let _ = cairo.realize_for_display(display);
            cairo.upcast()
        };
        Self { renderer }
    }

    /// The pieces laid out as the outputs are, at the finest scale any of
    /// them was copied at so nothing is thrown away.
    pub fn compose(&self, pieces: &[Piece]) -> Option<gdk::Texture> {
        if let [piece] = pieces
            && piece.picture.transform == Transform::Normal
        {
            return Some(piece.picture.texture.clone());
        }
        let left = pieces.iter().map(|piece| piece.area.x).min()?;
        let top = pieces.iter().map(|piece| piece.area.y).min()?;
        let right = pieces
            .iter()
            .map(|piece| piece.area.x + piece.area.width)
            .max()?;
        let bottom = pieces
            .iter()
            .map(|piece| piece.area.y + piece.area.height)
            .max()?;
        let scale = pieces
            .iter()
            .filter(|piece| piece.area.width > 0)
            .map(|piece| piece.picture.upright_size().0 / piece.area.width as f32)
            .fold(1.0, f32::max);

        let snapshot = gtk::Snapshot::new();
        let bounds = graphene::Rect::new(
            0.0,
            0.0,
            ((right - left) as f32 * scale).round(),
            ((bottom - top) as f32 * scale).round(),
        );
        snapshot.append_color(&gdk::RGBA::BLACK, &bounds);
        for piece in pieces {
            let (width, height) = piece.picture.upright_size();
            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                (piece.area.x - left) as f32 * scale,
                (piece.area.y - top) as f32 * scale,
            ));
            snapshot.scale(
                piece.area.width as f32 * scale / width,
                piece.area.height as f32 * scale / height,
            );
            piece.picture.draw_upright(&snapshot);
            snapshot.restore();
        }
        let node = snapshot.to_node()?;
        Some(self.renderer.render_texture(&node, Some(&bounds)))
    }
}

impl Drop for Composer {
    fn drop(&mut self) {
        self.renderer.unrealize();
    }
}
