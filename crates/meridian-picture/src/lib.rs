//! Pictures read from files by `meridian-picture-loader`, a process of its
//! own for each picture that can open no file and connect nowhere, so that
//! a picture made to exploit a decoder reaches nothing of the program that
//! shows it.

mod dimensions;

pub use dimensions::dimensions;

use std::{
    ffi::OsStr,
    fs::File,
    io::{self, Read, Seek, Write},
    num::NonZero,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::{Arc, OnceLock},
    time::Duration,
};

/// Upper bound on encoded in-memory image bytes accepted by [`load_bytes`].
/// Keeps one caller from copying unbounded data into a memfd before the
/// sandboxed loader rejects it.
const MAX_ENCODED_BYTES: usize = 64 * 1024 * 1024;

const LOADER_NAME: &str = "meridian-picture-loader";
const FLATPAK_LIBEXECDIR: &str = "/app/libexec";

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
        for pixel in self.pixels.as_chunks_mut::<4>().0 {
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
    #[error("cannot open picture file: {0}")]
    File(#[from] io::Error),
    #[error("picture path is not a regular file")]
    NotFile,
    #[error("cannot start picture loader {} ({error}); install meridian-picture-loader or set MERIDIAN_PICTURE_LOADER", .program.display())]
    Loader { program: PathBuf, error: io::Error },
    #[error("picture decoding failed: {0}")]
    Refused(String),
    #[error("failed to transfer picture data via shared memory: {0}")]
    Handover(io::Error),
    #[error("{}", format_ended(*status, detail))]
    Ended { status: ExitStatus, detail: String },
    #[error(
        "picture loader returned truncated or invalid image data ({width}x{height} pixels, {length} bytes)"
    )]
    Short {
        width: u32,
        height: u32,
        length: usize,
    },
}

fn format_ended(status: ExitStatus, detail: &str) -> String {
    if detail.is_empty() {
        format!("picture loader exited with {status}")
    } else {
        format!("picture loader exited with {status}: {detail}")
    }
}

struct LoaderEnv<'a> {
    env_override: Option<&'a OsStr>,
    flatpak_libexec: Option<&'a Path>,
    libexec_dir: &'a Path,
    current_exe: Option<&'a Path>,
    path_env: Option<&'a OsStr>,
    euid: u32,
}

fn is_executable_file(path: &Path) -> bool {
    path.is_file() && rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
}

const fn is_trusted_dir_metadata(is_dir: bool, uid: u32, mode: u32, euid: u32) -> bool {
    if !is_dir {
        return false;
    }
    if uid == 0 {
        (mode & 0o022) == 0
    } else {
        uid == euid && (mode & 0o002) == 0
    }
}

fn is_trusted_dir(dir: &Path, euid: u32) -> bool {
    std::fs::metadata(dir)
        .is_ok_and(|meta| is_trusted_dir_metadata(meta.is_dir(), meta.uid(), meta.mode(), euid))
}

fn find_in_path(path_env: &OsStr, euid: u32) -> Option<PathBuf> {
    std::env::split_paths(path_env)
        .filter(|dir| !dir.as_os_str().is_empty() && dir.is_absolute() && is_trusted_dir(dir, euid))
        .map(|dir| dir.join(LOADER_NAME))
        .find(|candidate| is_executable_file(candidate))
}

fn loader_from(env: &LoaderEnv<'_>) -> PathBuf {
    if let Some(override_path) = env.env_override.filter(|value| !value.is_empty()) {
        return PathBuf::from(override_path);
    }
    if let Some(dir) = env.flatpak_libexec {
        let candidate = dir.join(LOADER_NAME);
        if is_executable_file(&candidate) {
            return candidate;
        }
    }
    let libexec_candidate = env.libexec_dir.join(LOADER_NAME);
    if is_executable_file(&libexec_candidate) {
        return libexec_candidate;
    }
    if let Some(dir) = env.current_exe.and_then(Path::parent) {
        let candidate = dir.join(LOADER_NAME);
        if is_executable_file(&candidate) {
            return candidate;
        }
    }
    if let Some(candidate) = env.path_env.and_then(|path| find_in_path(path, env.euid)) {
        return candidate;
    }
    libexec_candidate
}

/// The loader: `MERIDIAN_PICTURE_LOADER` when set and non-empty, else
/// `/app/libexec` inside Flatpak, `LIBEXECDIR`, the executable's directory,
/// or a trusted `PATH` directory, falling back to `LIBEXECDIR`.
pub fn loader() -> PathBuf {
    let env_override = std::env::var_os("MERIDIAN_PICTURE_LOADER");
    let flatpak_libexec = Path::new("/.flatpak-info")
        .exists()
        .then_some(Path::new(FLATPAK_LIBEXECDIR));
    let current_exe = std::env::current_exe().ok();
    let path_env = std::env::var_os("PATH");
    loader_from(&LoaderEnv {
        env_override: env_override.as_deref(),
        flatpak_libexec,
        libexec_dir: Path::new(LIBEXECDIR),
        current_exe: current_exe.as_deref(),
        path_env: path_env.as_deref(),
        euid: rustix::process::geteuid().as_raw(),
    })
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
        let detail = told
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default()
            .to_owned();
        return Err(if !detail.is_empty() && output.status.code() == Some(1) {
            LoadError::Refused(detail)
        } else {
            LoadError::Ended {
                status: output.status,
                detail,
            }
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
    fn load_error_messages_include_recovery_and_stderr_detail() {
        use std::{os::unix::process::ExitStatusExt, path::PathBuf};

        let missing = LoadError::Loader {
            program: PathBuf::from("/usr/libexec/meridian-picture-loader"),
            error: std::io::Error::from(std::io::ErrorKind::NotFound),
        }
        .to_string();
        assert!(missing.contains("/usr/libexec/meridian-picture-loader"));
        assert!(missing.contains("install meridian-picture-loader"));
        assert!(missing.contains("MERIDIAN_PICTURE_LOADER"));

        let ended_with_detail = LoadError::Ended {
            status: std::process::ExitStatus::from_raw(2 << 8),
            detail: "seccomp blocked syscall".to_owned(),
        }
        .to_string();
        assert!(ended_with_detail.contains("seccomp blocked syscall"));

        let ended_plain = LoadError::Ended {
            status: std::process::ExitStatus::from_raw(9),
            detail: String::new(),
        }
        .to_string();
        assert!(ended_plain.starts_with("picture loader exited with "));
        assert!(!ended_plain.ends_with(": "));

        let short = LoadError::Short {
            width: 4,
            height: 4,
            length: 8,
        }
        .to_string();
        assert!(short.contains("truncated or invalid image data"));
        assert!(short.contains("4x4 pixels, 8 bytes"));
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

    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "meridian-picture-test-{label}-{}-{id}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("test dir created");
            Self(path)
        }

        fn subdir(&self, name: &str, mode: u32) -> std::path::PathBuf {
            use std::os::unix::fs::PermissionsExt as _;
            let dir = self.0.join(name);
            std::fs::create_dir_all(&dir).expect("subdir created");
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode))
                .expect("dir permissions set");
            dir
        }

        fn write_loader(dir: &std::path::Path, mode: u32) -> std::path::PathBuf {
            use std::os::unix::fs::PermissionsExt as _;
            let file = dir.join(super::LOADER_NAME);
            std::fs::write(&file, b"#!/bin/sh\n").expect("loader written");
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode))
                .expect("file permissions set");
            file
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn loader_resolution_respects_precedence_and_trusts_only_safe_executables() {
        use std::{ffi::OsStr, path::Path};

        let root = TestDir::new("loader");
        let euid = rustix::process::geteuid().as_raw();
        let flatpak_dir = root.subdir("flatpak", 0o755);
        let libexec_dir = root.subdir("libexec", 0o755);
        let exe_dir = root.subdir("exe", 0o755);
        let empty_dir = root.subdir("empty", 0o755);
        let flatpak_loader = TestDir::write_loader(&flatpak_dir, 0o755);
        let libexec_loader = TestDir::write_loader(&libexec_dir, 0o755);
        let exe_loader = TestDir::write_loader(&exe_dir, 0o755);
        let current_exe = exe_dir.join("app-bin");

        assert_eq!(
            super::loader_from(&super::LoaderEnv {
                env_override: Some(OsStr::new("/custom/loader")),
                flatpak_libexec: Some(&flatpak_dir),
                libexec_dir: &libexec_dir,
                current_exe: Some(&current_exe),
                path_env: None,
                euid,
            }),
            Path::new("/custom/loader")
        );

        assert_eq!(
            super::loader_from(&super::LoaderEnv {
                env_override: Some(OsStr::new("")),
                flatpak_libexec: Some(&flatpak_dir),
                libexec_dir: &libexec_dir,
                current_exe: Some(&current_exe),
                path_env: None,
                euid,
            }),
            flatpak_loader
        );

        assert_eq!(
            super::loader_from(&super::LoaderEnv {
                env_override: None,
                flatpak_libexec: None,
                libexec_dir: &libexec_dir,
                current_exe: Some(&current_exe),
                path_env: None,
                euid,
            }),
            libexec_loader
        );

        assert_eq!(
            super::loader_from(&super::LoaderEnv {
                env_override: None,
                flatpak_libexec: None,
                libexec_dir: &empty_dir,
                current_exe: Some(&current_exe),
                path_env: None,
                euid,
            }),
            exe_loader
        );

        assert_eq!(
            super::loader_from(&super::LoaderEnv {
                env_override: None,
                flatpak_libexec: None,
                libexec_dir: &empty_dir,
                current_exe: None,
                path_env: None,
                euid,
            }),
            empty_dir.join(super::LOADER_NAME)
        );
    }

    #[test]
    fn loader_path_fallback_skips_relative_world_writable_and_non_executable_entries() {
        let root = TestDir::new("path");
        let euid = rustix::process::geteuid().as_raw();
        let empty_dir = root.subdir("empty", 0o755);
        let world_dir = root.subdir("world", 0o777);
        let decoy_dir = root.subdir("decoy", 0o755);
        let trusted_mode = if euid == 0 { 0o755 } else { 0o775 };
        let trusted_dir = root.subdir("trusted", trusted_mode);
        let strict_dir = root.subdir("strict", 0o755);
        let _world_loader = TestDir::write_loader(&world_dir, 0o755);
        let _decoy_loader = TestDir::write_loader(&decoy_dir, 0o644);
        let trusted_loader = TestDir::write_loader(&trusted_dir, 0o755);
        let strict_loader = TestDir::write_loader(&strict_dir, 0o755);

        let path_env = std::env::join_paths([
            std::path::PathBuf::new(),
            std::path::PathBuf::from("."),
            std::path::PathBuf::from("relative/bin"),
            world_dir,
            decoy_dir,
            trusted_dir,
        ])
        .expect("joined PATH");

        assert_eq!(
            super::loader_from(&super::LoaderEnv {
                env_override: None,
                flatpak_libexec: None,
                libexec_dir: &empty_dir,
                current_exe: None,
                path_env: Some(path_env.as_os_str()),
                euid,
            }),
            trusted_loader
        );

        assert_eq!(
            super::loader_from(&super::LoaderEnv {
                env_override: None,
                flatpak_libexec: None,
                libexec_dir: &empty_dir,
                current_exe: None,
                path_env: Some(strict_dir.as_os_str()),
                euid,
            }),
            strict_loader
        );
    }

    #[test]
    fn trusted_dir_metadata_checks_owner_and_write_bits() {
        assert!(!super::is_trusted_dir_metadata(false, 0, 0o755, 1000));
        assert!(super::is_trusted_dir_metadata(true, 0, 0o755, 1000));
        assert!(!super::is_trusted_dir_metadata(true, 0, 0o775, 1000));
        assert!(!super::is_trusted_dir_metadata(true, 0, 0o757, 1000));
        assert!(super::is_trusted_dir_metadata(true, 1000, 0o755, 1000));
        assert!(super::is_trusted_dir_metadata(true, 1000, 0o775, 1000));
        assert!(!super::is_trusted_dir_metadata(true, 1000, 0o757, 1000));
        assert!(!super::is_trusted_dir_metadata(true, 1001, 0o755, 1000));
    }
}
