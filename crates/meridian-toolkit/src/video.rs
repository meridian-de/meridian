//! Hardware-accelerated video player widget, first-frame poster extraction
//! (MP4 and WebM/MKV: H.264 / H.265 / VP8 / VP9 / AV1 + AAC / Opus / Vorbis),
//! and realtime video codec handles for calls.
//!
//! Requires the `video` Cargo feature.
//!
//! ```no_run
//! use meridian_toolkit::video::{VideoPlayer, video_player};
//!
//! fn player_view(player: &VideoPlayer) -> meridian_toolkit::View<()> {
//!     video_player(player, |_| ())
//! }
//! ```

mod worker;

use std::{
    any::Any,
    cell::RefCell,
    fmt,
    hash::{Hash, Hasher},
    io,
    path::Path,
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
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
    container::MediaIndex,
    decode::{DecodeBuffers, Decoder, Fed, cpu::CpuDecoder},
};
pub use meridian_video::{
    container::VideoCodec,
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
    error::ArcError,
    i18n::tr,
    sender::Sender as AppSender,
    subscription::Subscription,
    view::{
        Align, Insets, Widget, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial,
        frame_sink_contain, label,
    },
};

use self::worker::{Command, ScrubState, SharedState, bgrx_to_rgba_in_place};

/// Why opening, decoding, or encoding a video frame failed.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum VideoError {
    #[error("video container error: {0}")]
    Media(#[source] ArcError),
    #[error("video decode error: {0}")]
    Decode(#[source] ArcError),
    #[error("video I/O error: {0}")]
    Io(#[source] Arc<io::Error>),
    #[error("PNG encoding failed: {0}")]
    Png(#[source] ArcError),
    #[error("video track produced no decoded frame")]
    NoFrames,
    #[error("invalid video frame dimensions {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("timed out waiting for video decoder to produce a frame")]
    Timeout,
    #[error("video decoder produced an unsupported pixel format")]
    UnsupportedPixelFormat,
}

impl From<io::Error> for VideoError {
    fn from(error: io::Error) -> Self {
        Self::Io(Arc::new(error))
    }
}

/// User actions emitted by [`video_player`] and [`VideoPlayer::controls`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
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
#[non_exhaustive]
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
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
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
        let invalid = || VideoError::InvalidDimensions {
            width: self.width,
            height: self.height,
        };
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(invalid)?;
        if self.width == 0 || self.height == 0 || self.rgba.len() < expected {
            return Err(invalid());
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
            .map_err(|err| VideoError::Png(ArcError::new(err)))?;
        writer
            .write_image_data(&pixels)
            .map_err(|err| VideoError::Png(ArcError::new(err)))?;
        writer
            .finish()
            .map_err(|err| VideoError::Png(ArcError::new(err)))?;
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
/// Performs synchronous disk I/O and decoding (up to 2 seconds when waiting on
/// a hardware decoder); call from a background thread or [`crate::Sender::spawn`].
///
/// # Errors
/// When the file cannot be demuxed or decoded by any available decoder.
pub fn extract_poster(path: impl AsRef<Path>) -> Result<PosterFrame, VideoError> {
    let (index, mut file) =
        MediaIndex::open(path).map_err(|err| VideoError::Media(ArcError::new(err)))?;
    if index.video.samples.is_empty() {
        return Err(VideoError::NoFrames);
    }
    let size = (index.video.width, index.video.height);
    let cpu_err = match CpuDecoder::open(index.video.codec, size) {
        Ok(mut decoder) => match decode_first_poster(&mut decoder, &index, &mut file) {
            Ok(poster) => return Ok(poster),
            Err(err) => err,
        },
        Err(err) => VideoError::Decode(ArcError::new(err)),
    };
    if let Some(nal_codec) = index.video.codec.as_nal_codec() {
        let largest = index.video.largest_packet_bytes();
        if let Ok(mut v4l2) = meridian_video::decode::v4l2::V4l2::open(nal_codec, size, largest)
            && let Ok(poster) = decode_first_poster(&mut v4l2, &index, &mut file)
        {
            return Ok(poster);
        }
        let mut first_packet = Vec::new();
        index
            .read_video_packet(&mut file, 0, true, &mut first_packet)
            .map_err(|err| VideoError::Media(ArcError::new(err)))?;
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
        index
            .read_video_packet(file, sample_idx, include_sets, &mut packet)
            .map_err(|err| VideoError::Media(ArcError::new(err)))?;
        let _ = decoder
            .feed(sample_idx as u64, &packet)
            .map_err(|err| VideoError::Decode(ArcError::new(err)))?;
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
    let invalid = || VideoError::InvalidDimensions { width, height };
    let stride = planes.planes.first().ok_or_else(invalid)?.2 as usize;
    let raw = decoder.read_back_slot(slot).map_err(|err| {
        VideoError::Decode(ArcError::new(meridian_video::decode::DecodeError::Gpu(err)))
    })?;
    let row_bytes = (width as usize).checked_mul(4).ok_or_else(invalid)?;
    let required_src = stride.checked_mul(height as usize).ok_or_else(invalid)?;
    if stride < row_bytes || raw.len() < required_src {
        return Err(invalid());
    }
    let total_dst = row_bytes.checked_mul(height as usize).ok_or_else(invalid)?;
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
        index
            .read_video_packet(file, sample_idx, include_sets, &mut packet)
            .map_err(|err| VideoError::Media(ArcError::new(err)))?;
        match decoder
            .feed(sample_idx as u64, &packet)
            .map_err(|err| VideoError::Decode(ArcError::new(err)))?
        {
            Fed::Accepted | Fed::Skipped => {
                sample_idx += 1;
            }
            Fed::Full => {
                if !poll_decoder_until(decoder, deadline) {
                    break;
                }
            }
        }
        if let Some((slot, _)) = decoder
            .take()
            .map_err(|err| VideoError::Decode(ArcError::new(err)))?
        {
            return read_poster_slot(decoder, slot, index);
        }
    }
    decoder
        .flush()
        .map_err(|err| VideoError::Decode(ArcError::new(err)))?;
    loop {
        if let Some((slot, _)) = decoder
            .take()
            .map_err(|err| VideoError::Decode(ArcError::new(err)))?
        {
            return read_poster_slot(decoder, slot, index);
        }
        if decoder.ready_on().is_none() {
            return Err(VideoError::NoFrames);
        }
        if Instant::now() >= deadline {
            return Err(VideoError::Timeout);
        }
        poll_decoder_until(decoder, deadline);
    }
}

/// Extracts the first decodable frame of an MP4, MKV, or `WebM` file directly as
/// upright PNG bytes and its duration, ready for [`crate::fitted_picture_bytes`].
///
/// Performs synchronous disk I/O and decoding; call from a background thread or
/// [`crate::Sender::spawn`].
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
        return Err(VideoError::UnsupportedPixelFormat);
    };
    let Some((_, mut rgba)) = crate::camera::pixels_to_argb8888_with_color(
        pixels.format,
        planes.width,
        planes.height,
        pixels.stride,
        pixels.color_matrix,
        pixels.full_range,
        &pixels.bytes,
    ) else {
        return Err(VideoError::UnsupportedPixelFormat);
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
/// [`Transform`]. Clones share the same underlying playback worker.
#[derive(Clone)]
pub struct VideoPlayer(Rc<VideoPlayerInner>);

struct VideoPlayerInner {
    sink: FrameSink,
    coded_size: (u32, u32),
    transform: Transform,
    shared: Arc<SharedState>,
    commands: Sender<Command>,
    worker: RefCell<Option<JoinHandle<()>>>,
}

impl PartialEq for VideoPlayer {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for VideoPlayer {}

impl Hash for VideoPlayer {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Rc::as_ptr(&self.0).hash(state);
    }
}

impl fmt::Debug for VideoPlayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VideoPlayer")
            .field("coded_size", &self.0.coded_size)
            .field("transform", &self.0.transform)
            .finish()
    }
}

impl VideoPlayer {
    /// Opens an MP4, MKV, or `WebM` file for playback into `sink`, displaying the
    /// first frame paused.
    ///
    /// Reads container headers synchronously; prefer [`Self::open_async`] when
    /// opening files directly on the UI thread.
    ///
    /// # Errors
    /// When the file cannot be opened or parsed, or the playback thread fails to start.
    pub fn open(path: impl AsRef<Path>, sink: FrameSink) -> Result<Self, VideoError> {
        Self::open_inner(path.as_ref(), sink, None)
    }

    /// Opens an MP4, MKV, or `WebM` file for playback into `sink` without
    /// blocking the UI thread while parsing container headers.
    ///
    /// # Errors
    /// When the file cannot be opened or parsed, or the playback thread fails to start.
    pub async fn open_async(path: impl AsRef<Path>, sink: FrameSink) -> Result<Self, VideoError> {
        let path = path.as_ref().to_path_buf();
        let media_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Video")
            .to_owned();
        let (index, file) = meridian_loop::off_thread(move || MediaIndex::open(&path))
            .await
            .map_err(|_| {
                VideoError::Io(Arc::new(io::Error::other(
                    "video index loader thread panicked",
                )))
            })?
            .map_err(|err| VideoError::Media(ArcError::new(err)))?;
        Self::from_index(index, file, &media_name, sink, None)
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
        let (index, file) =
            MediaIndex::open(path).map_err(|err| VideoError::Media(ArcError::new(err)))?;
        let media_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Video")
            .to_owned();
        Self::from_index(index, file, &media_name, sink, notify)
    }

    fn from_index(
        index: MediaIndex,
        file: std::fs::File,
        media_name: &str,
        sink: FrameSink,
        notify: Option<Box<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, VideoError> {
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
            has_audio: AtomicBool::new(!index.audio.is_empty()),
            position_ms: AtomicU64::new(0),
            scrub: Mutex::new(ScrubState::default()),
            duration_ms: AtomicU64::new(duration_ms),
            error: Mutex::new(None),
            notify,
            watchers: Mutex::new(Vec::new()),
        });
        let media_name = media_name.to_owned();
        let pusher = sink.pusher();
        let (commands, rx) = mpsc::channel();
        let worker_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("meridian-video".to_owned())
            .spawn(move || {
                worker::run(index, file, pusher, worker_shared, rx, &media_name);
            })?;
        Ok(Self(Rc::new(VideoPlayerInner {
            sink,
            coded_size,
            transform,
            shared,
            commands,
            worker: RefCell::new(Some(worker)),
        })))
    }

    /// Starts or resumes playback.
    pub fn play(&self) {
        let _ = self.0.commands.send(Command::Play);
    }

    /// Pauses playback at the current frame.
    pub fn pause(&self) {
        let _ = self.0.commands.send(Command::Pause);
    }

    /// Stops playback immediately and asks the decode worker thread to exit.
    pub fn stop(&self) {
        let _ = self.0.commands.send(Command::Stop);
    }

    /// Toggles between playing and paused states.
    pub fn toggle_play(&self) {
        if self.0.shared.playing.load(Ordering::Acquire) {
            self.pause();
        } else {
            self.play();
        }
    }

    /// Previews a scrub position while dragging the seek bar without seeking the
    /// underlying decoder until [`Self::seek`] is called.
    pub fn scrub(&self, position: Duration) {
        let _ = self.0.shared.set_scrub(position);
    }

    /// Seeks to `position` (clamped to the video's duration).
    pub fn seek(&self, position: Duration) {
        // Hold the target position in `scrub` until the worker finishes `seek_to`
        // so the seek bar does not snap back to the pre-seek timestamp mid-decode.
        let generation = self.0.shared.set_scrub(position);
        let _ = self.0.commands.send(Command::Seek(position, generation));
    }

    /// Mutes or unmutes audio playback.
    pub fn set_muted(&self, muted: bool) {
        let _ = self.0.commands.send(Command::SetMuted(muted));
    }

    /// Toggles audio mute.
    pub fn toggle_mute(&self) {
        let muted = self.0.shared.muted.load(Ordering::Acquire);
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

    /// Subscribes to playback state snapshots whenever position, play/pause,
    /// end-of-stream, or error state changes.
    pub fn updates(&self) -> Subscription<VideoState> {
        Subscription::new(self.clone(), watch_updates)
    }

    /// Current playback state snapshot.
    pub fn state(&self) -> VideoState {
        let position_ms = self
            .0
            .shared
            .scrub_position_ms()
            .unwrap_or_else(|| self.0.shared.position_ms.load(Ordering::Acquire));
        VideoState {
            playing: self.0.shared.playing.load(Ordering::Acquire),
            ended: self.0.shared.ended.load(Ordering::Acquire),
            muted: self.0.shared.muted.load(Ordering::Acquire),
            has_audio: self.0.shared.has_audio.load(Ordering::Acquire),
            position: Duration::from_millis(position_ms),
            duration: Duration::from_millis(self.0.shared.duration_ms.load(Ordering::Acquire)),
            coded_size: self.0.coded_size,
            transform: self.0.transform,
            error: self.0.shared.error_message(),
        }
    }

    /// The underlying [`FrameSink`] displaying decoded video frames.
    pub fn sink(&self) -> &FrameSink {
        &self.0.sink
    }

    /// Display rotation parsed from the container metadata.
    pub fn transform(&self) -> Transform {
        self.0.transform
    }

    /// Video picture surface alone (`FrameFit::Contain` + GPU `tkhd` rotation),
    /// suitable as the stage of a [`crate::Lightbox`].
    #[track_caller]
    pub fn surface<M>(&self) -> View<M> {
        frame_sink_contain(&self.0.sink)
            .image_transform(self.0.transform)
            .expand()
    }

    /// Compact floating transport controls (play/pause, elapsed time, seek bar,
    /// total duration, mute toggle), suitable for [`crate::Lightbox::bottom`].
    #[track_caller]
    pub fn controls<M: Clone + 'static>(&self, map: impl Fn(VideoEvent) -> M + 'static) -> View<M> {
        controls_view(&self.state(), map)
    }
}

const SEEK_BAR_MIN_WIDTH: f32 = 120.0;

#[track_caller]
fn controls_view<M: Clone + 'static>(
    state: &VideoState,
    map: impl Fn(VideoEvent) -> M + 'static,
) -> View<M> {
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
        .on_press(map(VideoEvent::TogglePlay))
        .key("play");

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
    .min_width(SEEK_BAR_MIN_WIDTH)
    .expand_width();

    let elapsed = label(format_time(state.position))
        .font(Font::SMALL.tabular())
        .align(Align::Center, Align::Center)
        .key("elapsed");
    let total = label(format_time(state.duration))
        .font(Font::SMALL.tabular())
        .align(Align::Center, Align::Center)
        .key("duration");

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
            .key("mute")
    });

    let controls = crate::row![play_btn, elapsed, seek_bar, total, ..mute_btn]
        .spacing(10.0)
        .align(Align::Fill, Align::Center)
        .margin(Insets::xy(12.0, 6.0));
    crate::overlay![controls]
        .part(Tier::Menu)
        .radius(14.0)
        .input_region()
        .into()
}

impl Drop for VideoPlayerInner {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
        // Detach instead of joining on the UI main loop: the worker may be
        // waiting on main-loop dmabuf release callbacks or PipeWire teardown.
        drop(self.worker.borrow_mut().take());
    }
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "Subscription::new requires an Option<Box<dyn Any>> starter"
)]
fn watch_updates(player: VideoPlayer, sender: AppSender<VideoState>) -> Option<Box<dyn Any>> {
    let (tx, rx) = async_channel::bounded::<()>(1);
    player
        .0
        .shared
        .watchers
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(tx);
    let task = meridian_loop::Task::start(async move {
        while rx.recv().await.is_ok() {
            sender.send(player.state());
        }
    });
    Some(Box::new(task))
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
        assert!(matches!(err, Err(VideoError::Media(_))));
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
            scrub: Mutex::new(ScrubState::default()),
            duration_ms: AtomicU64::new(5000),
            error: Mutex::new(None),
            notify: Some(Box::new(move || flag.store(true, Ordering::Release))),
            watchers: Mutex::new(Vec::new()),
        };
        shared.set_error("decoder failed".to_owned());
        assert!(!shared.playing.load(Ordering::Acquire));
        assert!(shared.has_error());
        assert_eq!(shared.error_message().as_deref(), Some("decoder failed"));
        assert!(notified.load(Ordering::Acquire));
        shared.clear_error();
        assert!(!shared.has_error());
        let first_gen = shared.set_scrub(Duration::from_millis(1200));
        let second_gen = shared.set_scrub(Duration::from_secs(9));
        assert_eq!(shared.scrub_position_ms(), Some(5000));
        shared.clear_scrub_if(first_gen);
        assert_eq!(shared.scrub_position_ms(), Some(5000));
        shared.clear_scrub_if(second_gen);
        assert_eq!(shared.scrub_position_ms(), None);
    }

    #[test]
    fn read_poster_slot_reads_linear_dmabuf_nv12() {
        use meridian_video::{
            container::MediaVideoTrack, decode::DecodeError, gpu::Planes, mp4::Orientation,
            nal::ParameterSets,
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
            audio: Vec::new(),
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
        use meridian_video::decode::DecodeError;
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

    fn keyed_node<M>(
        node: &crate::tree::Node<M>,
        key: crate::view::Key,
    ) -> Option<&crate::tree::Node<M>> {
        if node.key == Some(key) {
            return Some(node);
        }
        node.children
            .iter()
            .find_map(|child| keyed_node(child, key))
    }

    fn bounds_of<M>(root: &crate::tree::Node<M>, name: &'static str) -> (f32, f32, f32, f32) {
        let id = keyed_node(root, crate::view::Key::of(name))
            .and_then(crate::input::id_of)
            .expect("keyed node");
        let (node, frame) =
            crate::input::find(root, id, crate::input::Frame::SURFACE).expect("framed node");
        (frame.x, frame.y, node.place.width, node.place.height)
    }

    fn click_node<M: Clone>(
        fingers: &mut crate::input::Fingers,
        root: &mut crate::tree::Node<M>,
        (x, y): (f32, f32),
    ) -> Vec<M> {
        let now = Instant::now();
        let mut told = Vec::new();
        for input in [
            crate::seat::Input::Down {
                by: crate::Finger::Pointer,
                x,
                y,
                keys: crate::view::Modifiers::default(),
            },
            crate::seat::Input::Up {
                by: crate::Finger::Pointer,
            },
        ] {
            fingers.take(root, &input, now, now, &mut told, &mut Vec::new());
        }
        told
    }

    #[test]
    fn video_controls_pad_trailing_duration_and_absorb_presses_in_lightbox() {
        use meridian_style::{Choices, Style};

        use crate::{Widget, WidgetLayout, empty, input::Fingers, lightbox};

        #[derive(Debug, Clone, PartialEq, Eq)]
        enum Msg {
            Close,
            Video(VideoEvent),
        }

        let style = Style::new(Choices::default());
        for has_audio in [false, true] {
            let state = VideoState {
                playing: false,
                ended: false,
                muted: false,
                has_audio,
                position: Duration::from_secs(0),
                duration: Duration::from_secs(4),
                coded_size: (640, 360),
                transform: Transform::Normal,
                error: None,
            };
            let controls = controls_view(&state, Msg::Video)
                .clamp(440.0, 440.0)
                .align(Align::Fill, Align::End)
                .margin(Insets::xy(16.0, 16.0))
                .key("controls");
            let view: View<Msg> = lightbox(
                empty()
                    .min_size(120.0, 80.0)
                    .align(Align::Center, Align::Center),
                Msg::Close,
            )
            .bottom(controls)
            .into();
            let mut root = crate::draw::drawn(view.styled_in(&style), 600.0, 400.0);

            let (pill_x, _, pill_w, _) = bounds_of(&root, "controls");
            let (play_x, play_y, play_w, play_h) = bounds_of(&root, "play");
            let trailing_key = if has_audio { "mute" } else { "duration" };
            let (end_x, end_y, end_w, end_h) = bounds_of(&root, trailing_key);
            let left_inset = play_x - pill_x;
            let right_inset = (pill_x + pill_w) - (end_x + end_w);
            assert!(
                left_inset >= 11.5 && (left_inset - right_inset).abs() < 0.5,
                "has_audio={has_audio}: expected symmetric controls pill padding >= 12px, got left={left_inset} right={right_inset}"
            );

            let mut fingers = Fingers::default();
            let (dur_x, dur_y, dur_w, dur_h) = bounds_of(&root, "duration");
            assert_eq!(
                click_node(
                    &mut fingers,
                    &mut root,
                    (dur_x + dur_w / 2.0, dur_y + dur_h / 2.0)
                ),
                []
            );
            assert_eq!(
                click_node(&mut fingers, &mut root, (pill_x + 4.0, end_y + end_h / 2.0)),
                []
            );
            assert_eq!(
                click_node(
                    &mut fingers,
                    &mut root,
                    (play_x + play_w / 2.0, play_y + play_h / 2.0)
                ),
                [Msg::Video(VideoEvent::TogglePlay)]
            );
            assert_eq!(
                click_node(&mut fingers, &mut root, (20.0, dur_y + dur_h / 2.0)),
                [Msg::Close]
            );
        }
    }

    #[test]
    fn video_controls_seek_bar_has_usable_min_width_without_360px_overflow() {
        use meridian_style::{Choices, Style};

        use crate::{Widget, WidgetLayout, access::Role};

        fn find_slider<M>(node: &crate::tree::Node<M>, left: f32) -> Option<(f32, f32)> {
            let x = left + node.place.x;
            if node
                .handlers
                .get()
                .and_then(|h| h.access.as_deref())
                .and_then(|a| a.role)
                == Some(Role::Slider)
            {
                return Some((x, node.place.width));
            }
            node.children.iter().find_map(|child| find_slider(child, x))
        }

        let style = Style::new(Choices::default());
        let state = VideoState {
            playing: false,
            ended: false,
            muted: false,
            has_audio: true,
            position: Duration::from_secs(65),
            duration: Duration::from_secs(5025),
            coded_size: (640, 360),
            transform: Transform::Normal,
            error: None,
        };

        let natural_root = crate::draw::drawn(
            controls_view(&state, |ev| ev)
                .align(Align::Center, Align::End)
                .styled_in(&style),
            800.0,
            400.0,
        );
        let (_, seek_w) = find_slider(&natural_root, 0.0).expect("seek slider");
        assert!(
            seek_w >= 100.0,
            "seek_bar must keep a usable minimum width in natural-width containers, got {seek_w}"
        );

        let narrow_root = crate::draw::drawn(
            controls_view(&state, |ev| ev)
                .align(Align::Fill, Align::End)
                .key("controls")
                .styled_in(&style),
            360.0,
            400.0,
        );
        let (mute_x, _, mute_w, _) = bounds_of(&narrow_root, "mute");
        assert!(
            mute_x + mute_w <= 360.5,
            "video controls must not overflow 360 px width: mute right edge = {}",
            mute_x + mute_w
        );
    }
}
