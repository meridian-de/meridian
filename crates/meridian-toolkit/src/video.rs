//! Hardware-accelerated video player widget, first-frame poster extraction
//! (MP4 and WebM/MKV: H.264 / H.265 / VP8 / VP9 / AV1 + AAC / Opus / Vorbis),
//! and realtime video codec handles for calls.

mod worker;

use std::{
    io,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Sender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use meridian_canvas::Transform;
use meridian_style::Tier;
use meridian_text::Font;
use meridian_video::{
    container::{MediaError, MediaIndex},
    decode::{DecodeBuffers, DecodeError, Decoder, cpu::CpuDecoder},
};
pub use meridian_video::{
    decode::VideoCodec,
    live::{
        DecodedFrame, EncodedFrame, LiveCodecError, LiveEncoderConfig, LiveVideoDecoder,
        LiveVideoEncoder, supported_live_encoders,
    },
    vpx::available as vpx_available,
};

use crate::{
    FrameSink, View,
    button::icon_button,
    controls::slider,
    i18n::tr,
    view::{
        Align, Insets, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial,
        frame_sink_contain, label,
    },
};

use self::worker::{Command, NO_SCRUB, SharedState, bgrx_to_rgba_in_place};

#[derive(Debug, thiserror::Error)]
pub enum VideoError {
    #[error(transparent)]
    Media(#[from] MediaError),
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("PNG encoding failed: {0}")]
    Png(String),
    #[error("video track produced no decoded frame")]
    NoFrames,
}

/// User actions emitted by [`video_player`] and [`VideoPlayer::controls`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoEvent {
    TogglePlay,
    /// Live seek-bar drag preview (updates displayed scrub time without seeking the decoder).
    Scrub(Duration),
    /// Committed seek (emitted on slider click or drag release).
    Seek(Duration),
    ToggleMute,
}

/// Snapshot of a [`VideoPlayer`]'s playback state for rendering UI controls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoState {
    pub playing: bool,
    pub ended: bool,
    pub muted: bool,
    pub has_audio: bool,
    pub position: Duration,
    pub duration: Duration,
    pub coded_size: (u32, u32),
    pub transform: Transform,
    pub error: Option<String>,
}

/// Decoded first frame of a video file, ready for gallery thumbnails or preview images.
#[derive(Debug, Clone)]
pub struct PosterFrame {
    pub width: u32,
    pub height: u32,
    pub transform: Transform,
    pub duration: Duration,
    /// Straight `RGBA8` pixels (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
}

impl PosterFrame {
    /// Encodes the poster frame into upright PNG bytes (applying [`Self::transform`])
    /// suitable for [`crate::fitted_picture_bytes`] or [`crate::picture_bytes`].
    ///
    /// # Errors
    /// When pixel dimensions do not match `rgba` or PNG encoding fails.
    pub fn to_png(&self) -> Result<Vec<u8>, VideoError> {
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or(VideoError::NoFrames)?;
        if self.width == 0 || self.height == 0 || self.rgba.len() < expected {
            return Err(VideoError::NoFrames);
        }
        let (out_w, out_h, pixels) = transform_rgba(
            &self.rgba[..expected],
            self.width,
            self.height,
            self.transform,
        );
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, out_w, out_h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|err| VideoError::Png(err.to_string()))?;
        writer
            .write_image_data(&pixels)
            .map_err(|err| VideoError::Png(err.to_string()))?;
        writer
            .finish()
            .map_err(|err| VideoError::Png(err.to_string()))?;
        Ok(out)
    }
}

/// Extracts the first decodable frame of an MP4, MKV, or `WebM` file as RGBA8
/// pixels along with its display [`Transform`] and duration.
///
/// # Errors
/// When the file cannot be demuxed or decoded on the CPU.
pub fn extract_poster(path: impl AsRef<Path>) -> Result<PosterFrame, VideoError> {
    let (index, mut file) = MediaIndex::open(path)?;
    if index.video.samples.is_empty() {
        return Err(VideoError::NoFrames);
    }
    let size = (index.video.width, index.video.height);
    let mut decoder = CpuDecoder::open(index.video.codec, size)?;
    let mut packet = Vec::new();
    let max_probe = index.video.samples.len().min(16);
    for sample_idx in 0..max_probe {
        let include_sets = sample_idx == 0 || index.video.samples[sample_idx].keyframe;
        index.read_video_packet(&mut file, sample_idx, include_sets, &mut packet)?;
        let _ = decoder.feed(sample_idx as u64, &packet)?;
        if let Some((slot, _)) = decoder.take()? {
            return read_poster_slot(&decoder, slot, &index);
        }
    }
    decoder.flush()?;
    let Some((slot, _)) = decoder.take()? else {
        return Err(VideoError::NoFrames);
    };
    read_poster_slot(&decoder, slot, &index)
}

/// Extracts the first decodable frame of an MP4, MKV, or `WebM` file directly as
/// upright PNG bytes and its duration, ready for [`crate::fitted_picture_bytes`].
///
/// # Errors
/// When the file cannot be demuxed, decoded, or PNG-encoded.
pub fn extract_poster_png(path: impl AsRef<Path>) -> Result<(Vec<u8>, Duration), VideoError> {
    let poster = extract_poster(path)?;
    let duration = poster.duration;
    let png = poster.to_png()?;
    Ok((png, duration))
}

fn read_poster_slot(
    decoder: &CpuDecoder,
    slot: usize,
    index: &MediaIndex,
) -> Result<PosterFrame, VideoError> {
    let DecodeBuffers::Shm(buffers) = decoder.buffers() else {
        return Err(VideoError::NoFrames);
    };
    let shm = buffers.get(slot).ok_or(VideoError::NoFrames)?;
    let total = (shm.stride as usize).saturating_mul(shm.height as usize);
    let mut rgba = vec![0u8; total];
    shm.read_into(&mut rgba)?;
    bgrx_to_rgba_in_place(&mut rgba);
    Ok(PosterFrame {
        width: shm.width,
        height: shm.height,
        transform: Transform::from_wire(index.video.orientation.transform_wire())
            .unwrap_or_default(),
        duration: index.duration(),
        rgba,
    })
}

/// Controller for hardware-accelerated MP4, MKV, and `WebM` video playback
/// backed by a [`FrameSink`].
///
/// Frames are pushed directly from a background decode thread into `FrameSink`
/// without rebuilding views; display rotation metadata is applied on the GPU via
/// [`Transform`].
pub struct VideoPlayer {
    sink: FrameSink,
    coded_size: (u32, u32),
    transform: Transform,
    shared: Arc<SharedState>,
    commands: Sender<Command>,
    worker: Option<JoinHandle<()>>,
}

impl VideoPlayer {
    /// Opens an MP4, MKV, or `WebM` file for playback into `sink`, displaying the
    /// first frame paused.
    ///
    /// # Errors
    /// When the file cannot be opened or parsed, or the playback thread fails to start.
    pub fn open(path: impl AsRef<Path>, sink: FrameSink) -> Result<Self, VideoError> {
        Self::open_inner(path.as_ref(), sink, None)
    }

    /// Opens an MP4, MKV, or `WebM` file for playback into `sink` and calls `notify`
    /// when playback position or state changes (e.g. to send a tick message to update
    /// the seek bar).
    ///
    /// # Errors
    /// When the file cannot be opened or parsed, or the playback thread fails to start.
    pub fn open_notifying(
        path: impl AsRef<Path>,
        sink: FrameSink,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, VideoError> {
        Self::open_inner(path.as_ref(), sink, Some(Box::new(notify)))
    }

    fn open_inner(
        path: &Path,
        sink: FrameSink,
        notify: Option<Box<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, VideoError> {
        let (index, file) = MediaIndex::open(path)?;
        if index.video.samples.is_empty() {
            return Err(VideoError::NoFrames);
        }
        let coded_size = (index.video.width, index.video.height);
        let transform =
            Transform::from_wire(index.video.orientation.transform_wire()).unwrap_or_default();
        let duration_ms = u64::try_from(index.duration().as_millis()).unwrap_or(u64::MAX);
        let shared = Arc::new(SharedState {
            playing: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            has_audio: AtomicBool::new(index.audio.is_some()),
            position_ms: AtomicU64::new(0),
            scrub_ms: AtomicU64::new(NO_SCRUB),
            duration_ms: AtomicU64::new(duration_ms),
            error: Mutex::new(None),
            notify,
        });
        let media_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Video")
            .to_owned();
        let pusher = sink.pusher();
        let (commands, rx) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("meridian-video".to_owned())
            .spawn(move || {
                worker::run(index, file, pusher, worker_shared, rx, &media_name);
            })?;
        Ok(Self {
            sink,
            coded_size,
            transform,
            shared,
            commands,
            worker: Some(worker),
        })
    }

    /// Starts or resumes playback.
    pub fn play(&self) {
        let _ = self.commands.send(Command::Play);
    }

    /// Pauses playback at the current frame.
    pub fn pause(&self) {
        let _ = self.commands.send(Command::Pause);
    }

    /// Toggles between playing and paused states.
    pub fn toggle_play(&self) {
        if self.shared.playing.load(Ordering::Acquire) {
            self.pause();
        } else {
            self.play();
        }
    }

    /// Previews a scrub position while dragging the seek bar without seeking the
    /// underlying decoder until [`Self::seek`] is called.
    pub fn scrub(&self, position: Duration) {
        let duration_ms = self.shared.duration_ms.load(Ordering::Acquire);
        let ms = u64::try_from(position.as_millis())
            .unwrap_or(duration_ms)
            .min(duration_ms);
        self.shared.scrub_ms.store(ms, Ordering::Release);
    }

    /// Seeks to `position` (clamped to the video's duration).
    pub fn seek(&self, position: Duration) {
        // Hold the target position in `scrub_ms` until the worker finishes `seek_to`
        // so the seek bar does not snap back to the pre-seek timestamp mid-decode.
        let duration_ms = self.shared.duration_ms.load(Ordering::Acquire);
        let ms = u64::try_from(position.as_millis())
            .unwrap_or(duration_ms)
            .min(duration_ms);
        self.shared.scrub_ms.store(ms, Ordering::Release);
        let _ = self.commands.send(Command::Seek(position));
    }

    /// Mutes or unmutes audio playback.
    pub fn set_muted(&self, muted: bool) {
        let _ = self.commands.send(Command::SetMuted(muted));
    }

    /// Toggles audio mute.
    pub fn toggle_mute(&self) {
        let muted = self.shared.muted.load(Ordering::Acquire);
        self.set_muted(!muted);
    }

    /// Applies a [`VideoEvent`] emitted by [`video_player`] or [`Self::controls`].
    pub fn apply(&self, event: VideoEvent) {
        match event {
            VideoEvent::TogglePlay => self.toggle_play(),
            VideoEvent::Scrub(position) => self.scrub(position),
            VideoEvent::Seek(position) => self.seek(position),
            VideoEvent::ToggleMute => self.toggle_mute(),
        }
    }

    /// Current playback state snapshot.
    pub fn state(&self) -> VideoState {
        let scrub_ms = self.shared.scrub_ms.load(Ordering::Acquire);
        let position_ms = if scrub_ms == NO_SCRUB {
            self.shared.position_ms.load(Ordering::Acquire)
        } else {
            scrub_ms
        };
        VideoState {
            playing: self.shared.playing.load(Ordering::Acquire),
            ended: self.shared.ended.load(Ordering::Acquire),
            muted: self.shared.muted.load(Ordering::Acquire),
            has_audio: self.shared.has_audio.load(Ordering::Acquire),
            position: Duration::from_millis(position_ms),
            duration: Duration::from_millis(self.shared.duration_ms.load(Ordering::Acquire)),
            coded_size: self.coded_size,
            transform: self.transform,
            error: self.shared.error_message(),
        }
    }

    /// The underlying [`FrameSink`] displaying decoded video frames.
    pub fn sink(&self) -> &FrameSink {
        &self.sink
    }

    /// Display rotation parsed from the container metadata.
    pub fn transform(&self) -> Transform {
        self.transform
    }

    /// Video picture surface alone (`FrameFit::Contain` + GPU `tkhd` rotation),
    /// suitable as the stage of a [`crate::Lightbox`].
    #[track_caller]
    pub fn surface<M>(&self) -> View<M> {
        frame_sink_contain(&self.sink)
            .image_transform(self.transform)
            .expand()
    }

    /// Compact floating transport controls (play/pause, elapsed time, seek bar,
    /// total duration, mute toggle), suitable for [`crate::Lightbox::bottom`].
    #[track_caller]
    pub fn controls<M: Clone + 'static>(&self, map: impl Fn(VideoEvent) -> M + 'static) -> View<M> {
        let state = self.state();
        let map = std::rc::Rc::new(map);
        let (play_icon, play_label) = if state.playing {
            ("media-playback-pause-symbolic", tr!("pause"))
        } else if state.ended {
            ("view-refresh-symbolic", tr!("replay"))
        } else {
            ("media-playback-start-symbolic", tr!("play"))
        };
        let play_btn = icon_button(play_icon, play_label)
            .flat()
            .on_glass()
            .on_press(map(VideoEvent::TogglePlay));

        let total_ms = state.duration.as_millis() as f32;
        let fraction = if total_ms > 0.0 {
            (state.position.as_millis() as f32 / total_ms).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let seek_map = std::rc::Rc::clone(&map);
        let seek_duration = state.duration;
        let seek_bar = slider(fraction, move |share, held| {
            let target = Duration::from_secs_f64(seek_duration.as_secs_f64() * f64::from(share));
            if held {
                seek_map(VideoEvent::Scrub(target))
            } else {
                seek_map(VideoEvent::Seek(target))
            }
        })
        .accessible_name(tr!("seek"))
        .expand_width();

        let elapsed = label(format_time(state.position))
            .font(Font::SMALL.tabular())
            .align(Align::Center, Align::Center);
        let total = label(format_time(state.duration))
            .font(Font::SMALL.tabular())
            .align(Align::Center, Align::Center);

        let mute_btn = state.has_audio.then(|| {
            let icon_name = if state.muted {
                "audio-volume-muted-symbolic"
            } else {
                "audio-volume-high-symbolic"
            };
            let mute_label = if state.muted {
                tr!("unmute")
            } else {
                tr!("mute")
            };
            icon_button(icon_name, mute_label)
                .flat()
                .on_glass()
                .on_press(map(VideoEvent::ToggleMute))
        });

        crate::row![play_btn, elapsed, seek_bar, total, ..mute_btn]
            .spacing(10.0)
            .align(Align::Fill, Align::Center)
            .margin(Insets::xy(12.0, 6.0))
            .part(Tier::Menu)
            .radius(14.0)
            .into()
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
        // Detach instead of joining on the UI main loop: the worker may be
        // waiting on main-loop dmabuf release callbacks or PipeWire teardown.
        drop(self.worker.take());
    }
}

/// Complete video player widget combining [`VideoPlayer::surface`] with overlaid
/// floating transport controls and a `Space` shortcut to play/pause.
#[track_caller]
pub fn video_player<M: Clone + 'static>(
    player: &VideoPlayer,
    map: impl Fn(VideoEvent) -> M + 'static,
) -> View<M> {
    let toggle = map(VideoEvent::TogglePlay);
    let controls = player
        .controls(map)
        .align(Align::Fill, Align::End)
        .margin(Insets::all(12.0));
    crate::overlay![player.surface(), controls]
        .expand()
        .shortcut("Space", toggle)
        .into()
}

fn transform_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    transform: Transform,
) -> (u32, u32, Vec<u8>) {
    if transform == Transform::Normal {
        return (width, height, rgba.to_vec());
    }
    let (sw, sh) = (width as usize, height as usize);
    let (dw, dh) = match transform {
        Transform::Normal | Transform::_180 | Transform::Flipped | Transform::Flipped180 => {
            (sw, sh)
        }
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270 => (sh, sw),
    };
    let mut out = vec![0u8; dw * dh * 4];
    for sy in 0..sh {
        for sx in 0..sw {
            let (dx, dy) = match transform {
                Transform::Normal => (sx, sy),
                Transform::_90 => (sh - 1 - sy, sx),
                Transform::_180 => (sw - 1 - sx, sh - 1 - sy),
                Transform::_270 => (sy, sw - 1 - sx),
                Transform::Flipped => (sw - 1 - sx, sy),
                Transform::Flipped90 => (sy, sx),
                Transform::Flipped180 => (sx, sh - 1 - sy),
                Transform::Flipped270 => (sh - 1 - sy, sw - 1 - sx),
            };
            let src = (sy * sw + sx) * 4;
            let dst = (dy * dw + dx) * 4;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    (dw as u32, dh as u32, out)
}

fn format_time(duration: Duration) -> String {
    let total_secs = duration.as_secs();
    let hours = total_secs / 3600;
    let minutes = (total_secs % 3600) / 60;
    let seconds = total_secs % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_time_handles_minutes_and_hours() {
        assert_eq!(format_time(Duration::from_secs(0)), "0:00");
        assert_eq!(format_time(Duration::from_secs(65)), "1:05");
        assert_eq!(format_time(Duration::from_secs(3661)), "1:01:01");
    }

    #[test]
    fn bgrx_swizzle_produces_opaque_rgba() {
        let mut pixels = [0x10u8, 0x20, 0x30, 0x00, 0xaa, 0xbb, 0xcc, 0x05];
        bgrx_to_rgba_in_place(&mut pixels);
        assert_eq!(pixels, [0x30, 0x20, 0x10, 0xff, 0xcc, 0xbb, 0xaa, 0xff]);
    }

    #[test]
    fn opaque_alpha_preserves_bgrx_order_for_wl_shm_argb8888() {
        let mut pixels = [0x10u8, 0x20, 0x30, 0x00, 0xaa, 0xbb, 0xcc, 0x05];
        worker::set_opaque_alpha_in_place(&mut pixels);
        assert_eq!(pixels, [0x10, 0x20, 0x30, 0xff, 0xaa, 0xbb, 0xcc, 0xff]);
    }

    #[test]
    fn extract_poster_errors_cleanly_on_missing_file() {
        let err = extract_poster("/nonexistent/meridian-video-test.mp4");
        assert!(matches!(err, Err(VideoError::Media(MediaError::Io(_)))));
    }

    #[test]
    fn poster_to_png_applies_transform_and_produces_readable_dimensions() {
        // 4x2 landscape frame rotated 90 degrees -> upright 2x4 PNG.
        let mut rgba = vec![0u8; 4 * 2 * 4];
        rgba[0..4].copy_from_slice(&[255, 0, 0, 255]);
        let poster = PosterFrame {
            width: 4,
            height: 2,
            transform: Transform::_90,
            duration: Duration::from_secs(5),
            rgba,
        };
        let png_bytes = poster.to_png().expect("png encoded");
        assert_eq!(meridian_picture::dimensions(&png_bytes), Some((2, 4)));
    }

    #[test]
    fn shared_state_tracks_error_ended_and_scrub() {
        let notified = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&notified);
        let shared = SharedState {
            playing: AtomicBool::new(true),
            ended: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            has_audio: AtomicBool::new(false),
            position_ms: AtomicU64::new(1000),
            scrub_ms: AtomicU64::new(NO_SCRUB),
            duration_ms: AtomicU64::new(5000),
            error: Mutex::new(None),
            notify: Some(Box::new(move || flag.store(true, Ordering::Release))),
        };
        shared.set_error("decoder failed".to_owned());
        assert!(!shared.playing.load(Ordering::Acquire));
        assert!(shared.has_error());
        assert_eq!(shared.error_message().as_deref(), Some("decoder failed"));
        assert!(notified.load(Ordering::Acquire));
        shared.clear_error();
        assert!(!shared.has_error());
    }
}
