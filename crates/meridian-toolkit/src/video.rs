//! Hardware-accelerated video player widget, HTTP(S) range and HLS streaming,
//! first-frame poster extraction (MP4 and `WebM`/MKV: H.264 / H.265 / VP8 / VP9
//! / AV1 + AAC / Opus / Vorbis / MP3 / FLAC / ALAC / PCM / AC-3 / E-AC-3),
//! timed subtitle overlay rendering, playback sleep inhibition, MPRIS2 session
//! controls, and realtime video codec handles for calls.
//!
//! Requires the `video` Cargo feature; HTTP(S) range and HLS playback require
//! the `streaming` feature. Enable opt-in `symphonia` for extra software audio
//! codecs (`MP3`, `FLAC`, `ALAC`, `Vorbis`, `PCM`).
//!
//! ```no_run
//! use meridian_toolkit::video::{VideoPlayer, video_player};
//!
//! fn player_view(player: &VideoPlayer) -> meridian_toolkit::View<()> {
//!     video_player(player, |_| ())
//! }
//! ```

mod controls;
mod inhibit;
mod mpris;
mod poster;
#[cfg(feature = "streaming")]
mod stream;
mod subtitles;
mod worker;

#[cfg(feature = "streaming")]
use std::cell::Cell;
#[cfg(feature = "streaming")]
use std::rc::Weak;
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
        atomic::Ordering,
        mpsc::{self, Sender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use meridian_canvas::Transform;
use meridian_media::container::MediaIndex;
#[cfg(feature = "streaming")]
pub use meridian_media::stream::http::{StreamHeaders, StreamSource};
pub use meridian_media::{
    clock::{PLAYBACK_RATES, clamp_rate},
    container::VideoCodec,
    live::{
        DecodedFrame, EncodedFrame, LiveCodecError, LiveEncoderConfig, LiveVideoDecoder,
        LiveVideoEncoder, supported_live_encoders,
    },
    subtitles::{Cue, SubtitleError, Subtitles},
    vpx::available as vpx_available,
};

#[cfg(feature = "streaming")]
pub use self::stream::{QualityOption, StreamOptions};
use self::worker::{Command, MediaStream, SharedState, describe_audio_tracks};
pub use self::{
    mpris::{MprisIdentity, VideoMetadata},
    poster::{PosterFrame, extract_poster, extract_poster_png},
    subtitles::SubtitleTrackInfo,
};
use crate::{
    FrameSink, View,
    error::ArcError,
    sender::Sender as AppSender,
    subscription::Subscription,
    view::{Align, Insets, WidgetInput, WidgetLayout, WidgetLook, frame_sink_contain},
};

const KEYBOARD_SEEK_STEP: Duration = Duration::from_secs(5);
const KEYBOARD_VOLUME_STEP: f32 = 0.05;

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

/// Metadata for an audio track exposed by [`VideoState::audio_tracks`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AudioTrackInfo {
    pub index: usize,
    pub label: String,
    pub language: Option<String>,
    pub codec: String,
    pub channels: u8,
}

/// Metadata for a selectable quality level exposed by [`VideoState::qualities`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QualityInfo {
    pub index: usize,
    pub label: String,
    pub resolution: Option<(u32, u32)>,
    pub bandwidth: Option<u64>,
}

/// User actions emitted by [`video_player`] and [`VideoPlayer::controls`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum VideoEvent {
    TogglePlay,
    /// Live seek-bar drag preview (updates displayed scrub time without seeking the decoder).
    Scrub(Duration),
    /// Committed seek (emitted on slider click or drag release).
    Seek(Duration),
    ToggleMute,
    /// Sets audio volume in `0.0..=1.0`, independent of mute state.
    SetVolume(f32),
    /// Sets playback rate clamped to [`PLAYBACK_RATES`] (`0.5..=2.0`).
    SetRate(f32),
    /// Selects an audio track by its index in [`VideoState::audio_tracks`].
    SelectAudioTrack(usize),
    /// Selects a subtitle track by its index in [`VideoState::subtitle_tracks`], or `None` for off.
    SelectSubtitleTrack(Option<usize>),
    /// Selects a quality level by its index in [`VideoState::qualities`].
    SelectQuality(usize),
}

/// Snapshot of a [`VideoPlayer`]'s playback state for rendering UI controls.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct VideoState {
    pub playing: bool,
    pub ended: bool,
    pub buffering: bool,
    pub buffered: Duration,
    pub muted: bool,
    pub volume: f32,
    pub rate: f32,
    pub has_audio: bool,
    pub position: Duration,
    pub duration: Duration,
    pub coded_size: (u32, u32),
    pub transform: Transform,
    pub audio_tracks: Vec<AudioTrackInfo>,
    pub active_audio_track: Option<usize>,
    pub subtitle_tracks: Vec<SubtitleTrackInfo>,
    pub active_subtitle_track: Option<usize>,
    pub subtitle_lines: Vec<String>,
    pub qualities: Vec<QualityInfo>,
    pub active_quality: Option<usize>,
    pub error: Option<String>,
}

/// Controller for hardware-accelerated MP4, MKV, `WebM`, and (with `streaming`)
/// HTTP(S)/HLS video playback backed by a [`FrameSink`].
///
/// Frames are pushed directly from a background decode thread into `FrameSink`
/// without rebuilding views; display rotation metadata is applied on the GPU via
/// [`Transform`]. Clones share the same underlying playback worker.
#[derive(Clone)]
pub struct VideoPlayer(Rc<VideoPlayerInner>);

struct VideoPlayerInner {
    sink: FrameSink,
    transform: RefCell<Transform>,
    shared: Arc<SharedState>,
    commands: Arc<Mutex<Sender<Command>>>,
    worker: RefCell<Option<JoinHandle<()>>>,
    media_name: String,
    inhibitor: Arc<inhibit::SleepInhibitor>,
    metadata: Arc<Mutex<(VideoMetadata, u64)>>,
    mpris: RefCell<Option<mpris::MprisHandle>>,
    #[cfg(feature = "streaming")]
    app_qualities: Option<stream::AppQualities>,
    #[cfg(feature = "streaming")]
    swap_gen: Cell<u64>,
}

impl VideoPlayerInner {
    fn new(
        sink: FrameSink,
        transform: Transform,
        shared: Arc<SharedState>,
        commands: Sender<Command>,
        worker: JoinHandle<()>,
        media_name: String,
        #[cfg(feature = "streaming")] app_qualities: Option<stream::AppQualities>,
    ) -> Rc<Self> {
        let inhibitor = Arc::new(inhibit::SleepInhibitor::new(
            Arc::clone(&shared),
            media_name.clone(),
        ));
        Rc::new(Self {
            sink,
            transform: RefCell::new(transform),
            shared,
            commands: Arc::new(Mutex::new(commands)),
            worker: RefCell::new(Some(worker)),
            media_name,
            inhibitor,
            metadata: Arc::new(Mutex::new((VideoMetadata::default(), 0))),
            mpris: RefCell::new(None),
            #[cfg(feature = "streaming")]
            app_qualities,
            #[cfg(feature = "streaming")]
            swap_gen: Cell::new(0),
        })
    }

    fn mpris_context(&self) -> mpris::MprisContext {
        mpris::MprisContext {
            shared: Arc::clone(&self.shared),
            commands: Arc::clone(&self.commands),
            inhibitor: Arc::clone(&self.inhibitor),
            metadata: Arc::clone(&self.metadata),
            media_name: self.media_name.clone(),
        }
    }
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
        let coded_size = *self
            .0
            .shared
            .coded_size
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        f.debug_struct("VideoPlayer")
            .field("coded_size", &coded_size)
            .field("transform", &*self.0.transform.borrow())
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
        Self::from_stream(index, file, &media_name, sink, None, Duration::ZERO)
    }

    /// Opens an MP4, MKV, or `WebM` file for playback into `sink` and calls `notify`
    /// when playback position or state changes.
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
        Self::from_stream(index, file, &media_name, sink, notify, Duration::ZERO)
    }

    /// Opens an HTTP(S) range MP4/MKV stream or unencrypted HLS (`.m3u8`)
    /// playlist into `sink` without blocking the UI thread.
    ///
    /// Supports custom headers, mirror failover, resume seek
    /// ([`StreamOptions::start_at`]), HLS variants/renditions, and app-supplied
    /// quality choices ([`StreamOptions::qualities`]).
    ///
    /// # Errors
    /// When the remote stream cannot be reached, parsed, or started.
    #[cfg(feature = "streaming")]
    pub async fn open_url(
        url: impl Into<String>,
        options: StreamOptions,
        sink: FrameSink,
    ) -> Result<Self, VideoError> {
        let url = url.into();
        let media_name = options
            .title
            .clone()
            .unwrap_or_else(|| stream::media_name_from_url(&url));
        let source = stream::build_source(url, options.mirrors.clone(), options.headers.clone());
        let opened = meridian_loop::off_thread(move || stream::open_remote_source(source))
            .await
            .map_err(|_| stream::off_thread_io_error())??;
        Self::from_opened_stream(opened, media_name, &options, sink)
    }

    #[cfg(feature = "streaming")]
    fn from_opened_stream(
        opened: stream::OpenedStream,
        media_name: String,
        options: &StreamOptions,
        sink: FrameSink,
    ) -> Result<Self, VideoError> {
        let app_qualities = (!options.qualities.is_empty()).then(|| stream::AppQualities {
            options: options.qualities.clone(),
            headers: options.headers.clone(),
            media_name: media_name.clone(),
        });
        let initial_app_q = (!options.qualities.is_empty())
            .then(|| options.initial_quality.min(options.qualities.len() - 1));
        match opened {
            stream::OpenedStream::Container { index, reader } => open_container_player(
                index,
                reader,
                media_name,
                options,
                initial_app_q,
                app_qualities,
                sink,
            ),
            stream::OpenedStream::Hls { stream } => open_hls_player(
                *stream,
                media_name,
                options,
                initial_app_q,
                app_qualities,
                sink,
            ),
        }
    }

    fn from_stream<R: MediaStream>(
        index: MediaIndex,
        stream: R,
        media_name: &str,
        sink: FrameSink,
        notify: Option<Box<dyn Fn() + Send + Sync>>,
        start_at: Duration,
    ) -> Result<Self, VideoError> {
        if index.video.samples.is_empty() {
            return Err(VideoError::NoFrames);
        }
        let coded_size = (index.video.width, index.video.height);
        let transform =
            Transform::from_wire(index.video.orientation.transform_wire()).unwrap_or_default();
        let audio_tracks = describe_audio_tracks(&index.audio);
        let shared = Arc::new(SharedState::new(
            coded_size,
            index.duration(),
            audio_tracks,
            Vec::new(),
            notify,
        ));
        let (commands, worker) = spawn_container_worker(
            index,
            stream,
            sink.pusher(),
            Arc::clone(&shared),
            worker::RunOptions {
                media_name: media_name.to_owned(),
                start_at,
                auto_play: false,
            },
        )?;
        Ok(Self(VideoPlayerInner::new(
            sink,
            transform,
            shared,
            commands,
            worker,
            media_name.to_owned(),
            #[cfg(feature = "streaming")]
            None,
        )))
    }

    fn send_cmd(&self, cmd: Command) {
        let _ = self
            .0
            .commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(cmd);
    }

    /// Starts or resumes playback.
    pub fn play(&self) {
        self.0.shared.stopped.store(false, Ordering::Release);
        self.0.inhibitor.ensure_started();
        self.send_cmd(Command::Play);
    }

    /// Pauses playback at the current frame.
    pub fn pause(&self) {
        self.0.shared.stopped.store(false, Ordering::Release);
        self.send_cmd(Command::Pause);
    }

    /// Stops playback immediately and asks the decode worker thread to exit.
    pub fn stop(&self) {
        self.0.shared.playing.store(false, Ordering::Release);
        self.0.shared.buffering.store(false, Ordering::Release);
        self.0.shared.stopped.store(true, Ordering::Release);
        self.0.shared.signal();
        self.send_cmd(Command::Stop);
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
        self.send_cmd(Command::Seek(position, generation));
    }

    /// Mutes or unmutes audio playback without altering [`Self::volume`].
    pub fn set_muted(&self, muted: bool) {
        self.send_cmd(Command::SetMuted(muted));
    }

    /// Toggles audio mute.
    pub fn toggle_mute(&self) {
        let muted = self.0.shared.muted.load(Ordering::Acquire);
        self.set_muted(!muted);
    }

    /// Sets audio volume in `0.0..=1.0`, independent of mute state.
    pub fn set_volume(&self, volume: f32) {
        let clamped = self.0.shared.set_volume(volume);
        self.send_cmd(Command::SetVolume(clamped));
    }

    /// Current audio volume in `0.0..=1.0`.
    pub fn volume(&self) -> f32 {
        self.0.shared.volume()
    }

    /// Sets playback speed clamped to [`PLAYBACK_RATES`] (`0.5..=2.0`).
    pub fn set_rate(&self, rate: f32) {
        let clamped = self.0.shared.set_rate(rate);
        self.send_cmd(Command::SetRate(clamped));
    }

    /// Current playback speed in [`PLAYBACK_RATES`].
    pub fn rate(&self) -> f32 {
        self.0.shared.rate()
    }

    /// Selects an audio track by its index in [`VideoState::audio_tracks`].
    pub fn select_audio_track(&self, index: usize) {
        self.send_cmd(Command::SelectAudioTrack(index));
    }

    /// Parses `WebVTT` or `SubRip` subtitle text and adds it as a track, returning
    /// its track index. The first added track becomes active automatically.
    ///
    /// # Errors
    /// When the subtitle text exceeds parser bounds or is malformed `WebVTT`.
    pub fn add_subtitles(
        &self,
        text: &str,
        label: impl Into<String>,
        language: Option<String>,
    ) -> Result<usize, VideoError> {
        let index = self
            .0
            .shared
            .subtitles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .add_parsed(text, label.into(), language)?;
        self.0.shared.signal();
        Ok(index)
    }

    /// Selects a subtitle track by its index, or `None` to hide subtitles.
    pub fn select_subtitle_track(&self, index: Option<usize>) {
        let changed = self
            .0
            .shared
            .subtitles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .select(index);
        if changed {
            self.0.shared.signal();
        }
    }

    /// Fetches and parses a remote `WebVTT` or `SubRip` subtitle file over
    /// HTTP(S) without blocking the UI thread and registers it as a track.
    ///
    /// # Errors
    /// When fetching fails or the subtitle file exceeds parser bounds.
    #[cfg(feature = "streaming")]
    pub async fn add_subtitle_url(
        &self,
        source: StreamSource,
        label: impl Into<String>,
        language: Option<String>,
    ) -> Result<usize, VideoError> {
        let subtitles = meridian_loop::off_thread(move || stream::fetch_remote_subtitles(&source))
            .await
            .map_err(|_| stream::off_thread_io_error())??;
        let index = self
            .0
            .shared
            .subtitles
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .add_subtitles(subtitles, label.into(), language);
        self.0.shared.signal();
        Ok(index)
    }

    /// Switches playback quality to `index` in [`VideoState::qualities`],
    /// preserving the current playback position and play/pause state.
    #[cfg(feature = "streaming")]
    pub fn select_quality(&self, index: usize) {
        if let Some(app_q) = &self.0.app_qualities {
            self.swap_app_quality(app_q, index);
            return;
        }
        self.send_cmd(Command::SelectQuality(index));
    }

    #[cfg(feature = "streaming")]
    fn swap_app_quality(&self, app_q: &stream::AppQualities, index: usize) {
        let Some(opt) = app_q.options.get(index) else {
            return;
        };
        let state = self.state();
        if state.active_quality == Some(index) {
            return;
        }
        let swap_id = self.0.swap_gen.get().wrapping_add(1);
        self.0.swap_gen.set(swap_id);
        self.0.shared.set_buffering(true, state.position);
        self.0
            .shared
            .catalog
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active_quality = Some(index);
        self.0.shared.signal();

        let source =
            stream::build_source(opt.url.clone(), opt.mirrors.clone(), app_q.headers.clone());
        let media_name = app_q.media_name.clone();
        let weak: Weak<VideoPlayerInner> = Rc::downgrade(&self.0);
        meridian_loop::spawn(async move {
            let opened =
                meridian_loop::off_thread(move || stream::open_remote_source(source)).await;
            let Some(inner) = weak.upgrade() else {
                return;
            };
            if inner.swap_gen.get() != swap_id {
                return;
            }
            let opened = match opened {
                Ok(Ok(opened)) => opened,
                Ok(Err(error)) => {
                    inner.shared.set_error(error.to_string());
                    return;
                }
                Err(_) => {
                    inner
                        .shared
                        .set_error(stream::off_thread_io_error().to_string());
                    return;
                }
            };
            install_swapped_stream(&inner, opened, media_name, state.position, state.playing);
        });
    }

    /// Registers this player on the session D-Bus under `org.mpris.MediaPlayer2`
    /// and `org.mpris.MediaPlayer2.Player`.
    ///
    /// Gracefully no-ops when no session bus is reachable. Replacing an active
    /// registration unregisters the previous name first.
    pub fn enable_mpris(&self, identity: MprisIdentity) {
        *self.0.mpris.borrow_mut() = None;
        let (handle, _) = mpris::MprisHandle::start(self.0.mpris_context(), identity, None);
        *self.0.mpris.borrow_mut() = Some(handle);
    }

    /// Sets track metadata advertised over MPRIS (`xesam:title`, `xesam:artist`,
    /// `xesam:album`, `mpris:artUrl`).
    pub fn set_metadata(&self, metadata: VideoMetadata) {
        {
            let mut slot = self
                .0
                .metadata
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            slot.0 = metadata;
            slot.1 = slot.1.wrapping_add(1);
        }
        self.0.shared.signal();
    }

    /// Attaches a private D-Bus connection for sleep inhibition tests.
    #[cfg(feature = "testing")]
    #[doc(hidden)]
    pub fn attach_inhibit_bus(&self, bus: zbus::Connection) {
        self.0.inhibitor.attach_bus(bus);
    }

    /// Starts MPRIS on a private D-Bus connection for tests, returning the claimed bus name.
    #[cfg(feature = "testing")]
    #[doc(hidden)]
    pub fn enable_mpris_on_bus(&self, identity: MprisIdentity, bus: zbus::Connection) -> String {
        *self.0.mpris.borrow_mut() = None;
        let (handle, bus_name) =
            mpris::MprisHandle::start(self.0.mpris_context(), identity, Some(bus));
        *self.0.mpris.borrow_mut() = Some(handle);
        bus_name
    }

    /// Applies a [`VideoEvent`] emitted by [`video_player`] or [`Self::controls`].
    pub fn apply(&self, event: VideoEvent) {
        match event {
            VideoEvent::TogglePlay => self.toggle_play(),
            VideoEvent::Scrub(position) => self.scrub(position),
            VideoEvent::Seek(position) => self.seek(position),
            VideoEvent::ToggleMute => self.toggle_mute(),
            VideoEvent::SetVolume(volume) => self.set_volume(volume),
            VideoEvent::SetRate(rate) => self.set_rate(rate),
            VideoEvent::SelectAudioTrack(index) => self.select_audio_track(index),
            VideoEvent::SelectSubtitleTrack(index) => self.select_subtitle_track(index),
            VideoEvent::SelectQuality(index) => {
                #[cfg(feature = "streaming")]
                self.select_quality(index);
                #[cfg(not(feature = "streaming"))]
                let _ = index;
            }
        }
    }

    /// Subscribes to playback state snapshots whenever position, play/pause,
    /// buffering, track selection, end-of-stream, or error state changes.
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
        let position = Duration::from_millis(position_ms);
        let coded_size = *self
            .0
            .shared
            .coded_size
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (audio_tracks, active_audio_track, qualities, active_quality) = {
            let catalog = self
                .0
                .shared
                .catalog
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            (
                catalog.audio_tracks.clone(),
                catalog.active_audio_track,
                catalog.qualities.clone(),
                catalog.active_quality,
            )
        };
        let (subtitle_tracks, active_subtitle_track, subtitle_lines) =
            self.0.shared.subtitle_snapshot(position);
        VideoState {
            playing: self.0.shared.playing.load(Ordering::Acquire),
            ended: self.0.shared.ended.load(Ordering::Acquire),
            buffering: self.0.shared.buffering.load(Ordering::Acquire),
            buffered: Duration::from_millis(self.0.shared.buffered_ms.load(Ordering::Acquire)),
            muted: self.0.shared.muted.load(Ordering::Acquire),
            volume: self.0.shared.volume(),
            rate: self.0.shared.rate(),
            has_audio: self.0.shared.has_audio.load(Ordering::Acquire),
            position,
            duration: Duration::from_millis(self.0.shared.duration_ms.load(Ordering::Acquire)),
            coded_size,
            transform: *self.0.transform.borrow(),
            audio_tracks,
            active_audio_track,
            subtitle_tracks,
            active_subtitle_track,
            subtitle_lines,
            qualities,
            active_quality,
            error: self.0.shared.error_message(),
        }
    }

    /// The underlying [`FrameSink`] displaying decoded video frames.
    pub fn sink(&self) -> &FrameSink {
        &self.0.sink
    }

    /// Display rotation parsed from the container metadata.
    pub fn transform(&self) -> Transform {
        *self.0.transform.borrow()
    }

    /// Video picture surface alone (`FrameFit::Contain` + GPU `tkhd` rotation),
    /// suitable as the stage of a [`crate::Lightbox`].
    #[track_caller]
    pub fn surface<M>(&self) -> View<M> {
        frame_sink_contain(&self.0.sink)
            .image_transform(self.transform())
            .expand()
    }

    /// Timed subtitle cue overlay positioned over the bottom of the stage, or
    /// `None` when no cue is active at the current playback position.
    #[track_caller]
    pub fn subtitle_overlay<M>(&self) -> Option<View<M>> {
        let state = self.state();
        subtitles::subtitle_overlay(&state.subtitle_lines)
    }

    /// Compact floating transport controls (play/pause, buffering indicator,
    /// elapsed time, seek bar, total duration, mute toggle, volume slider,
    /// speed selector, and track/subtitle/quality popovers when options exist),
    /// suitable for [`crate::Lightbox::bottom`].
    #[track_caller]
    pub fn controls<M: Clone + 'static>(&self, map: impl Fn(VideoEvent) -> M + 'static) -> View<M> {
        controls::controls_view(&self.state(), map)
    }
}

impl Drop for VideoPlayerInner {
    fn drop(&mut self) {
        *self.mpris.borrow_mut() = None;
        self.inhibitor.shutdown();
        let _ = self
            .commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(Command::Stop);
        // Detach instead of joining on the UI main loop: the worker may be
        // waiting on main-loop dmabuf release callbacks or PipeWire teardown.
        drop(self.worker.borrow_mut().take());
    }
}

fn spawn_container_worker<R: MediaStream>(
    index: MediaIndex,
    stream: R,
    pusher: crate::FramePusher,
    shared: Arc<SharedState>,
    options: worker::RunOptions,
) -> Result<(Sender<Command>, JoinHandle<()>), VideoError> {
    let (commands, rx) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("meridian-media".to_owned())
        .spawn(move || worker::run(index, stream, pusher, shared, rx, options))?;
    Ok((commands, worker))
}

#[cfg(feature = "streaming")]
fn spawn_hls_worker(
    hls: meridian_media::stream::hls::HlsStream,
    pusher: crate::FramePusher,
    shared: Arc<SharedState>,
    options: stream::HlsRunOptions,
) -> Result<(Sender<Command>, JoinHandle<()>), VideoError> {
    let (commands, rx) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("meridian-hls".to_owned())
        .spawn(move || stream::run_hls(hls, pusher, shared, rx, options))?;
    Ok((commands, worker))
}

#[cfg(feature = "streaming")]
fn open_container_player(
    index: MediaIndex,
    reader: meridian_media::stream::http::HttpReader,
    media_name: String,
    options: &StreamOptions,
    initial_app_q: Option<usize>,
    app_qualities: Option<stream::AppQualities>,
    sink: FrameSink,
) -> Result<VideoPlayer, VideoError> {
    if index.video.samples.is_empty() {
        return Err(VideoError::NoFrames);
    }
    let coded_size = (index.video.width, index.video.height);
    let transform =
        Transform::from_wire(index.video.orientation.transform_wire()).unwrap_or_default();
    let qualities = stream::quality_infos_from_options(&options.qualities);
    let shared = Arc::new(SharedState::new(
        coded_size,
        index.duration(),
        describe_audio_tracks(&index.audio),
        qualities,
        None,
    ));
    shared
        .catalog
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .active_quality = initial_app_q;
    let (commands, worker) = spawn_container_worker(
        index,
        reader,
        sink.pusher(),
        Arc::clone(&shared),
        worker::RunOptions {
            media_name: media_name.clone(),
            start_at: options.start_at,
            auto_play: false,
        },
    )?;
    Ok(VideoPlayer(VideoPlayerInner::new(
        sink,
        transform,
        shared,
        commands,
        worker,
        media_name,
        app_qualities,
    )))
}

#[cfg(feature = "streaming")]
fn open_hls_player(
    hls: meridian_media::stream::hls::HlsStream,
    media_name: String,
    options: &StreamOptions,
    initial_app_q: Option<usize>,
    app_qualities: Option<stream::AppQualities>,
    sink: FrameSink,
) -> Result<VideoPlayer, VideoError> {
    let qualities = if options.qualities.is_empty() {
        stream::quality_infos_from_variants(hls.variants())
    } else {
        stream::quality_infos_from_options(&options.qualities)
    };
    let coded_size = hls
        .variants()
        .first()
        .and_then(|v| v.resolution)
        .unwrap_or((640, 360));
    let shared = Arc::new(SharedState::new(
        coded_size,
        hls.duration(),
        Vec::new(),
        qualities,
        None,
    ));
    if let Some(active) = initial_app_q {
        shared
            .catalog
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active_quality = Some(active);
    }
    let (commands, worker) = spawn_hls_worker(
        hls,
        sink.pusher(),
        Arc::clone(&shared),
        stream::HlsRunOptions {
            media_name: media_name.clone(),
            start_at: options.start_at,
            auto_play: false,
        },
    )?;
    Ok(VideoPlayer(VideoPlayerInner::new(
        sink,
        Transform::Normal,
        shared,
        commands,
        worker,
        media_name,
        app_qualities,
    )))
}

#[cfg(feature = "streaming")]
fn start_swapped_worker(
    inner: &VideoPlayerInner,
    opened: stream::OpenedStream,
    media_name: String,
    start_at: Duration,
    auto_play: bool,
) -> Result<(Sender<Command>, JoinHandle<()>), VideoError> {
    match opened {
        stream::OpenedStream::Container { index, reader } => {
            *inner.transform.borrow_mut() =
                Transform::from_wire(index.video.orientation.transform_wire()).unwrap_or_default();
            *inner
                .shared
                .coded_size
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = (index.video.width, index.video.height);
            let dur_ms = u64::try_from(index.duration().as_millis()).unwrap_or(u64::MAX);
            inner.shared.duration_ms.store(dur_ms, Ordering::Release);
            inner
                .shared
                .catalog
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .audio_tracks = describe_audio_tracks(&index.audio);
            spawn_container_worker(
                index,
                reader,
                inner.sink.pusher(),
                Arc::clone(&inner.shared),
                worker::RunOptions {
                    media_name,
                    start_at,
                    auto_play,
                },
            )
        }
        stream::OpenedStream::Hls { stream: hls } => {
            *inner.transform.borrow_mut() = Transform::Normal;
            let dur_ms = u64::try_from(hls.duration().as_millis()).unwrap_or(u64::MAX);
            inner.shared.duration_ms.store(dur_ms, Ordering::Release);
            spawn_hls_worker(
                *hls,
                inner.sink.pusher(),
                Arc::clone(&inner.shared),
                stream::HlsRunOptions {
                    media_name,
                    start_at,
                    auto_play,
                },
            )
        }
    }
}

#[cfg(feature = "streaming")]
fn install_swapped_stream(
    inner: &VideoPlayerInner,
    opened: stream::OpenedStream,
    media_name: String,
    start_at: Duration,
    auto_play: bool,
) {
    let _ = inner
        .commands
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .send(Command::Stop);
    drop(inner.worker.borrow_mut().take());
    inner.shared.clear_error();
    match start_swapped_worker(inner, opened, media_name, start_at, auto_play) {
        Ok((commands, worker)) => {
            *inner
                .commands
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = commands;
            *inner.worker.borrow_mut() = Some(worker);
            inner.shared.set_buffering(false, start_at);
            inner.shared.signal();
        }
        Err(error) => inner.shared.set_error(error.to_string()),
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

/// Complete video player widget combining [`VideoPlayer::surface`], timed
/// subtitle cues, overlaid floating transport controls, and non-conflicting
/// keyboard shortcuts (`Space` play/pause, `m` mute, `Left`/`Right` seek ±5 s,
/// `Up`/`Down` volume ±5%).
#[track_caller]
pub fn video_player<M: Clone + 'static>(
    player: &VideoPlayer,
    map: impl Fn(VideoEvent) -> M + 'static,
) -> View<M> {
    let state = player.state();
    let map: Rc<dyn Fn(VideoEvent) -> M> = Rc::new(map);
    let back = state.position.saturating_sub(KEYBOARD_SEEK_STEP);
    let forward = (state.position + KEYBOARD_SEEK_STEP).min(state.duration);
    let louder = (state.volume + KEYBOARD_VOLUME_STEP).clamp(0.0, 1.0);
    let quieter = (state.volume - KEYBOARD_VOLUME_STEP).clamp(0.0, 1.0);
    let controls_map = Rc::clone(&map);
    let controls = controls::controls_view(&state, move |event| controls_map(event))
        .align(Align::Fill, Align::End)
        .margin(Insets::all(12.0));
    let subs = subtitles::subtitle_overlay(&state.subtitle_lines);
    let view = crate::overlay![player.surface(), ..subs, controls]
        .expand()
        .shortcut("Space", map(VideoEvent::TogglePlay))
        .shortcut("m", map(VideoEvent::ToggleMute))
        .shortcut("Left", map(VideoEvent::Seek(back)))
        .shortcut("Right", map(VideoEvent::Seek(forward)));
    if state.has_audio {
        view.shortcut("Up", map(VideoEvent::SetVolume(louder)))
            .shortcut("Down", map(VideoEvent::SetVolume(quieter)))
            .into()
    } else {
        view.into()
    }
}
