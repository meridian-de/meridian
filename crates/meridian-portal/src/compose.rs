//! The desktop as one picture, put together from its outputs on the GPU.

use gtk::{gdk, graphene, gsk, prelude::*};
use wayland_client::protocol::wl_output::Transform;

use crate::{capture::Picture, wayland::Area};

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
            .map(|piece| upright(&piece.picture).0 / piece.area.width as f32)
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
            let (width, height) = upright(&piece.picture);
            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                (piece.area.x - left) as f32 * scale,
                (piece.area.y - top) as f32 * scale,
            ));
            snapshot.scale(
                piece.area.width as f32 * scale / width,
                piece.area.height as f32 * scale / height,
            );
            draw_upright(&snapshot, &piece.picture);
            snapshot.restore();
        }
        let node = snapshot.to_node()?;
        Some(self.renderer.render_texture(&node, Some(&bounds)))
    }

    /// The color at a pixel of `texture`, as fractions of full red, green
    /// and blue. Only that pixel is drawn to be read back.
    pub fn pixel(&self, texture: &gdk::Texture, x: u32, y: u32) -> (f64, f64, f64) {
        let whole = graphene::Rect::new(0.0, 0.0, texture.width() as f32, texture.height() as f32);
        let node = gsk::TextureNode::new(texture, &whole);
        let one = self.renderer.render_texture(
            &node,
            Some(&graphene::Rect::new(x as f32, y as f32, 1.0, 1.0)),
        );
        let mut downloader = gdk::TextureDownloader::new(&one);
        downloader.set_format(gdk::MemoryFormat::R8g8b8a8);
        let (bytes, _) = downloader.download_bytes();
        let channel = |index: usize| f64::from(bytes.get(index).copied().unwrap_or(0)) / 255.0;
        (channel(0), channel(1), channel(2))
    }
}

impl Drop for Composer {
    fn drop(&mut self) {
        self.renderer.unrealize();
    }
}

fn turned(transform: Transform) -> bool {
    matches!(
        transform,
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
    )
}

fn upright(picture: &Picture) -> (f32, f32) {
    let (width, height) = (
        picture.texture.width() as f32,
        picture.texture.height() as f32,
    );
    if turned(picture.transform) {
        (height, width)
    } else {
        (width, height)
    }
}

/// Draws the picture the right way round at the origin: the compositor
/// drew it turned counter-clockwise, and flipped first for the flipped
/// transforms, so it is turned clockwise and flipped back.
fn draw_upright(snapshot: &gtk::Snapshot, picture: &Picture) {
    let (width, height) = (
        picture.texture.width() as f32,
        picture.texture.height() as f32,
    );
    let (upright_width, _) = upright(picture);
    let flipped = matches!(
        picture.transform,
        Transform::Flipped | Transform::Flipped90 | Transform::Flipped180 | Transform::Flipped270
    );
    if flipped {
        snapshot.translate(&graphene::Point::new(upright_width, 0.0));
        snapshot.scale(-1.0, 1.0);
    }
    let (offset, angle) = match picture.transform {
        Transform::_90 | Transform::Flipped90 => ((height, 0.0), 90.0),
        Transform::_180 | Transform::Flipped180 => ((width, height), 180.0),
        Transform::_270 | Transform::Flipped270 => ((0.0, width), 270.0),
        _ => ((0.0, 0.0), 0.0),
    };
    snapshot.translate(&graphene::Point::new(offset.0, offset.1));
    snapshot.rotate(angle);
    snapshot.append_texture(
        &picture.texture,
        &graphene::Rect::new(0.0, 0.0, width, height),
    );
}
