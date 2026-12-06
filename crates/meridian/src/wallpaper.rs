//! The wallpaper's picture, decoded off the compositor's thread, since
//! large ones take a while, and kept scaled to the displays to show at
//! once the next time.

mod copy;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    thread,
    time::Instant,
};

use anyhow::Context as _;
use calloop::channel::Sender;
use meridian_kms::drm::buffer::DrmFourcc;
use meridian_vulkan::{Region, Staged, Stager};
use tracing::warn;

use crate::{
    animation::{Animated, Spring},
    geometry::{Logical, Physical, Rectangle, Size},
    settings::{Animations, Placement, Wallpaper},
};

/// A decoded picture, RGBA premultiplied as the GPU draws pictures, row
/// after row.
#[derive(Debug)]
pub struct Picture {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) pixels: Vec<u8>,
    staged: Mutex<Option<Staged>>,
}

impl Picture {
    pub(crate) fn new(width: i32, height: i32, pixels: Vec<u8>) -> Self {
        Self {
            width,
            height,
            pixels,
            staged: Mutex::new(None),
        }
    }

    pub(crate) fn size(&self) -> (u32, u32) {
        (
            self.width.max(0).cast_unsigned(),
            self.height.max(0).cast_unsigned(),
        )
    }

    pub(crate) fn staged(&self) -> Option<Staged> {
        self.staged
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn stage(&mut self, reads: &Stager) {
        let (width, height) = self.size();
        let whole = Region {
            x: 0,
            y: 0,
            width,
            height,
        };
        let staged = reads.stage(
            &mut self.pixels.as_slice(),
            DrmFourcc::Abgr8888 as u32,
            (width, height),
            width as usize * 4,
            &[whole],
        );
        match staged {
            Ok(read) => {
                *self
                    .staged
                    .get_mut()
                    .unwrap_or_else(PoisonError::into_inner) = Some(read);
            }
            Err(error) => warn!("the wallpaper is not staged: {error}"),
        }
    }

    fn load(copies: Option<&Path>, uri: &str, cover: Option<(u32, u32)>) -> anyhow::Result<Self> {
        let path = meridian_desktop::exec::path_of_uri(uri).context("not a file")?;
        let Some(copies) = copies else {
            return Self::decoded(&path, cover);
        };
        // Taken before it is decoded: a file changed meanwhile leaves a copy
        // that names the file as it was, and is made anew.
        let source = copy::Source::of(&path)?;
        if let Some(picture) = copy::read(copies, &source, cover) {
            return Ok(picture);
        }
        let _making = copy::Making::start(&source);
        if let Some(picture) = copy::read(copies, &source, cover) {
            return Ok(picture);
        }
        let picture = Self::decoded(&path, cover)?;
        if let Err(error) = copy::write(copies, &source, cover, &picture) {
            warn!("the wallpaper {uri} is not kept scaled: {error}");
        }
        Ok(picture)
    }

    fn make_ready(copies: &Path, uri: &str, cover: Option<(u32, u32)>) -> anyhow::Result<()> {
        let path = meridian_desktop::exec::path_of_uri(uri).context("not a file")?;
        let source = copy::Source::of(&path)?;
        if copy::kept(copies, &source, cover) {
            return Ok(());
        }
        let _making = copy::Making::start(&source);
        if copy::kept(copies, &source, cover) {
            return Ok(());
        }
        let picture = Self::decoded(&path, cover)?;
        copy::write(copies, &source, cover, &picture)?;
        Ok(())
    }

    fn decoded(path: &Path, cover: Option<(u32, u32)>) -> anyhow::Result<Self> {
        let mut picture = match cover {
            Some(cover) => async_io::block_on(meridian_picture::load_covering(path, cover)),
            None => async_io::block_on(meridian_picture::load(path, None)),
        }?;
        picture.premultiply();
        Ok(Self::new(
            i32::try_from(picture.width)?,
            i32::try_from(picture.height)?,
            picture.pixels,
        ))
    }
}

/// What the wallpaper's pictures are read for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Asked {
    /// The URI of the picture to show, handed back decoded.
    pub shown: Option<String>,
    /// The other style's, made ready to show next.
    pub ready: Option<String>,
    /// What a picture is scaled down to cover, keeping its shape; none to
    /// keep it whole.
    pub cover: Option<(u32, u32)>,
}

/// A display's size in pixels, and the area of the layout it shows.
pub type Display = (Size<i32, Physical>, Rectangle<i32, Logical>);

/// The size a wallpaper's picture laid as `placement` is scaled down to
/// cover, for every display, each `size` large showing `area` of a layout
/// spanning `bounds`, to show as sharp as it can; none for one shown at its
/// own size.
pub fn cover(
    placement: Placement,
    displays: &[Display],
    bounds: Rectangle<i32, Logical>,
) -> Option<(u32, u32)> {
    let side = |length: f64| u32::try_from(length.ceil() as i64).unwrap_or(0);
    let mut covered = (0, 0);
    for &(size, area) in displays {
        let (width, height) = if placement == Placement::Spanned {
            let scale = (
                f64::from(size.w) / f64::from(area.size.w.max(1)),
                f64::from(size.h) / f64::from(area.size.h.max(1)),
            );
            (
                side(f64::from(bounds.size.w) * scale.0),
                side(f64::from(bounds.size.h) * scale.1),
            )
        } else {
            (side(f64::from(size.w)), side(f64::from(size.h)))
        };
        covered = (covered.0.max(width), covered.1.max(height));
    }
    let scaled = matches!(
        placement,
        Placement::Zoomed | Placement::Scaled | Placement::Stretched | Placement::Spanned
    );
    (scaled && covered.0 > 0 && covered.1 > 0).then_some(covered)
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

/// Decodes the picture `asked` shows on a thread of its own and hands it
/// back with its URI, none when it cannot be shown; then makes the other
/// ready, and deletes the copies of pictures neither is.
pub fn load(
    asked: Asked,
    copies: Option<PathBuf>,
    reads: Stager,
    loaded: Sender<(String, Option<Arc<Picture>>)>,
) {
    let spawned = thread::Builder::new()
        .name("wallpaper".to_owned())
        .spawn(move || {
            if let Err(error) = rustix::process::setpriority_process(None, 10) {
                warn!("the wallpaper thread keeps its priority: {error}");
            }
            let Asked {
                shown,
                ready,
                cover,
            } = asked;
            let kept: Vec<PathBuf> = [&shown, &ready]
                .into_iter()
                .flatten()
                .filter_map(|uri| meridian_desktop::exec::path_of_uri(uri))
                .collect();
            if let Some(uri) = shown {
                let picture = Picture::load(copies.as_deref(), &uri, cover)
                    .inspect_err(|error| warn!("cannot show the wallpaper {uri}: {error:#}"))
                    .ok()
                    .map(|mut picture| {
                        picture.stage(&reads);
                        Arc::new(picture)
                    });
                let _ = loaded.send((uri, picture));
            }
            let Some(copies) = copies else {
                return;
            };
            if let Some(uri) = ready
                && let Err(error) = Picture::make_ready(&copies, &uri, cover)
            {
                warn!("cannot make the wallpaper {uri} ready: {error:#}");
            }
            copy::prune(&copies, &kept);
        });
    if let Err(error) = spawned {
        warn!("cannot load the wallpaper: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_decoded_upright_and_premultiplied() {
        // A PNG of two pixels across, red then half-covered blue, turned a
        // quarter by its EXIF orientation: upright, it is one across and
        // two down.
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("turned.png");
        write_turned_png(&path);
        let uri = meridian_desktop::exec::uri_of_path(&path);
        let picture = Picture::load(None, &uri, None).expect("decoded");
        assert_eq!((picture.width, picture.height), (1, 2));
        assert_eq!(picture.pixels.len(), 8);
        // Turned clockwise, what was on the left is on top.
        assert_eq!(picture.pixels[..4], [0xFF, 0, 0, 0xFF]);
        assert_eq!(picture.pixels[4..], [0, 0, 0x80, 0x80]);
    }

    #[test]
    fn a_picture_is_kept_scaled_to_cover_and_read_from_its_copy() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("wide.png");
        let file = std::fs::File::create(&path).expect("the file");
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), 40, 10);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(&[0, 128, 255, 255].repeat(400)))
            .expect("the picture written");
        let uri = meridian_desktop::exec::uri_of_path(&path);
        let copies = directory.path().join("copies");
        let picture = Picture::load(Some(&copies), &uri, Some((8, 4))).expect("decoded");
        assert_eq!((picture.width, picture.height), (16, 4));
        let source = copy::Source::of(&path).expect("the file");
        assert!(copy::kept(&copies, &source, Some((8, 4))));
        let read = Picture::load(Some(&copies), &uri, Some((8, 4))).expect("read");
        assert_eq!((read.width, read.height), (16, 4));
        assert_eq!(read.pixels[..4], [0, 128, 255, 255]);
        Picture::make_ready(&copies, &uri, None).expect("made whole");
        assert!(
            copy::kept(&copies, &source, None),
            "made for being kept whole"
        );
    }

    #[test]
    fn a_picture_covers_the_largest_of_the_displays_on_each_side() {
        let display = |width, height, x| -> Display {
            (
                Size::from((width, height)),
                Rectangle::new((x, 0).into(), (width / 2, height / 2).into()),
            )
        };
        let displays = [display(2880, 1800, 0), display(1080, 1920, 1440)];
        let bounds = Rectangle::from_size((1980, 960).into());
        assert_eq!(
            cover(Placement::Zoomed, &displays, bounds),
            Some((2880, 1920))
        );
        assert_eq!(
            cover(Placement::Spanned, &displays, bounds),
            Some((3960, 1920)),
            "the whole layout at its sharpest"
        );
        assert_eq!(cover(Placement::Centered, &displays, bounds), None);
        assert_eq!(cover(Placement::Tiled, &displays, bounds), None);
        assert_eq!(cover(Placement::Zoomed, &[], bounds), None);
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
