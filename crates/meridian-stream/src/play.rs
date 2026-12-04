//! Plays a stream written to a file: a picture for each frame of the display,
//! so that what it shows is decoded no sooner than it can be shown.

use std::{
    fs::{self, File},
    io::{self, BufWriter, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use meridian_video::{
    decode::{DecodeError, Decoder, Fed, cpu::CpuDecoder, v4l2::V4l2},
    gpu::Gpu,
    nal,
    video_decode::{Output, VideoDecoder},
};
use wayland_client::protocol::wl_output::Transform;

use crate::{
    net::wire,
    window::{Presented, Window, WindowError},
};

#[derive(Debug, thiserror::Error)]
pub enum PlayError {
    #[error("cannot read {0}: {1}")]
    Read(PathBuf, io::Error),
    #[error("cannot write {0}: {1}")]
    Write(PathBuf, io::Error),
    #[error("{0} holds no H.265 sequence to play")]
    NoSequence(PathBuf),
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error(transparent)]
    Window(#[from] WindowError),
}

/// How long a picture may stay in the decoder before it is taken to be holding
/// it back until it gets another.
const HELD_BACK: Duration = Duration::from_millis(100);
const LAST_PRESENTED: Duration = Duration::from_secs(1);
const LINEAR: u64 = 0;
const NV12: u32 = u32::from_le_bytes(*b"NV12");
const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");

struct Times {
    log: Option<(BufWriter<File>, PathBuf)>,
    started: Instant,
    fed: Vec<Instant>,
    decoded: Vec<Instant>,
    presented: u64,
    zero_copy: u64,
    discarded: u64,
}

impl Times {
    fn new(log: Option<&Path>) -> Result<Self, PlayError> {
        let log = log
            .map(|path| {
                File::options()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(path)
                    .map(|file| (BufWriter::new(file), path.to_owned()))
                    .map_err(|error| PlayError::Write(path.to_owned(), error))
            })
            .transpose()?;
        Ok(Self {
            log,
            started: Instant::now(),
            fed: Vec::new(),
            decoded: Vec::new(),
            presented: 0,
            zero_copy: 0,
            discarded: 0,
        })
    }

    fn presented(&mut self, presented: Presented) -> Result<(), PlayError> {
        if presented.discarded {
            self.discarded += 1;
        } else {
            self.presented += 1;
            self.zero_copy += u64::from(presented.zero_copy);
        }
        let picture = presented.picture as usize;
        let ms = |at: Instant| at.saturating_duration_since(self.started).as_secs_f64() * 1000.0;
        let (Some(&fed), Some(&decoded)) = (self.fed.get(picture), self.decoded.get(picture))
        else {
            return Ok(());
        };
        if let Some((log, path)) = &mut self.log {
            writeln!(
                log,
                "picture n={picture} fed={:.3} decoded={:.3} presented={:.3} zero_copy={} discarded={}",
                ms(fed),
                ms(decoded),
                ms(presented.at),
                u8::from(presented.zero_copy),
                u8::from(presented.discarded),
            )
            .and_then(|()| log.flush())
            .map_err(|error| PlayError::Write(path.clone(), error))?;
        }
        Ok(())
    }
}

pub(crate) fn available_codecs() -> u32 {
    let mut codecs = 0;
    let has_vulkan_h265 = std::fs::read_dir("/dev/dri")
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with("renderD"))
        })
        .any(|entry| {
            use std::os::unix::fs::MetadataExt;
            entry
                .metadata()
                .ok()
                .and_then(|meta| Gpu::open(meta.rdev()).ok())
                .is_some_and(|gpu| gpu.decoding.as_ref().is_some_and(|d| d.h265))
        });
    if has_vulkan_h265 || V4l2::supports(nal::Codec::H265) {
        codecs |= wire::CODEC_H265;
    }
    if V4l2::supports(nal::Codec::H264) || meridian_video::cpu::available() {
        codecs |= wire::CODEC_H264;
    }
    if codecs == 0 {
        wire::CODEC_H265
    } else {
        codecs
    }
}

pub(crate) fn decoder(
    window: &Window,
    codec: nal::Codec,
    first: &[u8],
    size: (u32, u32),
    largest: usize,
    rgb: bool,
) -> Result<Box<dyn Decoder>, PlayError> {
    if codec == nal::Codec::H265 {
        let output = if !rgb && window.takes(NV12, LINEAR) {
            Some(Output::Yuv)
        } else if window.takes(XRGB8888, LINEAR) {
            Some(Output::Rgb)
        } else {
            None
        };
        if let (Some(device), Some(output)) = (window.main_device(), output) {
            match Gpu::open(device).and_then(|gpu| VideoDecoder::new(&gpu, first, largest, output))
            {
                Ok(decoder) => {
                    tracing::info!("decoding on the GPU through Vulkan Video, as {output:?}");
                    return Ok(Box::new(decoder));
                }
                Err(error) => tracing::info!("not decoding through Vulkan Video: {error}"),
            }
        }
        tracing::info!("decoding H.265 through V4L2");
        return Ok(Box::new(V4l2::open(nal::Codec::H265, size, largest)?));
    }
    if !rgb && window.takes(NV12, LINEAR) {
        match V4l2::open(nal::Codec::H264, size, largest) {
            Ok(decoder) => {
                tracing::info!("decoding H.264 through V4L2");
                return Ok(Box::new(decoder));
            }
            Err(error) => tracing::info!("not decoding H.264 through V4L2: {error}"),
        }
    }
    tracing::info!("decoding H.264 on the CPU through openh264");
    Ok(Box::new(CpuDecoder::new(size)?))
}

/// Plays the stream at `path` fullscreen, its pictures turned by `turn`.
///
/// # Errors
/// When it cannot be read or decoded, or the window goes.
pub fn play(path: &Path, turn: Transform, rgb: bool, log: Option<&Path>) -> Result<(), PlayError> {
    let stream = fs::read(path).map_err(|error| PlayError::Read(path.to_owned(), error))?;
    let pictures = nal::h265_pictures(&stream);
    let mut sets = nal::ParameterSets::default();
    sets.hear(nal::Codec::H265, pictures.first().copied().unwrap_or(&[]));
    let size = sets
        .sps
        .as_deref()
        .and_then(nal::h265_size)
        .ok_or_else(|| PlayError::NoSequence(path.to_owned()))?;
    let largest = pictures
        .iter()
        .map(|picture| picture.len())
        .max()
        .unwrap_or(0);
    let mut window = Window::open(turn, true, None, None)?;
    let mut decoder = decoder(
        &window,
        nal::Codec::H265,
        pictures.first().copied().unwrap_or(&[]),
        size,
        largest,
        rgb,
    )?;
    let mut times = Times::new(log)?;
    let mut next = 0;
    let mut shown: u64 = 0;
    let mut in_decoder = 0_usize;
    let mut last_fed = Instant::now();
    let mut frame_pending = false;
    let total = pictures.len();
    tracing::info!("{total} pictures of {}x{}", size.0, size.1);
    loop {
        let held_back = in_decoder > 0 && last_fed.elapsed() >= HELD_BACK;
        if next < total && !frame_pending && (in_decoder == 0 || held_back) {
            match decoder.feed(next as u64, pictures[next])? {
                Fed::Accepted => {
                    times.fed.push(Instant::now());
                    last_fed = Instant::now();
                    next += 1;
                    in_decoder += 1;
                }
                Fed::Skipped => {
                    times.fed.push(Instant::now());
                    next += 1;
                }
                Fed::Full => {}
            }
        }
        while let Some((index, _number)) = decoder.take()? {
            if !window.has_buffers() {
                window.take_buffers(decoder.buffers());
            }
            times.decoded.push(Instant::now());
            in_decoder = in_decoder.saturating_sub(1);
            window.show(index, shown)?;
            frame_pending = true;
            shown += 1;
        }
        // What a decoder still holds of the last pictures it gives up only
        // for more, and there is no more.
        if next == total && (in_decoder == 0 || held_back) {
            break;
        }
        let ready = decoder.ready_on().map(|fd| (fd, decoder.ready_for()));
        let within = (in_decoder > 0).then_some(HELD_BACK);
        let others: Vec<_> = ready.into_iter().collect();
        window.wait(&others, within)?;
        for buffer in window.take_released() {
            decoder.give_back(buffer)?;
        }
        if window.take_frame_done() {
            frame_pending = false;
        }
        for presented in window.take_presented() {
            times.presented(presented)?;
        }
    }
    let wrote = times.started.elapsed();
    let finished = Instant::now();
    while times.presented + times.discarded < shown && finished.elapsed() < LAST_PRESENTED {
        window.wait(&[], Some(LAST_PRESENTED))?;
        for presented in window.take_presented() {
            times.presented(presented)?;
        }
    }
    let rate = times.presented as f64 / wrote.as_secs_f64();
    tracing::info!(
        "{} pictures shown, {rate:.1} a second, {} from their own buffers, {} discarded",
        times.presented,
        times.zero_copy,
        times.discarded,
    );
    Ok(())
}
