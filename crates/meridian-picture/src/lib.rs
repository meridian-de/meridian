//! Pictures read from files by `meridian-picture-loader`, a process of its
//! own for each picture that can open no file and connect nowhere, so that
//! a picture made to exploit a decoder reaches nothing of the program that
//! shows it.

mod dimensions;

pub use dimensions::dimensions;

use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    num::NonZero,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::{Arc, OnceLock},
    time::Duration,
};

/// Upper bound on encoded in-memory image bytes accepted by [`load_bytes`].
/// Keeps one caller from copying unbounded data into a memfd before the
/// sandboxed loader rejects it.
const MAX_ENCODED_BYTES: usize = 64 * 1024 * 1024;

const LIBEXECDIR: &str = match option_env!("LIBEXECDIR") {
    Some(directory) => directory,
    None => "/usr/libexec",
};

/// Matches the sandboxed loader's 1 GiB decoded image cap.
const MAX_DECODED_BYTES: u64 = 1 << 30;

/// The most loaders running at once in a process. Decoding is the
/// processor's work, so more than it has cores gains nothing, and each may
/// hold up to a gigabyte decoded: a folder of large pictures opened at
/// once queues instead of exhausting system memory.
const MAX_LOADERS: usize = 4;

/// A picture as read, upright: four bytes to a pixel, red, green, blue and
/// alpha, not premultiplied, row after row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    /// Drawn from a description of its shapes, an SVG, which draws as
    /// sharp at any size asked.
    pub drawing: bool,
}

impl Picture {
    /// Has each pixel's color multiplied by its alpha, as Wayland's
    /// buffers and most drawing take it.
    pub fn premultiply(&mut self) {
        for pixel in self.pixels.chunks_exact_mut(4) {
            let alpha = u16::from(pixel[3]);
            for channel in &mut pixel[..3] {
                *channel =
                    u8::try_from((u16::from(*channel) * alpha + 127) / 255).unwrap_or(u8::MAX);
            }
        }
    }
}

/// Why a picture was not read.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("not opened: {0}")]
    File(#[from] io::Error),
    #[error("not a file")]
    NotFile,
    #[error("the picture loader {} did not start: {error}", .program.display())]
    Loader { program: PathBuf, error: io::Error },
    #[error("{0}")]
    Refused(String),
    #[error("the pixels cannot be handed over: {0}")]
    Handover(io::Error),
    #[error("the picture loader ended {0}")]
    Ended(ExitStatus),
    #[error("{width}x{height} pixels in {length} bytes")]
    Short {
        width: u32,
        height: u32,
        length: usize,
    },
}

/// The loader: `MERIDIAN_PICTURE_LOADER` when it is set, for a build not
/// installed, else the one installed.
pub fn loader() -> PathBuf {
    std::env::var_os("MERIDIAN_PICTURE_LOADER").map_or_else(
        || Path::new(LIBEXECDIR).join("meridian-picture-loader"),
        PathBuf::from,
    )
}

/// The picture in the file at `path`, within `largest` pixels a side when
/// that is given.
///
/// # Errors
///
/// The file cannot be opened or is no file, the loader cannot start, or
/// it tells why it decoded nothing.
pub async fn load(path: &Path, largest: Option<u32>) -> Result<Picture, LoadError> {
    load_drawn(path, largest, None).await
}

/// The same, a drawing drawn `drawn` pixels on its longest side when that
/// is given, larger or smaller than its own size: as large as it is shown.
///
/// # Errors
///
/// As [`load`].
pub async fn load_drawn(
    path: &Path,
    largest: Option<u32>,
    drawn: Option<u32>,
) -> Result<Picture, LoadError> {
    let mut arguments = Vec::new();
    if let Some(largest) = largest {
        arguments.extend(["--largest".to_owned(), largest.to_string()]);
    }
    if let Some(drawn) = drawn {
        arguments.extend(["--drawn".to_owned(), drawn.to_string()]);
    }
    loaded(path, &arguments).await
}

/// The picture in the file at `path` at the smallest size that still
/// covers `width` by `height` pixels, keeping its shape: scaled down from
/// a larger one, a drawing drawn at it, a smaller one as it is.
///
/// # Errors
///
/// As [`load`].
pub async fn load_covering(path: &Path, (width, height): (u32, u32)) -> Result<Picture, LoadError> {
    loaded(path, &["--cover".to_owned(), format!("{width}x{height}")]).await
}

/// A picture's frames, each with how long it shows, and the size the
/// picture has of its own, before it was scaled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frames {
    pub frames: Vec<(Picture, Duration)>,
    pub own: (u32, u32),
}

/// Every frame of the picture in the file at `path`, scaled down to the
/// smallest size that still covers `cover` when that is given: a moving
/// GIF, WebP or PNG's frames whole, as far as the loader reads them, and
/// any other picture as one frame shown for no time.
///
/// # Errors
///
/// As [`load`].
pub async fn load_frames(path: &Path, cover: Option<(u32, u32)>) -> Result<Frames, LoadError> {
    let mut arguments = vec!["--frames".to_owned()];
    if let Some((width, height)) = cover {
        arguments.extend(["--cover".to_owned(), format!("{width}x{height}")]);
    }
    frames_taken(&written(path, &arguments).await?)
}

/// Decodes an encoded picture from `bytes` in memory through the sandboxed
/// loader without writing a file to disk, within `largest` pixels a side
/// when given, and drawing an SVG at `drawn` pixels on its longest side.
///
/// # Errors
///
/// `bytes` exceeds the input limit, the memfd cannot be created, the loader
/// cannot start, or the loader rejects the data.
pub async fn load_bytes(
    bytes: Arc<[u8]>,
    largest: Option<u32>,
    drawn: Option<u32>,
) -> Result<Picture, LoadError> {
    if bytes.len() > MAX_ENCODED_BYTES {
        return Err(LoadError::Refused(format!(
            "encoded picture exceeds {MAX_ENCODED_BYTES} bytes"
        )));
    }
    let mut arguments = Vec::new();
    if let Some(largest) = largest {
        arguments.extend(["--largest".to_owned(), largest.to_string()]);
    }
    if let Some(drawn) = drawn {
        arguments.extend(["--drawn".to_owned(), drawn.to_string()]);
    }
    let input = meridian_loop::off_thread(move || {
        let mut memfd = rustix::fs::memfd_create("picture-input", rustix::fs::MemfdFlags::CLOEXEC)
            .map(File::from)?;
        memfd.write_all(&bytes)?;
        memfd.rewind()?;
        io::Result::Ok(memfd)
    })
    .await
    .map_err(|_| io::Error::other("picture writer panicked"))
    .and_then(|res| res)
    .map_err(LoadError::Handover)?;
    taken(written_from_file(input, &arguments).await?)
}

async fn loaded(path: &Path, arguments: &[String]) -> Result<Picture, LoadError> {
    taken(written(path, arguments).await?)
}

async fn written(path: &Path, arguments: &[String]) -> Result<Vec<u8>, LoadError> {
    // A pipe or a device would keep the loader reading for good, and a
    // pipe would not even open until written to.
    let file = File::options()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits().cast_signed())
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(LoadError::NotFile);
    }
    written_from_file(file, arguments).await
}

async fn written_from_file(file: File, arguments: &[String]) -> Result<Vec<u8>, LoadError> {
    // The pixels are written to memory and read once the loader is done:
    // through a pipe, a wallpaper's many megabytes take a wake of this
    // loop for every few kilobytes.
    let pixels = rustix::fs::memfd_create("picture", rustix::fs::MemfdFlags::CLOEXEC)
        .map(File::from)
        .map_err(|error| LoadError::Handover(error.into()))?;
    let given = pixels.try_clone().map_err(LoadError::Handover)?;
    let _turn = Turn::taken().await;
    let program = loader();
    let output = async_process::Command::new(&program)
        .args(arguments)
        .stdin(std::process::Stdio::from(file))
        .stdout(std::process::Stdio::from(given))
        .stderr(async_process::Stdio::piped())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|error| LoadError::Loader { program, error })?;
    if !output.status.success() {
        let told = String::from_utf8_lossy(&output.stderr);
        return Err(match told.lines().next() {
            Some(line) if output.status.code() == Some(1) => LoadError::Refused(line.to_owned()),
            _ => LoadError::Ended(output.status),
        });
    }
    meridian_loop::off_thread(move || {
        let mut pixels = pixels;
        let mut written = Vec::new();
        pixels.rewind()?;
        pixels.read_to_end(&mut written)?;
        io::Result::Ok(written)
    })
    .await
    .map_err(|_| io::Error::other("picture reader panicked"))
    .and_then(|res| res)
    .map_err(LoadError::Handover)
}

struct Turn(&'static async_channel::Sender<()>);

impl Turn {
    async fn taken() -> Self {
        static TURNS: OnceLock<(async_channel::Sender<()>, async_channel::Receiver<()>)> =
            OnceLock::new();
        let (given_back, waiting) = TURNS.get_or_init(|| {
            let most = std::thread::available_parallelism()
                .map_or(1, NonZero::get)
                .min(MAX_LOADERS);
            let (given_back, waiting) = async_channel::bounded(most);
            for _ in 0..most {
                let _ = given_back.try_send(());
            }
            (given_back, waiting)
        });
        // The channel is kept for good, so it never closes.
        let _ = waiting.recv().await;
        Self(given_back)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        let _ = self.0.try_send(());
    }
}

fn pixel_bytes(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    let bytes = u64::from(width)
        .checked_mul(u64::from(height))?
        .checked_mul(4)?;
    if bytes > MAX_DECODED_BYTES {
        return None;
    }
    usize::try_from(bytes).ok()
}

fn taken(mut written: Vec<u8>) -> Result<Picture, LoadError> {
    let side = |at: usize| {
        written
            .get(at..at + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u32::from_le_bytes)
    };
    let (Some(width), Some(height), Some(drawing)) = (side(0), side(4), side(8)) else {
        return Err(LoadError::Short {
            width: 0,
            height: 0,
            length: written.len(),
        });
    };
    let length = written.len() - 12;
    if pixel_bytes(width, height) != Some(length) {
        return Err(LoadError::Short {
            width,
            height,
            length,
        });
    }
    written.drain(..12);
    Ok(Picture {
        width,
        height,
        pixels: written,
        drawing: drawing == 1,
    })
}

fn frames_taken(written: &[u8]) -> Result<Frames, LoadError> {
    let word = |at: usize| {
        written
            .get(at..at + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u32::from_le_bytes)
    };
    let short = |width, height| LoadError::Short {
        width,
        height,
        length: written.len(),
    };
    let (Some(width), Some(height), Some(drawing), Some(count), Some(own_width), Some(own_height)) =
        (word(0), word(4), word(8), word(12), word(16), word(20))
    else {
        return Err(short(0, 0));
    };
    let pixels = pixel_bytes(width, height).ok_or_else(|| short(width, height))?;
    let total_pixels = u64::try_from(pixels)
        .ok()
        .and_then(|bytes| bytes.checked_mul(u64::from(count)));
    let count = usize::try_from(count).map_err(|_| short(width, height))?;
    let frame = pixels.checked_add(4).ok_or_else(|| short(width, height))?;
    if count == 0
        || total_pixels.is_none_or(|total| total > MAX_DECODED_BYTES)
        || frame.checked_mul(count).and_then(|all| all.checked_add(24)) != Some(written.len())
    {
        return Err(short(width, height));
    }
    let frames = written[24..]
        .chunks_exact(frame)
        .map(|frame| {
            let (delay, pixels) = frame.split_at(4);
            let delay = u32::from_le_bytes(delay.try_into().unwrap_or_default());
            let picture = Picture {
                width,
                height,
                pixels: pixels.to_vec(),
                drawing: drawing == 1,
            };
            (picture, Duration::from_millis(u64::from(delay)))
        })
        .collect();
    Ok(Frames {
        frames,
        own: (own_width, own_height),
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{LoadError, Picture, frames_taken, pixel_bytes, taken};

    #[test]
    fn frames_the_loader_wrote_are_read_with_their_delays() {
        let written: Vec<u8> = [1_u32, 1, 0, 2, 3, 3, 40]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .chain([1, 2, 3, 4])
            .chain(70_u32.to_le_bytes())
            .chain([5, 6, 7, 8])
            .collect();
        let read = frames_taken(&written).expect("two frames");
        assert_eq!(read.own, (3, 3));
        let frames = read.frames;
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].1, Duration::from_millis(40));
        assert_eq!(frames[1].0.pixels, [5, 6, 7, 8]);
        assert_eq!(frames[1].1, Duration::from_millis(70));
        let cut: Vec<u8> = [1_u32, 1, 0, 2, 3, 3, 40]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .chain([1, 2, 3, 4])
            .collect();
        assert!(matches!(frames_taken(&cut), Err(LoadError::Short { .. })));
    }

    #[test]
    fn what_the_loader_wrote_is_read_as_its_size_and_pixels() {
        let written = [
            2_u32.to_le_bytes(),
            1_u32.to_le_bytes(),
            1_u32.to_le_bytes(),
        ]
        .concat()
        .into_iter()
        .chain([1, 2, 3, 4, 5, 6, 7, 8])
        .collect();
        assert_eq!(
            taken(written).expect("a picture"),
            Picture {
                width: 2,
                height: 1,
                pixels: vec![1, 2, 3, 4, 5, 6, 7, 8],
                drawing: true,
            }
        );
        let short = [
            2_u32.to_le_bytes(),
            1_u32.to_le_bytes(),
            0_u32.to_le_bytes(),
        ]
        .concat();
        assert!(matches!(
            taken(short),
            Err(LoadError::Short { length: 0, .. })
        ));
    }

    #[test]
    fn premultiplied_colour_is_scaled_by_its_alpha() {
        let mut picture = Picture {
            width: 2,
            height: 1,
            pixels: vec![255, 128, 0, 128, 10, 20, 30, 0],
            drawing: false,
        };
        picture.premultiply();
        assert_eq!(picture.pixels, [128, 64, 0, 128, 0, 0, 0, 0]);
    }

    #[test]
    fn load_bytes_refuses_input_over_limit() {
        use std::{
            future::Future,
            pin::pin,
            sync::Arc,
            task::{Context, Poll, Waker},
        };

        let oversized: Arc<[u8]> = vec![0_u8; super::MAX_ENCODED_BYTES + 1].into();
        let mut fut = pin!(super::load_bytes(oversized, None, None));
        let mut cx = Context::from_waker(Waker::noop());
        let Poll::Ready(Err(LoadError::Refused(_))) = fut.as_mut().poll(&mut cx) else {
            panic!("expected immediate LoadError::Refused for oversized input");
        };
    }

    #[test]
    fn taken_rejects_overflowing_dimensions() {
        let header = [
            0x8000_0000_u32.to_le_bytes(),
            0x8000_0000_u32.to_le_bytes(),
            0_u32.to_le_bytes(),
        ]
        .concat();
        assert!(matches!(
            taken(header),
            Err(LoadError::Short {
                width: 0x8000_0000,
                height: 0x8000_0000,
                length: 0,
            })
        ));
    }

    #[test]
    fn taken_rejects_zero_dimensions() {
        for (width, height) in [(0_u32, 1_u32), (1, 0), (0, 0)] {
            let header = [
                width.to_le_bytes(),
                height.to_le_bytes(),
                0_u32.to_le_bytes(),
            ]
            .concat();
            assert!(
                matches!(
                    taken(header),
                    Err(LoadError::Short {
                        width: got_width,
                        height: got_height,
                        length: 0,
                    }) if got_width == width && got_height == height
                ),
                "{width}x{height} should be rejected"
            );
        }
    }

    #[test]
    fn frames_taken_rejects_overflowing_dimensions() {
        let written: Vec<u8> = [0x8000_0000_u32, 0x8000_0000, 0, 1, 1, 1, 40]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        assert!(matches!(
            frames_taken(&written),
            Err(LoadError::Short {
                width: 0x8000_0000,
                height: 0x8000_0000,
                length,
            }) if length == written.len()
        ));
    }

    #[test]
    fn frames_taken_rejects_zero_dimensions() {
        for (width, height) in [(0_u32, 1_u32), (1, 0), (0, 0)] {
            let written: Vec<u8> = [width, height, 0, 1, 1, 1, 40]
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect();
            assert!(
                matches!(
                    frames_taken(&written),
                    Err(LoadError::Short {
                        width: got_width,
                        height: got_height,
                        length,
                    }) if got_width == width && got_height == height && length == written.len()
                ),
                "{width}x{height} should be rejected"
            );
        }
    }

    #[test]
    fn pixel_bytes_enforces_decoded_limit() {
        assert_eq!(pixel_bytes(16_384, 16_384), Some(1 << 30));
        assert_eq!(pixel_bytes(16_385, 16_384), None);
        assert_eq!(pixel_bytes(0x8000_0000, 0x8000_0000), None);
        assert_eq!(pixel_bytes(0, 1), None);
    }
}
