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
    time::{Duration, Instant},
};

use meridian_canvas::Transform;
use meridian_style::Tier;
use meridian_text::Font;
use meridian_video::{
    container::{MediaError, MediaIndex},
    decode::{DecodeBuffers, DecodeError, Decoder, Fed, cpu::CpuDecoder},
};
pub use meridian_video::{
    decode::VideoCodec,
    live::{
        DecodedFrame, EncodedFrame, LiveCodecError, LiveEncoderConfig, LiveVideoDecoder,
        LiveVideoEncoder, supported_live_encoders,
    },
    vpx::available as vpx_available,
};
use rustix::event::{PollFd, PollFlags, poll};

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

/// Maximum time spent waiting for an asynchronous hardware decoder (V4L2 M2M)
/// to produce the first frame during [`extract_poster`].
const POSTER_HARDWARE_DEADLINE: Duration = Duration::from_secs(2);

/// Extracts the first decodable frame of an MP4, MKV, or `WebM` file as RGBA8
/// pixels along with its display [`Transform`] and duration.
///
/// Decodes on the CPU first (`libavcodec` / `openh264` / `libde265` / `libvpx` /
/// `dav1d`), falling back to hardware decode (V4L2 M2M or Vulkan Video) when
/// software decode is unavailable or rejects a profile (such as High-profile
/// H.264 on OpenH264-only systems).
///
/// # Errors
/// When the file cannot be demuxed or decoded by any available decoder.
pub fn extract_poster(path: impl AsRef<Path>) -> Result<PosterFrame, VideoError> {
    let (index, mut file) = MediaIndex::open(path)?;
    if index.video.samples.is_empty() {
        return Err(VideoError::NoFrames);
    }
    let size = (index.video.width, index.video.height);
    let cpu_err = match CpuDecoder::open(index.video.codec, size) {
        Ok(mut decoder) => match decode_first_poster(&mut decoder, &index, &mut file) {
            Ok(poster) => return Ok(poster),
            Err(err) => err,
        },
        Err(err) => VideoError::Decode(err),
    };
    if let Some(nal_codec) = index.video.codec.as_nal_codec() {
        let largest = index.video.largest_packet_bytes();
        if let Ok(mut v4l2) = meridian_video::decode::v4l2::V4l2::open(nal_codec, size, largest)
            && let Ok(poster) = decode_first_poster(&mut v4l2, &index, &mut file)
        {
            return Ok(poster);
        }
        let mut first_packet = Vec::new();
        index.read_video_packet(&mut file, 0, true, &mut first_packet)?;
        if let Some(mut vulkan) = worker::open_vulkan_decoder(
            nal_codec,
            &first_packet,
            largest,
            meridian_video::video_decode::Output::Rgb,
        ) && let Ok(poster) = decode_first_vulkan_poster(&mut vulkan, &index, &mut file)
        {
            return Ok(poster);
        }
    }
    Err(cpu_err)
}

fn decode_first_vulkan_poster(
    decoder: &mut meridian_video::video_decode::VideoDecoder,
    index: &MediaIndex,
    file: &mut std::fs::File,
) -> Result<PosterFrame, VideoError> {
    let mut packet = Vec::new();
    let max_probe = index.video.samples.len().min(16);
    let mut ready_slot = None;
    for sample_idx in 0..max_probe {
        let include_sets = sample_idx == 0 || index.video.samples[sample_idx].keyframe;
        index.read_video_packet(file, sample_idx, include_sets, &mut packet)?;
        let _ = decoder.feed(sample_idx as u64, &packet)?;
        if let Some((slot, _)) = decoder.take() {
            ready_slot = Some(slot);
            break;
        }
    }
    if ready_slot.is_none() {
        decoder.flush();
        ready_slot = decoder.take().map(|(slot, _)| slot);
    }
    let slot = ready_slot.ok_or(VideoError::NoFrames)?;
    let planes = decoder.buffers().get(slot).ok_or(VideoError::NoFrames)?;
    let width = planes.width;
    let height = planes.height;
    let stride = planes.planes.first().ok_or(VideoError::NoFrames)?.2 as usize;
    let raw = decoder
        .read_back_slot(slot)
        .map_err(meridian_video::decode::DecodeError::Gpu)?;
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or(VideoError::NoFrames)?;
    let required_src = stride
        .checked_mul(height as usize)
        .ok_or(VideoError::NoFrames)?;
    if stride < row_bytes || raw.len() < required_src {
        return Err(VideoError::NoFrames);
    }
    let total_dst = row_bytes
        .checked_mul(height as usize)
        .ok_or(VideoError::NoFrames)?;
    let mut rgba = vec![0u8; total_dst];
    for row in 0..(height as usize) {
        let src = &raw[row * stride..row * stride + row_bytes];
        let dst = &mut rgba[row * row_bytes..(row + 1) * row_bytes];
        dst.copy_from_slice(src);
    }
    bgrx_to_rgba_in_place(&mut rgba);
    Ok(PosterFrame {
        width,
        height,
        transform: Transform::from_wire(index.video.orientation.transform_wire())
            .unwrap_or_default(),
        duration: index.duration(),
        rgba,
    })
}

fn poll_decoder_until(decoder: &dyn Decoder, deadline: Instant) -> bool {
    let Some(fd) = decoder.ready_on() else {
        return false;
    };
    let events = decoder.ready_for() | PollFlags::ERR;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        let timeout = rustix::time::Timespec {
            tv_sec: i64::try_from(remaining.as_secs()).unwrap_or(0),
            tv_nsec: i64::from(remaining.subsec_nanos()),
        };
        let mut pfd = [PollFd::new(&fd, events)];
        match poll(&mut pfd, Some(&timeout)) {
            Ok(ready) if ready > 0 => return true,
            Ok(_) | Err(rustix::io::Errno::INTR) => {}
            Err(err) => {
                tracing::debug!(%err, "polling video decoder failed");
                return false;
            }
        }
    }
    false
}

fn decode_first_poster(
    decoder: &mut dyn Decoder,
    index: &MediaIndex,
    file: &mut std::fs::File,
) -> Result<PosterFrame, VideoError> {
    let deadline = Instant::now() + POSTER_HARDWARE_DEADLINE;
    let mut packet = Vec::new();
    let max_probe = index.video.samples.len().min(16);
    let mut sample_idx = 0usize;
    while sample_idx < max_probe {
        let include_sets = sample_idx == 0 || index.video.samples[sample_idx].keyframe;
        index.read_video_packet(file, sample_idx, include_sets, &mut packet)?;
        match decoder.feed(sample_idx as u64, &packet)? {
            Fed::Accepted | Fed::Skipped => {
                sample_idx += 1;
            }
            Fed::Full => {
                if !poll_decoder_until(decoder, deadline) {
                    break;
                }
            }
        }
        if let Some((slot, _)) = decoder.take()? {
            return read_poster_slot(decoder, slot, index);
        }
    }
    decoder.flush()?;
    loop {
        if let Some((slot, _)) = decoder.take()? {
            return read_poster_slot(decoder, slot, index);
        }
        if decoder.ready_on().is_none() || Instant::now() >= deadline {
            return Err(VideoError::NoFrames);
        }
        poll_decoder_until(decoder, deadline);
    }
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
    decoder: &dyn Decoder,
    slot: usize,
    index: &MediaIndex,
) -> Result<PosterFrame, VideoError> {
    let transform =
        Transform::from_wire(index.video.orientation.transform_wire()).unwrap_or_default();
    let duration = index.duration();
    match decoder.buffers() {
        DecodeBuffers::Shm(buffers) => {
            let shm = buffers.get(slot).ok_or(VideoError::NoFrames)?;
            let total = (shm.stride as usize).saturating_mul(shm.height as usize);
            let mut rgba = vec![0u8; total];
            shm.read_into(&mut rgba)?;
            bgrx_to_rgba_in_place(&mut rgba);
            Ok(PosterFrame {
                width: shm.width,
                height: shm.height,
                transform,
                duration,
                rgba,
            })
        }
        DecodeBuffers::Dmabuf(buffers) => {
            let planes = buffers.get(slot).ok_or(VideoError::NoFrames)?;
            read_dmabuf_poster(planes, transform, duration)
        }
    }
}

fn read_dmabuf_poster(
    planes: &meridian_video::gpu::Planes,
    transform: Transform,
    duration: Duration,
) -> Result<PosterFrame, VideoError> {
    let mut cam_planes = Vec::with_capacity(planes.planes.len());
    for (fd, offset, stride) in &planes.planes {
        cam_planes.push(crate::camera::CameraPlane {
            fd: fd.try_clone()?,
            offset: *offset,
            stride: *stride,
        });
    }
    let frame = crate::camera::CameraFrame {
        width: planes.width,
        height: planes.height,
        pts_ns: 0,
        data: crate::camera::CameraFrameData::Dmabuf {
            fourcc: planes.fourcc,
            modifier: planes.modifier,
            planes: cam_planes,
            color_matrix: if planes.height >= 720 {
                crate::camera::CameraColorMatrix::Bt709
            } else {
                crate::camera::CameraColorMatrix::Bt601
            },
            full_range: false,
        },
        release: None,
    };
    let Some(pixels) = frame.read_linear_pixels()? else {
        return Err(VideoError::NoFrames);
    };
    let Some((_, mut rgba)) = crate::camera::camera_pixels_to_argb8888_with_color(
        pixels.format,
        planes.width,
        planes.height,
        pixels.stride,
        pixels.color_matrix,
        pixels.full_range,
        &pixels.bytes,
    ) else {
        return Err(VideoError::NoFrames);
    };
    bgrx_to_rgba_in_place(&mut rgba);
    Ok(PosterFrame {
        width: planes.width,
        height: planes.height,
        transform,
        duration,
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

    #[test]
    fn read_poster_slot_reads_linear_dmabuf_nv12() {
        use meridian_video::{
            container::MediaVideoTrack, gpu::Planes, mp4::Orientation, nal::ParameterSets,
        };
        use rustix::fs::{MemfdFlags, memfd_create};
        use std::{io::Write, os::fd::OwnedFd};

        struct StubDmabufDecoder(Vec<Planes>);
        impl Decoder for StubDmabufDecoder {
            fn ready_on(&self) -> Option<std::os::fd::BorrowedFd<'_>> {
                None
            }
            fn ready_for(&self) -> PollFlags {
                PollFlags::empty()
            }
            fn feed(&mut self, _: u64, _: &[u8]) -> Result<Fed, DecodeError> {
                Ok(Fed::Accepted)
            }
            fn buffers(&self) -> DecodeBuffers<'_> {
                DecodeBuffers::Dmabuf(&self.0)
            }
            fn take(&mut self) -> Result<Option<(usize, u64)>, DecodeError> {
                Ok(Some((0, 0)))
            }
            fn give_back(&mut self, _: usize) -> Result<(), DecodeError> {
                Ok(())
            }
            fn flush(&mut self) -> Result<(), DecodeError> {
                Ok(())
            }
        }

        // 4x2 neutral gray limited-range NV12 in a memfd-backed DMABUF plane.
        let mut nv12 = vec![126u8; 4 * 2];
        nv12.extend(std::iter::repeat_n(128u8, 4));
        let fd = memfd_create("poster-nv12-test", MemfdFlags::CLOEXEC).expect("memfd");
        let mut file = std::fs::File::from(fd);
        file.write_all(&nv12).expect("write");
        let decoder = StubDmabufDecoder(vec![Planes {
            fourcc: crate::camera::CameraPixelFormat::Nv12.drm_fourcc(),
            modifier: 0,
            width: 4,
            height: 2,
            planes: vec![(OwnedFd::from(file), 0, 4)],
        }]);
        let index = MediaIndex {
            video: MediaVideoTrack {
                codec: VideoCodec::H264,
                width: 4,
                height: 2,
                orientation: Orientation::Normal,
                nal_length_size: 4,
                parameter_sets: ParameterSets::default(),
                parameter_sets_annex_b: Vec::new(),
                duration: Duration::from_secs(3),
                samples: Vec::new(),
            },
            audio: None,
        };
        let poster = read_poster_slot(&decoder, 0, &index).expect("dmabuf poster");
        assert_eq!((poster.width, poster.height), (4, 2));
        assert_eq!(poster.duration, Duration::from_secs(3));
        assert_eq!(poster.rgba.len(), 4 * 2 * 4);
        assert_eq!(poster.rgba[3], 0xff);
        assert!((120..=136).contains(&poster.rgba[0]));
    }

    #[test]
    fn poll_decoder_until_waits_past_single_slice_for_async_readiness() {
        use std::{
            io::Write,
            os::{
                fd::{AsFd, BorrowedFd},
                unix::net::UnixStream,
            },
        };

        struct SocketDecoder(UnixStream);
        impl Decoder for SocketDecoder {
            fn ready_on(&self) -> Option<BorrowedFd<'_>> {
                Some(self.0.as_fd())
            }
            fn ready_for(&self) -> PollFlags {
                PollFlags::IN
            }
            fn feed(&mut self, _: u64, _: &[u8]) -> Result<Fed, DecodeError> {
                Ok(Fed::Full)
            }
            fn buffers(&self) -> DecodeBuffers<'_> {
                DecodeBuffers::Dmabuf(&[])
            }
            fn take(&mut self) -> Result<Option<(usize, u64)>, DecodeError> {
                Ok(None)
            }
            fn give_back(&mut self, _: usize) -> Result<(), DecodeError> {
                Ok(())
            }
            fn flush(&mut self) -> Result<(), DecodeError> {
                Ok(())
            }
        }

        let (reader, mut writer) = UnixStream::pair().expect("socket pair");
        let decoder = SocketDecoder(reader);
        let signaler = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            writer.write_all(&[1]).expect("signal decoder fd");
        });
        let ready = poll_decoder_until(&decoder, Instant::now() + Duration::from_millis(400));
        signaler.join().expect("signaler");
        assert!(
            ready,
            "poll_decoder_until must keep waiting past 50 ms until the deadline"
        );

        let (idle_reader, _idle_writer) = UnixStream::pair().expect("idle socket pair");
        let idle = SocketDecoder(idle_reader);
        assert!(
            !poll_decoder_until(&idle, Instant::now() + Duration::from_millis(30)),
            "poll_decoder_until must return false once the deadline expires"
        );
    }
}
