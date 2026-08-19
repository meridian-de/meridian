//! The wallpaper: the session's colors, and its picture laid on them.
//! Pictures are decoded off the compositor's thread, since large ones take
//! a while; each output's wallpaper is painted again only when it changes.

use std::{cell::RefCell, sync::Arc, thread};

use anyhow::Context as _;
use gdk_pixbuf::{Pixbuf, prelude::*};
use smithay::{
    backend::{allocator::Fourcc, renderer::element::memory::MemoryRenderBuffer},
    output::Output,
    reexports::calloop::channel::Sender,
    utils::{Logical, Physical, Rectangle, Size, Transform},
};
use tracing::warn;

use crate::settings::{Placement, Shading, Wallpaper};

/// A decoded picture, as cairo's premultiplied native-endian ARGB32.
#[derive(Debug)]
pub struct Picture {
    width: i32,
    height: i32,
    pixels: Vec<u8>,
}

impl Picture {
    fn load(uri: &str) -> anyhow::Result<Self> {
        let stream = gio::File::for_uri(uri)
            .read(gio::Cancellable::NONE)
            .context("reading it")?;
        let pixbuf = Pixbuf::from_stream(&stream, gio::Cancellable::NONE).context("decoding it")?;
        // Photos straight off a camera are often stored sideways, with the
        // rotation in their metadata.
        let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
        Ok(Self::from_pixbuf(&pixbuf))
    }

    fn from_pixbuf(pixbuf: &Pixbuf) -> Self {
        let (width, height) = (pixbuf.width(), pixbuf.height());
        let channels = usize::try_from(pixbuf.n_channels()).unwrap_or(3);
        let rowstride = usize::try_from(pixbuf.rowstride()).unwrap_or(0);
        let alpha = pixbuf.has_alpha();
        let bytes = pixbuf.read_pixel_bytes();
        let row_length = usize::try_from(width).unwrap_or(0) * channels;
        let mut pixels = Vec::with_capacity(bytes.len() / channels * 4);
        for row in bytes.chunks(rowstride.max(1)) {
            // The last row can stop short of the stride.
            for pixel in row[..row_length.min(row.len())].chunks_exact(channels) {
                let a = if alpha { u32::from(pixel[3]) } else { 0xFF };
                let premultiply = |channel: u8| (u32::from(channel) * a + 127) / 255;
                let word = (a << 24)
                    | (premultiply(pixel[0]) << 16)
                    | (premultiply(pixel[1]) << 8)
                    | premultiply(pixel[2]);
                pixels.extend_from_slice(&word.to_ne_bytes());
            }
        }
        Self {
            width,
            height,
            pixels,
        }
    }
}

/// Decodes a picture on a thread of its own, and hands it back with its
/// URI; none when it cannot be shown.
pub fn load(uri: String, loaded: Sender<(String, Option<Arc<Picture>>)>) {
    let spawned = thread::Builder::new()
        .name("wallpaper".to_owned())
        .spawn(move || {
            let picture = Picture::load(&uri)
                .inspect_err(|error| warn!("cannot show the wallpaper {uri}: {error:#}"))
                .ok()
                .map(Arc::new);
            let _ = loaded.send((uri, picture));
        });
    if let Err(error) = spawned {
        warn!("cannot load the wallpaper: {error}");
    }
}

#[derive(Debug)]
struct Painted {
    wallpaper: Wallpaper,
    picture: Option<Arc<Picture>>,
    area: Rectangle<i32, Logical>,
    bounds: Rectangle<i32, Logical>,
    size: Size<i32, Physical>,
}

impl PartialEq for Painted {
    fn eq(&self, other: &Self) -> bool {
        let same_picture = match (&self.picture, &other.picture) {
            (Some(one), Some(other)) => Arc::ptr_eq(one, other),
            (one, other) => one.is_none() && other.is_none(),
        };
        same_picture
            && self.wallpaper == other.wallpaper
            && self.area == other.area
            && self.bounds == other.bounds
            && self.size == other.size
    }
}

/// The wallpaper of an output, painted for its size and place in a layout
/// spanning `bounds`.
pub fn buffer(
    output: &Output,
    wallpaper: &Wallpaper,
    picture: Option<&Arc<Picture>>,
    area: Rectangle<i32, Logical>,
    bounds: Rectangle<i32, Logical>,
    size: Size<i32, Physical>,
) -> MemoryRenderBuffer {
    type Cache = RefCell<Option<(Painted, MemoryRenderBuffer)>>;
    let painted = Painted {
        wallpaper: wallpaper.clone(),
        picture: picture.cloned(),
        area,
        bounds,
        size,
    };
    output.user_data().insert_if_missing(Cache::default);
    let cache = output.user_data().get::<Cache>().expect("inserted above");
    let mut cache = cache.borrow_mut();
    if let Some((_, buffer)) = cache.as_ref().filter(|(drawn, _)| *drawn == painted) {
        return buffer.clone();
    }
    let buffer = paint(wallpaper, picture.map(Arc::as_ref), area, bounds, size);
    *cache = Some((painted, buffer.clone()));
    buffer
}

fn paint(
    wallpaper: &Wallpaper,
    picture: Option<&Picture>,
    area: Rectangle<i32, Logical>,
    bounds: Rectangle<i32, Logical>,
    size: Size<i32, Physical>,
) -> MemoryRenderBuffer {
    let (width, height) = (size.w.max(1), size.h.max(1));
    let mut surface = cairo::ImageSurface::create(cairo::Format::Rgb24, width, height)
        .expect("an output-sized image");
    {
        let cr = cairo::Context::new(&surface).expect("a context on an image");
        paint_colors(&cr, wallpaper, width, height);
        if let Some(picture) = picture {
            let scale = (
                f64::from(width) / f64::from(area.size.w.max(1)),
                f64::from(height) / f64::from(area.size.h.max(1)),
            );
            // For a spanned picture, the whole layout as this output sees it.
            let target = if wallpaper.placement == Placement::Spanned {
                Target {
                    x: f64::from(bounds.loc.x - area.loc.x) * scale.0,
                    y: f64::from(bounds.loc.y - area.loc.y) * scale.1,
                    width: f64::from(bounds.size.w) * scale.0,
                    height: f64::from(bounds.size.h) * scale.1,
                }
            } else {
                Target {
                    x: 0.0,
                    y: 0.0,
                    width: f64::from(width),
                    height: f64::from(height),
                }
            };
            if let Err(error) = paint_picture(&cr, wallpaper.placement, picture, &target) {
                warn!("cannot paint the wallpaper: {error}");
            }
        }
    }
    surface.flush();
    let stride = surface.stride();
    let data = surface.data().expect("the only reference to the image");
    debug_assert_eq!(stride, width * 4);
    // Cairo's RGB24 is native-endian, DRM's XRGB8888 on little-endian
    // machines.
    MemoryRenderBuffer::from_slice(
        &data,
        Fourcc::Xrgb8888,
        (width, height),
        1,
        Transform::Normal,
        None,
    )
}

fn paint_colors(cr: &cairo::Context, wallpaper: &Wallpaper, width: i32, height: i32) {
    let rgb = |[r, g, b, _]: [f32; 4]| (f64::from(r), f64::from(g), f64::from(b));
    let (r, g, b) = rgb(wallpaper.primary);
    let end = match wallpaper.shading {
        Shading::Solid => {
            cr.set_source_rgb(r, g, b);
            cr.paint().ok();
            return;
        }
        Shading::Horizontal => (f64::from(width), 0.0),
        Shading::Vertical => (0.0, f64::from(height)),
    };
    let gradient = cairo::LinearGradient::new(0.0, 0.0, end.0, end.1);
    gradient.add_color_stop_rgb(0.0, r, g, b);
    let (r, g, b) = rgb(wallpaper.secondary);
    gradient.add_color_stop_rgb(1.0, r, g, b);
    cr.set_source(&gradient).ok();
    cr.paint().ok();
}

struct Target {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

fn paint_picture(
    cr: &cairo::Context,
    placement: Placement,
    picture: &Picture,
    target: &Target,
) -> Result<(), cairo::Error> {
    let image = cairo::ImageSurface::create_for_data(
        picture.pixels.clone(),
        cairo::Format::ARgb32,
        picture.width,
        picture.height,
        picture.width * 4,
    )?;
    let (width, height) = (f64::from(picture.width), f64::from(picture.height));
    let fit = (target.width / width, target.height / height);
    let (scale_x, scale_y) = match placement {
        Placement::Scaled => (fit.0.min(fit.1), fit.0.min(fit.1)),
        Placement::Zoomed | Placement::Spanned => (fit.0.max(fit.1), fit.0.max(fit.1)),
        Placement::Stretched => fit,
        Placement::None | Placement::Tiled | Placement::Centered => (1.0, 1.0),
    };
    let pattern = cairo::SurfacePattern::create(&image);
    pattern.set_filter(cairo::Filter::Good);
    let mut matrix = cairo::Matrix::identity();
    matrix.scale(1.0 / scale_x, 1.0 / scale_y);
    if placement == Placement::Tiled {
        pattern.set_extend(cairo::Extend::Repeat);
        cr.rectangle(target.x, target.y, target.width, target.height);
    } else {
        let x = target.x + (target.width - width * scale_x) / 2.0;
        let y = target.y + (target.height - height * scale_y) / 2.0;
        matrix.translate(-x, -y);
        // Filtering reaches past the picture's edges, where padding repeats
        // the edge rather than fading it into the colors around it.
        pattern.set_extend(cairo::Extend::Pad);
        cr.rectangle(x, y, width * scale_x, height * scale_y);
    }
    pattern.set_matrix(matrix);
    cr.set_source(&pattern)?;
    cr.fill()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_premultiplied() {
        let pixbuf = Pixbuf::from_mut_slice(
            vec![0xFF, 0x00, 0x80, 0x80],
            gdk_pixbuf::Colorspace::Rgb,
            true,
            8,
            1,
            1,
            4,
        );
        let picture = Picture::from_pixbuf(&pixbuf);
        let word = u32::from_ne_bytes(picture.pixels[..4].try_into().unwrap());
        assert_eq!(word, 0x8080_0040);
    }

    #[test]
    fn rows_are_read_past_their_padding() {
        // Three pixels a row, each three bytes, padded to twelve.
        let mut bytes = vec![0; 24];
        bytes[12..15].copy_from_slice(&[0x10, 0x20, 0x30]);
        let pixbuf = Pixbuf::from_mut_slice(bytes, gdk_pixbuf::Colorspace::Rgb, false, 8, 3, 2, 12);
        let picture = Picture::from_pixbuf(&pixbuf);
        assert_eq!(picture.pixels.len(), 3 * 2 * 4);
        let word = u32::from_ne_bytes(picture.pixels[12..16].try_into().unwrap());
        assert_eq!(word, 0xFF10_2030);
    }
}
