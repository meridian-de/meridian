//! The wallpaper's picture, decoded off the compositor's thread, since
//! large ones take a while.

use std::{
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use anyhow::Context as _;
use gdk_pixbuf::{Pixbuf, prelude::*};
use smithay::reexports::calloop::channel::Sender;
use tracing::warn;

use crate::{animation::ease_out, settings::Animations};

const FADE: Duration = Duration::from_millis(400);

/// A decoded picture, straight RGBA, row after row: what the GPU takes.
#[derive(Debug)]
pub struct Picture {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) pixels: Vec<u8>,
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
        Self::from_pixbuf(&pixbuf)
    }

    fn from_pixbuf(pixbuf: &Pixbuf) -> anyhow::Result<Self> {
        let pixbuf = if pixbuf.has_alpha() {
            pixbuf.clone()
        } else {
            pixbuf
                .add_alpha(false, 0, 0, 0)
                .context("giving it an alpha channel")?
        };
        let (width, height) = (pixbuf.width(), pixbuf.height());
        let rowstride = usize::try_from(pixbuf.rowstride()).unwrap_or(0);
        let row_length = usize::try_from(width).unwrap_or(0) * 4;
        let bytes = pixbuf.read_pixel_bytes();
        let pixels = if rowstride == row_length {
            bytes.to_vec()
        } else {
            // The last row can stop short of the stride.
            bytes
                .chunks(rowstride.max(1))
                .flat_map(|row| &row[..row_length.min(row.len())])
                .copied()
                .collect()
        };
        Ok(Self {
            width,
            height,
            pixels,
        })
    }
}

/// The wallpaper as it was, fading away over the one replacing it.
#[derive(Debug, Clone, Copy)]
pub struct Fade {
    started: Instant,
    length: Duration,
}

impl Fade {
    /// A fade starting at `now`; none when animations are off.
    pub fn new(now: Instant, animations: Animations) -> Option<Self> {
        animations.enabled.then(|| Self {
            started: now,
            length: FADE.div_f64(animations.speed.max(0.01)),
        })
    }

    /// How much of the wallpaper as it was shows at `now`; none once it is
    /// gone.
    pub fn alpha(&self, now: Instant) -> Option<f32> {
        let along = now.saturating_duration_since(self.started).as_secs_f64()
            / self.length.as_secs_f64().max(f64::EPSILON);
        (along < 1.0).then(|| (1.0 - ease_out(along)) as f32)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_stay_straight_and_opaque_ones_gain_alpha() {
        let pixbuf = Pixbuf::from_mut_slice(
            vec![0xFF, 0x00, 0x80, 0x80],
            gdk_pixbuf::Colorspace::Rgb,
            true,
            8,
            1,
            1,
            4,
        );
        assert_eq!(
            Picture::from_pixbuf(&pixbuf).unwrap().pixels,
            [0xFF, 0x00, 0x80, 0x80]
        );
        let pixbuf = Pixbuf::from_mut_slice(
            vec![0x10, 0x20, 0x30, 0],
            gdk_pixbuf::Colorspace::Rgb,
            false,
            8,
            1,
            1,
            4,
        );
        assert_eq!(
            Picture::from_pixbuf(&pixbuf).unwrap().pixels,
            [0x10, 0x20, 0x30, 0xFF]
        );
    }

    #[test]
    fn rows_are_read_past_their_padding() {
        // Three pixels a row, each three bytes, padded to twelve.
        let mut bytes = vec![0; 24];
        bytes[12..15].copy_from_slice(&[0x10, 0x20, 0x30]);
        let pixbuf = Pixbuf::from_mut_slice(bytes, gdk_pixbuf::Colorspace::Rgb, false, 8, 3, 2, 12);
        let picture = Picture::from_pixbuf(&pixbuf).unwrap();
        assert_eq!(picture.pixels.len(), 3 * 2 * 4);
        assert_eq!(picture.pixels[12..16], [0x10, 0x20, 0x30, 0xFF]);
    }
}
