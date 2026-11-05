//! The wallpaper's picture, decoded off the compositor's thread, since
//! large ones take a while.

use std::{sync::Arc, thread, time::Instant};

use anyhow::Context as _;
use calloop::channel::Sender;
use tracing::warn;

use crate::{
    animation::{Animated, Spring},
    settings::{Animations, Wallpaper},
};

/// A decoded picture, straight RGBA, row after row: what the GPU takes.
#[derive(Debug)]
pub struct Picture {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) pixels: Vec<u8>,
}

impl Picture {
    fn load(uri: &str) -> anyhow::Result<Self> {
        let mut loader = glycin::Loader::new(gio::File::for_uri(uri));
        loader.accepted_memory_formats(glycin::MemoryFormatSelection::R8g8b8a8);
        let frame = glib::MainContext::new().block_on(async move {
            let image = loader.load().await.context("reading it")?;
            image.next_frame().await.context("decoding it")
        })?;
        anyhow::ensure!(
            frame.memory_format() == glycin::MemoryFormat::R8g8b8a8,
            "decoded as {:?}",
            frame.memory_format()
        );
        let (width, height) = (frame.width(), frame.height());
        Ok(Self {
            width: i32::try_from(width)?,
            height: i32::try_from(height)?,
            pixels: rows(frame.buf_slice(), width, height, frame.stride()),
        })
    }
}

fn rows(bytes: &[u8], width: u32, height: u32, stride: u32) -> Vec<u8> {
    let row = width as usize * 4;
    let stride = (stride as usize).max(row);
    if stride == row {
        return bytes[..(row * height as usize).min(bytes.len())].to_vec();
    }
    // The last row can stop short of the stride.
    bytes
        .chunks(stride)
        .take(height as usize)
        .flat_map(|line| &line[..row.min(line.len())])
        .copied()
        .collect()
}

/// The wallpaper as drawn: the settings it is drawn from and the picture
/// they show, which change together once that picture is decoded.
#[derive(Debug, Clone, Default)]
pub struct Shown {
    pub look: Wallpaper,
    /// The URI of the picture, none for no picture.
    pub uri: Option<String>,
    /// None as well when the picture at `uri` cannot be shown.
    pub picture: Option<Arc<Picture>>,
}

impl Shown {
    /// Whether it is drawn as `other` is, whatever pictures the settings
    /// name for the style not in use.
    pub fn draws_as(&self, other: &Self) -> bool {
        let same_picture = match (&self.picture, &other.picture) {
            (Some(one), Some(other)) => Arc::ptr_eq(one, other),
            (one, other) => one.is_none() && other.is_none(),
        };
        same_picture && self.look.draws_as(&other.look)
    }
}

/// The wallpaper as it was, fading away over the one replacing it.
#[derive(Debug, Clone, Copy)]
pub struct Fade {
    left: Animated,
}

impl Fade {
    /// A fade starting at `now`; none when animations are off.
    pub fn new(now: Instant, animations: Animations) -> Option<Self> {
        animations.enabled.then(|| Self {
            left: Animated::at(1.0).toward(0.0, animations.spring(Spring::SLOW), now),
        })
    }

    /// How much of the wallpaper as it was shows at `now`; none once it is
    /// gone.
    pub fn alpha(&self, now: Instant) -> Option<f32> {
        (!self.left.done(now)).then(|| self.left.value(now) as f32)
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
    fn rows_are_read_past_their_padding() {
        // Three pixels a row, padded to sixteen bytes.
        let mut bytes = vec![0; 32];
        bytes[16..20].copy_from_slice(&[0x10, 0x20, 0x30, 0xFF]);
        let pixels = rows(&bytes, 3, 2, 16);
        assert_eq!(pixels.len(), 3 * 2 * 4);
        assert_eq!(pixels[12..16], [0x10, 0x20, 0x30, 0xFF]);
        assert_eq!(rows(&bytes, 4, 2, 16), bytes, "rows with no padding");
    }

    #[test]
    fn a_picture_is_decoded_upright_and_straight() {
        // A PNG of two pixels across, red then half-covered blue, turned a
        // quarter by its EXIF orientation: upright, it is one across and
        // two down.
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("turned.png");
        write_turned_png(&path);
        let uri = gio::prelude::FileExt::uri(&gio::File::for_path(&path));
        let picture = Picture::load(&uri).expect("decoded");
        assert_eq!((picture.width, picture.height), (1, 2));
        assert_eq!(picture.pixels.len(), 8);
        // Turned clockwise, what was on the left is on top.
        assert_eq!(picture.pixels[..4], [0xFF, 0, 0, 0xFF]);
        assert_eq!(picture.pixels[4..], [0, 0, 0xFF, 0x80], "not premultiplied");
    }

    fn write_turned_png(path: &std::path::Path) {
        let file = std::fs::File::create(path).expect("the file");
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), 2, 1);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("the header");
        // Little-endian TIFF with one entry: orientation (0x112) = 6.
        let exif: [u8; 26] = [
            b'I', b'I', 42, 0, 8, 0, 0, 0, 1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0,
            0,
        ];
        writer
            .write_chunk(png::chunk::ChunkType(*b"eXIf"), &exif)
            .expect("the orientation");
        writer
            .write_image_data(&[0xFF, 0, 0, 0xFF, 0, 0, 0xFF, 0x80])
            .expect("the pixels");
    }
}
