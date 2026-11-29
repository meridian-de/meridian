//! Decodes the picture on its standard input and writes it to its standard
//! output: its width and height and whether it is a drawing (1) or not (0),
//! four bytes each in little-endian order, then its pixels, red, green, blue
//! and alpha, not premultiplied, row after row, turned upright as its
//! metadata says. `--largest N` scales it down to at most N pixels a side.
//! `--drawn N` draws a drawing, which has no pixels of its own, N pixels on
//! its longest side, larger or smaller than the size it gives itself.
//! `--cover WxH` scales it down to the smallest size that still covers W by
//! H pixels, keeping its shape, and draws a drawing at that size.
//! `--frames` writes every frame of a moving picture, each scaled as asked:
//! after the width, height and drawing, the number of frames and the
//! picture's own width and height before it was scaled, then each frame's
//! delay in milliseconds before its pixels; a still picture is one frame
//! with no delay.
//!
//! Before it reads a byte of the picture, the loader takes a limit on its
//! time and memory, and then gives up opening files, connecting anywhere,
//! starting any process (threads of its own it may start) and every system
//! call decoding does not need, so that a picture made to exploit a decoder
//! reaches nothing. What fails is told in one line on its standard error,
//! with status 1.

mod heif;
mod sandbox;
mod shrink;

use std::{
    io::{self, Read, Write},
    process::ExitCode,
    sync::Arc,
};

use resvg::{tiny_skia, usvg};

/// The most of a file read, and of memory a decoder may take.
const MOST_READ: u64 = 512 << 20;
const MOST_DECODED: u64 = 1 << 30;
/// How many pixels a side a picture without a size of its own, a drawing,
/// is drawn at most.
const MOST_DRAWN: u32 = 16_384;
/// The most bytes of frames a moving picture is read to, as scaled: the
/// frames past it are left out.
const MOST_FRAMES: usize = 256 << 20;

/// A picture decoded: straight RGBA, row after row.
pub struct Picture {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Asked {
    largest: Option<u32>,
    drawn: Option<u32>,
    cover: Option<(u32, u32)>,
    frames: bool,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
enum ArgumentError {
    #[error("--cover takes a size like 2880x1800, not {0}")]
    CoverSize(String),
    #[error("unknown argument {0}")]
    Unknown(String),
    #[error("{argument} takes a number of pixels, not {value}")]
    PixelCount { argument: String, value: String },
}

#[derive(Debug, thiserror::Error)]
enum LoaderError {
    #[error(transparent)]
    Argument(#[from] ArgumentError),
    #[error(transparent)]
    Sandbox(#[from] sandbox::SandboxError),
    #[error("the picture was not read: {0}")]
    Input(io::Error),
    #[error("the picture was not handed back: {0}")]
    Output(io::Error),
    #[error("not read: {0}")]
    ReadIo(io::Error),
    #[error("not decoded: {0}")]
    Image(#[from] image::ImageError),
    #[error("not decoded: no frames")]
    NoFrames,
    #[error("not decoded: {0}")]
    JpegXl(String),
    #[error("{width}x{height} pixels")]
    TooManyPixels { width: u32, height: u32 },
    #[error("not decoded: {0} channels")]
    Channels(u32),
    #[error(transparent)]
    Heif(#[from] heif::DecodeError),
    #[error("not read: {0}")]
    Svg(#[from] usvg::Error),
    #[error("no room for {width}x{height} pixels")]
    Pixmap { width: u32, height: u32 },
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), LoaderError> {
    let asked = asked(std::env::args().skip(1))?;
    sandbox::limit()?;
    let mut data = Vec::new();
    io::stdin()
        .lock()
        .take(MOST_READ)
        .read_to_end(&mut data)
        .map_err(LoaderError::Input)?;
    // A drawing's text is set in the system's fonts, found while files can
    // still be opened.
    let drawn = kind(&data) == Kind::Drawing;
    let fonts = drawn.then(system_fonts);
    // As are HEIF's decoders, loaded from the system, and the processors
    // the loader works on, counted from files. A decoder that cannot be
    // loaded says so as a picture needs it.
    if kind(&data) == Kind::Heif {
        let _ = meridian_video::de265::load();
        let _ = meridian_video::dav1d::load();
    }
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    sandbox::enter()?;
    let heif = || heif::decode(&data, threads).map_err(LoaderError::from);
    let mut out = io::stdout().lock();
    let written = if asked.frames {
        let (own, frames) = match kind(&data) {
            Kind::Raster => frames(data, &asked, threads)?,
            Kind::JpegXl => still(jpeg_xl(&data)?, &asked, threads),
            Kind::Heif => still(heif()?, &asked, threads),
            Kind::Drawing => {
                let (picture, own) = drawing(&data, fonts, &asked)?;
                (own, vec![(0, scaled(picture, &asked, threads))])
            }
        };
        let (width, height) = frames
            .first()
            .map_or((0, 0), |(_, picture)| (picture.width, picture.height));
        let count = u32::try_from(frames.len()).unwrap_or(u32::MAX);
        [width, height, u32::from(drawn), count, own.0, own.1]
            .iter()
            .try_for_each(|word| out.write_all(&word.to_le_bytes()))
            .and_then(|()| {
                frames.iter().try_for_each(|(delay, picture)| {
                    out.write_all(&delay.to_le_bytes())?;
                    out.write_all(&picture.pixels)
                })
            })
    } else {
        let picture = match kind(&data) {
            Kind::JpegXl => jpeg_xl(&data)?,
            Kind::Heif => heif()?,
            Kind::Drawing => drawing(&data, fonts, &asked)?.0,
            Kind::Raster => raster(data)?,
        };
        let picture = scaled(picture, &asked, threads);
        out.write_all(&picture.width.to_le_bytes())
            .and_then(|()| out.write_all(&picture.height.to_le_bytes()))
            .and_then(|()| out.write_all(&u32::from(drawn).to_le_bytes()))
            .and_then(|()| out.write_all(&picture.pixels))
    };
    written
        .and_then(|()| out.flush())
        .map_err(LoaderError::Output)
}

fn scaled(mut picture: Picture, asked: &Asked, threads: usize) -> Picture {
    if let Some(size) = asked
        .cover
        .and_then(|cover| covering((picture.width, picture.height), cover))
    {
        picture = shrink::shrunk(&picture, size, threads);
    }
    if let Some(size) = asked
        .largest
        .and_then(|largest| fitted((picture.width, picture.height), largest))
    {
        picture = shrink::shrunk(&picture, size, threads);
    }
    picture
}

fn asked(mut arguments: impl Iterator<Item = String>) -> Result<Asked, ArgumentError> {
    let mut asked = Asked::default();
    while let Some(argument) = arguments.next() {
        if argument == "--frames" {
            asked.frames = true;
            continue;
        }
        if argument == "--cover" {
            let size = arguments.next().unwrap_or_default();
            let sides = size
                .split_once('x')
                .and_then(|(width, height)| width.parse().ok().zip(height.parse().ok()))
                .filter(|&(width, height): &(u32, u32)| width > 0 && height > 0);
            asked.cover = Some(sides.ok_or(ArgumentError::CoverSize(size))?);
            continue;
        }
        let side = match argument.as_str() {
            "--largest" => &mut asked.largest,
            "--drawn" => &mut asked.drawn,
            _ => return Err(ArgumentError::Unknown(argument)),
        };
        let pixels = arguments.next().unwrap_or_default();
        *side = Some(
            pixels
                .parse()
                .ok()
                .filter(|&pixels: &u32| pixels > 0)
                .ok_or(ArgumentError::PixelCount {
                    argument,
                    value: pixels,
                })?,
        );
    }
    Ok(asked)
}

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    JpegXl,
    Heif,
    Drawing,
    Raster,
}

fn kind(data: &[u8]) -> Kind {
    const BOX: &[u8] = b"\0\0\0\x0cJXL \r\n\x87\n";
    if data.starts_with(&[0xFF, 0x0A]) || data.starts_with(BOX) {
        return Kind::JpegXl;
    }
    if heif::is_heif(data) {
        return Kind::Heif;
    }
    if data.starts_with(&[0x1F, 0x8B]) {
        return Kind::Drawing;
    }
    let head = &data[..data.len().min(4096)];
    let text = head.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(head);
    let text = text.trim_ascii_start();
    if text.starts_with(b"<") && head.windows(4).any(|window| window == b"<svg") {
        return Kind::Drawing;
    }
    Kind::Raster
}

fn raster(data: Vec<u8>) -> Result<Picture, LoaderError> {
    use image::ImageDecoder;
    let mut reader = image::ImageReader::new(io::Cursor::new(data))
        .with_guessed_format()
        .map_err(LoaderError::ReadIo)?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MOST_DECODED);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut picture = image::DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    let picture = picture.into_rgba8();
    Ok(Picture {
        width: picture.width(),
        height: picture.height(),
        pixels: picture.into_raw(),
    })
}

type Frames = ((u32, u32), Vec<(u32, Picture)>);

fn still(picture: Picture, asked: &Asked, threads: usize) -> Frames {
    let own = (picture.width, picture.height);
    (own, vec![(0, scaled(picture, asked, threads))])
}

fn frames(data: Vec<u8>, asked: &Asked, threads: usize) -> Result<Frames, LoaderError> {
    if let Some(moving) = moving(&data)? {
        let mut frames = Vec::new();
        let mut own = (0, 0);
        let mut taken = 0;
        for frame in moving {
            let frame = frame?;
            let (numerator, denominator) = frame.delay().numer_denom_ms();
            let delay = numerator / denominator.max(1);
            let buffer = frame.into_buffer();
            own = (buffer.width(), buffer.height());
            let picture = scaled(
                Picture {
                    width: buffer.width(),
                    height: buffer.height(),
                    pixels: buffer.into_raw(),
                },
                asked,
                threads,
            );
            taken += picture.pixels.len();
            if taken > MOST_FRAMES && !frames.is_empty() {
                break;
            }
            frames.push((delay, picture));
        }
        if frames.is_empty() {
            return Err(LoaderError::NoFrames);
        }
        return Ok((own, frames));
    }
    Ok(still(raster(data)?, asked, threads))
}

fn moving(data: &[u8]) -> Result<Option<image::Frames<'_>>, LoaderError> {
    use image::{AnimationDecoder, ImageFormat, codecs};
    let cursor = io::Cursor::new(data);
    Ok(match image::guess_format(data).ok() {
        Some(ImageFormat::Gif) => Some(codecs::gif::GifDecoder::new(cursor)?.into_frames()),
        Some(ImageFormat::WebP) => {
            let decoder = codecs::webp::WebPDecoder::new(cursor)?;
            decoder.has_animation().then(|| decoder.into_frames())
        }
        Some(ImageFormat::Png) => {
            let decoder = codecs::png::PngDecoder::new(cursor)?;
            if decoder.is_apng()? {
                Some(decoder.apng()?.into_frames())
            } else {
                None
            }
        }
        _ => None,
    })
}

fn jpeg_xl(data: &[u8]) -> Result<Picture, LoaderError> {
    use jxl_oxide::{AllocTracker, EnumColourEncoding, JxlImage, JxlThreadPool, RenderingIntent};
    let most = usize::try_from(MOST_DECODED).unwrap_or(usize::MAX);
    let mut image = JxlImage::builder()
        .pool(JxlThreadPool::none())
        .alloc_tracker(AllocTracker::with_limit(most))
        .read(data)
        .map_err(|error| LoaderError::JpegXl(error.to_string()))?;
    image.request_color_encoding(EnumColourEncoding::srgb(RenderingIntent::Relative));
    let render = image
        .render_frame(0)
        .map_err(|error| LoaderError::JpegXl(error.to_string()))?;
    let mut stream = render.stream();
    let (width, height, channels) = (stream.width(), stream.height(), stream.channels());
    let count = usize::try_from(u64::from(width) * u64::from(height))
        .map_err(|_| LoaderError::TooManyPixels { width, height })?;
    let mut samples = vec![0_u8; count * channels as usize];
    stream.write_to_buffer(&mut samples);
    let pixels = match channels {
        1 => samples
            .iter()
            .flat_map(|&grey| [grey, grey, grey, 255])
            .collect(),
        2 => (samples.chunks_exact(2))
            .flat_map(|pixel| [pixel[0], pixel[0], pixel[0], pixel[1]])
            .collect(),
        3 => (samples.chunks_exact(3))
            .flat_map(|pixel| [pixel[0], pixel[1], pixel[2], 255])
            .collect(),
        4 => samples,
        _ => return Err(LoaderError::Channels(channels)),
    };
    Ok(Picture {
        width,
        height,
        pixels,
    })
}

fn system_fonts() -> Arc<usvg::fontdb::Database> {
    let mut fonts = usvg::fontdb::Database::new();
    fonts.load_system_fonts();
    Arc::new(fonts)
}

fn drawing(
    data: &[u8],
    fonts: Option<Arc<usvg::fontdb::Database>>,
    asked: &Asked,
) -> Result<(Picture, (u32, u32)), LoaderError> {
    let mut options = usvg::Options::default();
    if let Some(fonts) = fonts {
        options.fontdb = fonts;
    }
    let tree = usvg::Tree::from_data(data, &options)?;
    let size = tree.size();
    let longest = size.width().max(size.height());
    let most = asked
        .largest
        .map_or(MOST_DRAWN, |largest| largest.min(MOST_DRAWN));
    let scale = match (asked.drawn, asked.cover) {
        (Some(drawn), _) => drawn.min(most) as f32 / longest,
        (None, Some((width, height))) => (width as f32 / size.width())
            .max(height as f32 / size.height())
            .min(most as f32 / longest),
        (None, None) => (most as f32 / longest).min(1.0),
    };
    // Covering is rounded up, for the drawing to cover all it is asked to.
    let round = if asked.cover.is_some() && asked.drawn.is_none() {
        f32::ceil
    } else {
        f32::round
    };
    let scaled = |length: f32| (round(length * scale) as u32).clamp(1, MOST_DRAWN);
    let (width, height) = (scaled(size.width()), scaled(size.height()));
    let mut canvas =
        tiny_skia::Pixmap::new(width, height).ok_or(LoaderError::Pixmap { width, height })?;
    let transform = tiny_skia::Transform::from_scale(
        width as f32 / size.width(),
        height as f32 / size.height(),
    );
    resvg::render(&tree, transform, &mut canvas.as_mut());
    let pixels = (canvas.pixels().iter())
        .flat_map(|pixel| {
            let color = pixel.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect();
    let own = |length: f32| (length.round() as u32).clamp(1, MOST_DRAWN);
    let picture = Picture {
        width,
        height,
        pixels,
    };
    Ok((picture, (own(size.width()), own(size.height()))))
}

fn fitted((width, height): (u32, u32), largest: u32) -> Option<(u32, u32)> {
    let longest = width.max(height);
    if longest <= largest {
        return None;
    }
    let scaled = |side: u32| {
        u32::try_from(u64::from(side) * u64::from(largest) / u64::from(longest))
            .unwrap_or(largest)
            .max(1)
    };
    Some((scaled(width), scaled(height)))
}

fn covering(
    (width, height): (u32, u32),
    (cover_width, cover_height): (u32, u32),
) -> Option<(u32, u32)> {
    let (width, height) = (u64::from(width), u64::from(height));
    let (cover_width, cover_height) = (u64::from(cover_width), u64::from(cover_height));
    // Whichever side needs the larger share of itself sets the scale.
    let (to_width, to_height) = if cover_width * height >= cover_height * width {
        (cover_width, (height * cover_width).div_ceil(width))
    } else {
        ((width * cover_height).div_ceil(height), cover_height)
    };
    if to_width >= width || to_height >= height {
        return None;
    }
    Some((
        u32::try_from(to_width.max(1)).ok()?,
        u32::try_from(to_height.max(1)).ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::{Asked, Kind, asked, covering, fitted, kind};

    #[test]
    fn a_picture_is_told_apart_by_its_first_bytes() {
        assert_eq!(kind(b"\xFF\x0Aabc"), Kind::JpegXl);
        assert_eq!(kind(b"\0\0\0\x0cJXL \r\n\x87\nrest"), Kind::JpegXl);
        assert_eq!(kind(b"\xEF\xBB\xBF  <?xml?><svg/>"), Kind::Drawing);
        assert_eq!(kind(b"\x1F\x8B\x08"), Kind::Drawing);
        assert_eq!(kind(b"\0\0\0\x14ftypheic\0\0\0\0mif1"), Kind::Heif);
        assert_eq!(
            kind(b"\0\0\0\x10ftypmp42heic"),
            Kind::Raster,
            "a version is no brand"
        );
        assert_eq!(kind(b"\x89PNG\r\n"), Kind::Raster);
        assert_eq!(kind(b"<html><body>no drawing</body>"), Kind::Raster);
    }

    #[test]
    fn the_sizes_are_asked_for_in_any_order() {
        let given = |arguments: &[&str]| asked(arguments.iter().map(ToString::to_string));
        assert_eq!(given(&[]), Ok(Asked::default()));
        assert_eq!(
            given(&["--drawn", "96", "--largest", "64"]),
            Ok(Asked {
                largest: Some(64),
                drawn: Some(96),
                cover: None,
                frames: false,
            })
        );
        assert_eq!(
            given(&["--cover", "2880x1800"]),
            Ok(Asked {
                cover: Some((2880, 1800)),
                ..Asked::default()
            })
        );
        assert_eq!(
            given(&["--frames", "--largest", "64"]),
            Ok(Asked {
                largest: Some(64),
                frames: true,
                ..Asked::default()
            })
        );
        assert!(given(&["--cover", "2880"]).is_err());
        assert!(given(&["--cover", "0x1800"]).is_err());
        assert!(given(&["--drawn", "0"]).is_err());
        assert!(given(&["--drawn"]).is_err());
        assert!(given(&["--wide", "2"]).is_err());
    }

    #[test]
    fn a_picture_is_fitted_within_its_longest_side() {
        assert_eq!(fitted((400, 200), 100), Some((100, 50)));
        assert_eq!(fitted((200, 400), 100), Some((50, 100)));
        assert_eq!(fitted((100, 1), 10), Some((10, 1)));
        assert_eq!(fitted((80, 60), 100), None);
    }

    #[test]
    fn a_picture_is_shrunk_to_just_cover_what_is_asked() {
        // A square over a landscape display is as wide as the display.
        assert_eq!(covering((4096, 4096), (2880, 1800)), Some((2880, 2880)));
        // A wide picture over the same is as high, its width rounded up.
        assert_eq!(covering((5000, 2000), (2880, 1800)), Some((4500, 1800)));
        assert_eq!(covering((3001, 2000), (1500, 1000)), Some((1501, 1000)));
        assert_eq!(covering((2880, 1800), (2880, 1800)), None, "covers already");
        assert_eq!(covering((1000, 800), (2880, 1800)), None, "never enlarged");
    }
}
