//! Covers of what plays, read from where a player says off the main loop,
//! the last few kept for every place that shows them; and the color a
//! cover has most of, found on the GPU.

use std::{cell::RefCell, collections::VecDeque};

use gtk::{gdk, graphene, gsk, prelude::*};

/// What shows where there is no cover.
pub const NO_COVER: &str = "audio-x-generic-symbolic";
const KEPT: usize = 8;
const SAMPLED: u32 = 6;

thread_local! {
    static COVERS: RefCell<VecDeque<(String, gdk::Texture)>> = RefCell::default();
}

/// The cover at `url`, a URI; none when it cannot be read.
pub async fn read(url: &str) -> Option<gdk::Texture> {
    if url.is_empty() {
        return None;
    }
    if let Some(texture) = kept(url) {
        return Some(texture);
    }
    let (bytes, _) = gio::File::for_uri(url).load_bytes_future().await.ok()?;
    let texture = gio::spawn_blocking(move || gdk::Texture::from_bytes(&bytes).ok())
        .await
        .ok()
        .flatten()?;
    COVERS.with_borrow_mut(|covers| {
        covers.retain(|(kept, _)| kept != url);
        if covers.len() == KEPT {
            covers.pop_front();
        }
        covers.push_back((url.to_owned(), texture.clone()));
    });
    Some(texture)
}

/// The cover at `url`, when it was read already.
pub fn kept(url: &str) -> Option<gdk::Texture> {
    COVERS.with_borrow(|covers| {
        covers
            .iter()
            .find(|(kept, _)| kept == url)
            .map(|(_, texture)| texture.clone())
    })
}

/// Shows `texture` in `image`, `size` pixels across, or the icon for no
/// cover, `blank` pixels across.
pub fn show(image: &gtk::Image, texture: Option<&gdk::Texture>, size: i32, blank: i32) {
    if let Some(texture) = texture {
        image.set_paintable(Some(texture));
        image.set_pixel_size(size);
    } else {
        image.set_icon_name(Some(NO_COVER));
        image.set_pixel_size(blank);
    }
}

/// The color `texture` has most of, its brightest and most colored
/// pixels counting most, drawn small by the renderer of `widget`.
pub fn color(texture: &gdk::Texture, widget: &impl IsA<gtk::Widget>) -> Option<gdk::RGBA> {
    let renderer = widget.native()?.renderer()?;
    let size = SAMPLED as f32;
    let node = gsk::TextureScaleNode::new(
        texture,
        &graphene::Rect::new(0.0, 0.0, size, size),
        gsk::ScalingFilter::Trilinear,
    );
    let small = renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, size, size)));
    let mut downloader = gdk::TextureDownloader::new(&small);
    downloader.set_format(gdk::MemoryFormat::R8g8b8a8);
    let (bytes, stride) = downloader.download_bytes();
    let (mut sum, mut weights) = ([0.0_f32; 3], 0.0_f32);
    for row in bytes.chunks(stride).take(SAMPLED as usize) {
        for pixel in row.chunks_exact(4).take(SAMPLED as usize) {
            let [red, green, blue] =
                [pixel[0], pixel[1], pixel[2]].map(|channel| f32::from(channel) / 255.0);
            let (high, low) = (red.max(green).max(blue), red.min(green).min(blue));
            // Colourful pixels count most, gray ones a little.
            let weight = 0.1 + (high - low) * high;
            sum = [
                sum[0] + red * weight,
                sum[1] + green * weight,
                sum[2] + blue * weight,
            ];
            weights += weight;
        }
    }
    (weights > 0.0)
        .then(|| gdk::RGBA::new(sum[0] / weights, sum[1] / weights, sum[2] / weights, 1.0))
}

/// Whether text reads better on `color` dark than light.
pub fn is_light(color: &gdk::RGBA) -> bool {
    0.2126 * color.red() + 0.7152 * color.green() + 0.0722 * color.blue() > 0.6
}
