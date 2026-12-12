//! HTTP(S) range streaming (MP4/MKV) and unencrypted HLS (`.m3u8`, MPEG-TS and
//! fragmented MP4) playback for [`super::VideoPlayer`].

use std::{
    collections::VecDeque,
    io::{self, Read, Seek, SeekFrom},
    sync::{
        Arc, PoisonError,
        atomic::Ordering,
        mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    },
    time::{Duration, Instant},
};

use meridian_media::{
    audio::{AudioDecoder, AudioOutput},
    clock::PlaybackClock,
    container::{MediaIndex, VideoCodec},
    decode::{DecodeBuffers, Decoder, Fed, cpu::CpuDecoder},
    mp4::AudioTrack,
    stream::{
        hls::{Demuxed, HlsError, HlsStream, MediaPacket, Rendition, RenditionKind, Variant},
        http::{HttpReader, StreamHeaders, StreamSource},
    },
    subtitles::fetch as fetch_subtitles,
};

use super::{
    AudioTrackInfo, QualityInfo, VideoError,
    worker::{
        Command, MediaStream, SharedState, coalesce_commands, open_decoder_for, push_decoded_slot,
    },
};
use crate::{error::ArcError, image::FramePusher};

const AUDIO_LEAD_TARGET: Duration = Duration::from_millis(200);
const LATE_DROP_THRESHOLD: Duration = Duration::from_millis(80);
const SLEEP_SLICE: Duration = Duration::from_millis(12);
const NOTIFY_INTERVAL: Duration = Duration::from_millis(200);
const HTTP_BUFFERING_THRESHOLD_BYTES: u64 = 64 << 10;
const HLS_DEFAULT_SIZE: (u32, u32) = (640, 360);
const HLS_DEFAULT_LARGEST_PACKET: usize = 2 << 20;

/// One app-supplied stream quality option (for example, distinct resolution
/// URLs resolved externally) passed via [`StreamOptions::qualities`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QualityOption {
    pub label: String,
    pub url: String,
    pub mirrors: Vec<String>,
    pub resolution: Option<(u32, u32)>,
    pub bandwidth: Option<u64>,
}

impl QualityOption {
    /// Creates a quality option labeled `label` backed by `url`.
    #[must_use]
    pub fn new(label: impl Into<String>, url: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            url: url.into(),
            mirrors: Vec::new(),
            resolution: None,
            bandwidth: None,
        }
    }

    /// Fallback URLs tried in order if the primary `url` fails.
    #[must_use]
    pub fn mirrors(mut self, mirrors: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.mirrors = mirrors.into_iter().map(Into::into).collect();
        self
    }

    /// Video resolution `(width, height)` for display and initial decoder sizing.
    #[must_use]
    pub const fn resolution(mut self, width: u32, height: u32) -> Self {
        self.resolution = Some((width, height));
        self
    }

    /// Nominal stream bitrate in bits per second.
    #[must_use]
    pub const fn bandwidth(mut self, bits_per_second: u64) -> Self {
        self.bandwidth = Some(bits_per_second);
        self
    }
}

/// Configuration for [`super::VideoPlayer::open_url`]: HTTP headers, fallback
/// mirrors, resume timestamp, and optional app-supplied quality choices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct StreamOptions {
    pub mirrors: Vec<String>,
    pub headers: StreamHeaders,
    /// Resume position to seek to before presenting the first frame.
    pub start_at: Duration,
    /// App-supplied quality choices; when non-empty, selecting a quality swaps
    /// the stream to that option's URL while preserving playback position.
    pub qualities: Vec<QualityOption>,
    /// Index in [`Self::qualities`] corresponding to the initial URL.
    pub initial_quality: usize,
    /// Optional human-readable stream title (used for audio sink metadata).
    pub title: Option<String>,
}

impl StreamOptions {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the `Referer` HTTP header sent on every stream request.
    #[must_use]
    pub fn referer(mut self, referer: impl Into<String>) -> Self {
        self.headers.referer = Some(referer.into());
        self
    }

    /// Sets the `User-Agent` HTTP header sent on every stream request.
    #[must_use]
    pub fn user_agent(mut self, user_agent: impl Into<String>) -> Self {
        self.headers.user_agent = Some(user_agent.into());
        self
    }

    /// Appends a custom HTTP header sent on every stream request.
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.custom.push((name.into(), value.into()));
        self
    }

    /// Sets fallback mirror URLs tried on transport or server errors.
    #[must_use]
    pub fn mirrors(mut self, mirrors: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.mirrors = mirrors.into_iter().map(Into::into).collect();
        self
    }

    /// Seeks to `position` before presenting the initial frame.
    #[must_use]
    pub const fn start_at(mut self, position: Duration) -> Self {
        self.start_at = position;
        self
    }

    /// Supplies explicit quality options for position-preserving quality switching.
    #[must_use]
    pub fn qualities(
        mut self,
        qualities: impl IntoIterator<Item = QualityOption>,
        initial: usize,
    ) -> Self {
        self.qualities = qualities.into_iter().collect();
        self.initial_quality = initial;
        self
    }

    /// Sets a display title for the opened stream.
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }
}

pub(super) struct AppQualities {
    pub options: Vec<QualityOption>,
    pub headers: StreamHeaders,
    pub media_name: String,
}

impl MediaStream for HttpReader {
    fn buffering_snapshot(&self, duration: Duration) -> Option<(bool, Duration)> {
        let info = self.buffering();
        let buffered = info
            .length
            .filter(|&len| len > 0)
            .map_or(Duration::ZERO, |len| {
                let end = info.position.saturating_add(info.ahead).min(len);
                duration.mul_f64(end as f64 / len as f64)
            });
        let at_eof = info
            .length
            .is_some_and(|len| info.position.saturating_add(info.ahead) >= len);
        let buffering = !at_eof && !info.failed && info.ahead < HTTP_BUFFERING_THRESHOLD_BYTES;
        Some((buffering, buffered))
    }
}

pub(super) enum OpenedStream {
    Container {
        index: MediaIndex,
        reader: HttpReader,
    },
    Hls {
        stream: Box<HlsStream>,
    },
}

pub(super) fn build_source(
    url: String,
    mirrors: Vec<String>,
    headers: StreamHeaders,
) -> StreamSource {
    let mut source = StreamSource::new(url);
    source.mirrors = mirrors;
    source.headers = headers;
    source
}

pub(super) fn open_remote_source(source: StreamSource) -> Result<OpenedStream, VideoError> {
    if url_looks_like_hls(&source.url) {
        let stream =
            HlsStream::open(source).map_err(|err| VideoError::Media(ArcError::new(err)))?;
        return Ok(OpenedStream::Hls {
            stream: Box::new(stream),
        });
    }
    let mut reader =
        HttpReader::open(source.clone()).map_err(|err| VideoError::Media(ArcError::new(err)))?;
    let mut probe = [0u8; 16];
    let n = reader.read(&mut probe)?;
    reader.seek(SeekFrom::Start(0))?;
    if bytes_look_like_hls(&probe[..n]) {
        drop(reader);
        let stream =
            HlsStream::open(source).map_err(|err| VideoError::Media(ArcError::new(err)))?;
        return Ok(OpenedStream::Hls {
            stream: Box::new(stream),
        });
    }
    let index =
        MediaIndex::parse(&mut reader).map_err(|err| VideoError::Media(ArcError::new(err)))?;
    Ok(OpenedStream::Container { index, reader })
}

pub(super) fn fetch_remote_subtitles(
    source: &StreamSource,
) -> Result<meridian_media::subtitles::Subtitles, VideoError> {
    fetch_subtitles(source).map_err(|err| VideoError::Media(ArcError::new(err)))
}

pub(super) fn quality_infos_from_options(options: &[QualityOption]) -> Vec<QualityInfo> {
    options
        .iter()
        .enumerate()
        .map(|(index, opt)| QualityInfo {
            index,
            label: opt.label.clone(),
            resolution: opt.resolution,
            bandwidth: opt.bandwidth,
        })
        .collect()
}

pub(super) fn quality_infos_from_variants(variants: &[Variant]) -> Vec<QualityInfo> {
    variants
        .iter()
        .enumerate()
        .map(|(index, variant)| QualityInfo {
            index,
            label: variant_label(variant, index),
            resolution: variant.resolution,
            bandwidth: Some(variant.bandwidth),
        })
        .collect()
}

fn variant_label(variant: &Variant, index: usize) -> String {
    if let Some(name) = &variant.name
        && !name.is_empty()
    {
        return name.clone();
    }
    if let Some((_, height)) = variant.resolution {
        return format!("{height}p");
    }
    if variant.bandwidth >= 1_000_000 {
        format!("{:.1} Mbps", variant.bandwidth as f64 / 1_000_000.0)
    } else if variant.bandwidth >= 1_000 {
        format!("{} kbps", variant.bandwidth / 1_000)
    } else {
        format!("Variant {}", index + 1)
    }
}

pub(super) fn hls_audio_renditions(stream: &HlsStream) -> Vec<(usize, Rendition)> {
    stream
        .renditions()
        .iter()
        .enumerate()
        .filter(|(_, r)| r.kind == RenditionKind::Audio)
        .map(|(idx, r)| (idx, r.clone()))
        .collect()
}

pub(super) fn audio_tracks_from_renditions(
    renditions: &[(usize, Rendition)],
) -> Vec<AudioTrackInfo> {
    renditions
        .iter()
        .enumerate()
        .map(|(index, (_, r))| {
            let label = match &r.language {
                Some(lang) if !lang.is_empty() && !r.name.contains(lang) => {
                    format!("{} ({lang})", r.name)
                }
                _ => r.name.clone(),
            };
            AudioTrackInfo {
                index,
                label,
                language: r.language.clone(),
                codec: "HLS".to_owned(),
                channels: 2,
            }
        })
        .collect()
}

fn url_looks_like_hls(url: &str) -> bool {
    let trimmed = url.split(['?', '#']).next().unwrap_or(url);
    std::path::Path::new(trimmed)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("m3u8") || ext.eq_ignore_ascii_case("m3u"))
}

fn bytes_look_like_hls(bytes: &[u8]) -> bool {
    let body = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    body.starts_with(b"#EXTM3U")
}

pub(super) fn media_name_from_url(url: &str) -> String {
    let clean = url.split(['?', '#']).next().unwrap_or(url);
    clean
        .rsplit('/')
        .find(|seg| !seg.is_empty())
        .unwrap_or("Stream")
        .to_owned()
}

pub(super) struct HlsRunOptions {
    pub media_name: String,
    pub start_at: Duration,
    pub auto_play: bool,
}

pub(super) fn run_hls(
    mut stream: HlsStream,
    pusher: FramePusher,
    shared: Arc<SharedState>,
    commands: Receiver<Command>,
    options: HlsRunOptions,
) {
    let renditions = hls_audio_renditions(&stream);
    let initial_rendition = pick_default_rendition(&renditions);
    let mut audio_stream = open_rendition_stream(&stream, &renditions, initial_rendition);
    if !renditions.is_empty() {
        let mut catalog = shared
            .catalog
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        catalog.audio_tracks = audio_tracks_from_renditions(&renditions);
        catalog.active_audio_track = initial_rendition;
    }
    let start_at = options.start_at;
    let auto_play = options.auto_play;
    if start_at > Duration::ZERO {
        stream.seek(start_at);
        if let Some(audio) = &mut audio_stream {
            audio.seek(start_at);
        }
    }
    let mut worker = init_hls_worker(
        stream,
        audio_stream,
        renditions,
        initial_rendition,
        pusher,
        shared,
        commands,
        options,
    );
    if start_at > Duration::ZERO {
        worker.seek_to(start_at, None);
    } else {
        worker.present_initial_frame();
    }
    if auto_play && !worker.stopped && !worker.shared.has_error() {
        let _ = worker.handle_command(Command::Play);
    }
    worker.event_loop();
}

#[expect(
    clippy::too_many_arguments,
    reason = "worker constructor bundles independent channel and stream handles"
)]
fn init_hls_worker(
    stream: HlsStream,
    audio_stream: Option<HlsStream>,
    renditions: Vec<(usize, Rendition)>,
    active_rendition: Option<usize>,
    pusher: FramePusher,
    shared: Arc<SharedState>,
    commands: Receiver<Command>,
    options: HlsRunOptions,
) -> HlsWorker {
    let (release_tx, release_rx) = mpsc::channel();
    let now = Instant::now();
    let mut clock = PlaybackClock::new(options.start_at);
    clock.set_rate(shared.rate(), now);
    HlsWorker {
        stream,
        audio_stream,
        renditions,
        active_rendition,
        media_name: options.media_name,
        pusher,
        shared,
        commands,
        queued_commands: VecDeque::new(),
        decoder: None,
        video_codec: None,
        decoder_gen: 1,
        release_tx,
        release_rx,
        audio_decoder: None,
        audio_output: None,
        video_queue: VecDeque::new(),
        audio_queue: VecDeque::new(),
        pending_frame: None,
        playing: false,
        stopped: false,
        segments_done: false,
        eof_flushed: false,
        buffered_until: options.start_at,
        clock,
        last_notify: now,
        pcm_buf: Vec::new(),
        shm_buf: Vec::new(),
    }
}

fn pick_default_rendition(renditions: &[(usize, Rendition)]) -> Option<usize> {
    if renditions.is_empty() {
        return None;
    }
    renditions
        .iter()
        .position(|(_, r)| r.default)
        .or_else(|| renditions.iter().position(|(_, r)| r.autoselect))
        .or(Some(0))
}

fn open_rendition_stream(
    stream: &HlsStream,
    renditions: &[(usize, Rendition)],
    selected: Option<usize>,
) -> Option<HlsStream> {
    let (rendition_idx, _) = selected.and_then(|idx| renditions.get(idx))?;
    let source = stream.rendition_source(*rendition_idx)?;
    HlsStream::open(source)
        .inspect_err(|err| tracing::warn!("cannot open HLS audio rendition: {err}"))
        .ok()
}

struct HlsWorker {
    stream: HlsStream,
    audio_stream: Option<HlsStream>,
    renditions: Vec<(usize, Rendition)>,
    active_rendition: Option<usize>,
    media_name: String,
    pusher: FramePusher,
    shared: Arc<SharedState>,
    commands: Receiver<Command>,
    queued_commands: VecDeque<Command>,
    decoder: Option<Box<dyn Decoder>>,
    video_codec: Option<VideoCodec>,
    decoder_gen: u64,
    release_tx: Sender<(u64, usize)>,
    release_rx: Receiver<(u64, usize)>,
    audio_decoder: Option<AudioDecoder>,
    audio_output: Option<AudioOutput>,
    video_queue: VecDeque<MediaPacket>,
    audio_queue: VecDeque<MediaPacket>,
    pending_frame: Option<(usize, u64)>,
    playing: bool,
    stopped: bool,
    segments_done: bool,
    eof_flushed: bool,
    buffered_until: Duration,
    clock: PlaybackClock,
    last_notify: Instant,
    pcm_buf: Vec<f32>,
    shm_buf: Vec<u8>,
}

impl HlsWorker {
    fn present_initial_frame(&mut self) {
        if let Some((slot, pts_us)) = self.decode_next_frame() {
            self.push_slot(slot);
            self.shared.set_position(Duration::from_micros(pts_us));
            self.shared.signal();
        } else if !self.stopped && !self.has_queued_seek() && self.shared.error_message().is_none()
        {
            self.shared.set_error(VideoError::NoFrames.to_string());
        }
    }

    fn event_loop(&mut self) {
        while !self.stopped && self.pusher.is_connected() {
            self.reclaim_released();
            if !self.playing {
                if !self.wait_while_paused() {
                    return;
                }
                continue;
            }
            if !self.drain_commands() {
                return;
            }
            if !self.playing {
                continue;
            }
            if !self.step_playing() {
                return;
            }
        }
    }

    fn wait_while_paused(&mut self) -> bool {
        if !self.queued_commands.is_empty() {
            return self.drain_commands();
        }
        match self.commands.recv() {
            Ok(cmd) => {
                self.queued_commands.push_back(cmd);
                self.drain_commands()
            }
            Err(_) => false,
        }
    }

    fn step_playing(&mut self) -> bool {
        self.pump_audio();
        if self.pending_frame.is_none() {
            self.pending_frame = self.decode_next_frame();
            if self.stopped {
                return false;
            }
        }
        let Some((slot, pts_us)) = self.pending_frame else {
            if self.shared.has_error() {
                self.playing = false;
                self.clock.pause(Instant::now());
                if let Some(output) = &self.audio_output {
                    output.set_paused(true);
                }
            } else if !self.has_queued_seek() {
                self.finish_playback();
            }
            return true;
        };
        let target_pts = Duration::from_micros(pts_us);
        let now_clock = self.master_clock();
        if target_pts > now_clock.saturating_add(Duration::from_millis(2)) {
            let media_wait = target_pts.saturating_sub(now_clock);
            let wall_wait = media_wait
                .div_f64(f64::from(self.clock.rate()))
                .min(SLEEP_SLICE);
            return self.wait_for_command(wall_wait);
        }
        self.pending_frame = None;
        let late = now_clock.saturating_sub(target_pts);
        if late > LATE_DROP_THRESHOLD && (!self.video_queue.is_empty() || !self.segments_done) {
            if let Some(dec) = &mut self.decoder {
                let _ = dec.give_back(slot);
            }
            return true;
        }
        self.push_slot(slot);
        self.shared.set_position(target_pts);
        if self.last_notify.elapsed() >= NOTIFY_INTERVAL {
            self.last_notify = Instant::now();
            self.shared.signal();
        }
        true
    }

    fn pull_commands(&mut self) -> bool {
        loop {
            match self.commands.try_recv() {
                Ok(cmd) => self.queued_commands.push_back(cmd),
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => {
                    self.stopped = true;
                    return false;
                }
            }
        }
    }

    fn drain_commands(&mut self) -> bool {
        if !self.pull_commands() {
            return false;
        }
        for cmd in coalesce_commands(&mut self.queued_commands) {
            if !self.handle_command(cmd) {
                self.stopped = true;
                return false;
            }
        }
        true
    }

    fn wait_for_command(&mut self, timeout: Duration) -> bool {
        if !self.queued_commands.is_empty() {
            return self.drain_commands();
        }
        match self.commands.recv_timeout(timeout) {
            Ok(cmd) => {
                self.queued_commands.push_back(cmd);
                self.drain_commands()
            }
            Err(RecvTimeoutError::Timeout) => true,
            Err(RecvTimeoutError::Disconnected) => {
                self.stopped = true;
                false
            }
        }
    }

    fn handle_command(&mut self, command: Command) -> bool {
        match command {
            Command::Play => self.cmd_play(),
            Command::Pause => {
                self.cmd_pause();
                true
            }
            Command::Seek(target, generation) => {
                self.seek_to(target, Some(generation));
                true
            }
            Command::SetMuted(muted) => {
                super::worker::apply_mute_command(&self.shared, self.audio_output.as_ref(), muted);
                true
            }
            Command::SetVolume(volume) => {
                super::worker::apply_volume_command(
                    &self.shared,
                    self.audio_output.as_ref(),
                    volume,
                );
                true
            }
            Command::SetRate(rate) => {
                super::worker::apply_rate_command(
                    &self.shared,
                    &mut self.clock,
                    self.audio_output.as_ref(),
                    rate,
                );
                true
            }
            Command::SelectAudioTrack(idx) => {
                self.switch_audio_rendition(idx);
                true
            }
            Command::SelectQuality(variant_idx) => {
                self.switch_variant(variant_idx);
                true
            }
            Command::Stop => false,
        }
    }

    fn cmd_pause(&mut self) {
        let now = Instant::now();
        let pos = self.master_clock();
        self.clock.seek(pos, now);
        self.clock.pause(now);
        self.playing = false;
        self.shared.playing.store(false, Ordering::Release);
        if let Some(output) = &self.audio_output {
            output.set_paused(true);
        }
        self.shared.signal();
    }

    fn cmd_play(&mut self) -> bool {
        if self.eof_flushed && self.pending_frame.is_none() {
            self.seek_to(Duration::ZERO, None);
            if self.stopped || self.shared.has_error() {
                return !self.stopped;
            }
        } else {
            self.shared.clear_error();
        }
        self.playing = true;
        self.clock.play(Instant::now());
        self.shared.ended.store(false, Ordering::Release);
        self.shared.stopped.store(false, Ordering::Release);
        self.shared.playing.store(true, Ordering::Release);
        if let Some(output) = &self.audio_output {
            output.set_paused(false);
        }
        self.shared.signal();
        true
    }

    fn switch_variant(&mut self, variant_idx: usize) {
        if variant_idx >= self.stream.variants().len() || self.stream.variant() == variant_idx {
            return;
        }
        let resume = self.master_clock();
        self.shared.set_buffering(true, resume);
        match self.stream.select_variant(variant_idx) {
            Ok(_) => {
                if let Some(size) = self
                    .stream
                    .variants()
                    .get(variant_idx)
                    .and_then(|v| v.resolution)
                {
                    *self
                        .shared
                        .coded_size
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = size;
                }
                let duration_ms =
                    u64::try_from(self.stream.duration().as_millis()).unwrap_or(u64::MAX);
                self.shared
                    .duration_ms
                    .store(duration_ms, Ordering::Release);
                self.shared
                    .catalog
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .active_quality = Some(variant_idx);
                self.seek_to(resume, None);
            }
            Err(error) => {
                tracing::warn!("HLS variant switch failed: {error}");
                self.shared.set_buffering(false, self.buffered_until);
                self.shared.set_error(error.to_string());
            }
        }
    }

    fn switch_audio_rendition(&mut self, track_idx: usize) {
        if track_idx >= self.renditions.len() || self.active_rendition == Some(track_idx) {
            return;
        }
        let resume = self.master_clock();
        self.active_rendition = Some(track_idx);
        self.audio_queue.clear();
        self.audio_decoder = None;
        self.audio_output = None;
        self.audio_stream = open_rendition_stream(&self.stream, &self.renditions, Some(track_idx));
        if let Some(audio) = &mut self.audio_stream {
            audio.seek(resume);
        }
        self.shared.set_active_audio_track(Some(track_idx));
        self.shared.signal();
    }

    fn finish_playback(&mut self) {
        let now = Instant::now();
        let duration = self.stream.duration();
        self.playing = false;
        self.clock.seek(duration, now);
        self.clock.pause(now);
        self.shared.ended.store(true, Ordering::Release);
        self.shared.playing.store(false, Ordering::Release);
        self.shared.set_position(duration);
        if let Some(output) = &self.audio_output {
            output.set_paused(true);
        }
        self.shared.signal();
    }

    fn seek_to(&mut self, target: Duration, scrub_gen: Option<u64>) {
        let clamped = target.min(self.stream.duration());
        self.shared.ended.store(false, Ordering::Release);
        self.shared.clear_error();
        if let Some((slot, _)) = self.pending_frame.take()
            && let Some(dec) = &mut self.decoder
        {
            let _ = dec.give_back(slot);
        }
        self.reclaim_released();
        self.reset_decoder();
        self.video_queue.clear();
        self.audio_queue.clear();
        self.segments_done = false;
        self.eof_flushed = false;
        let seg_start = self.stream.seek(clamped);
        if let Some(audio) = &mut self.audio_stream {
            audio.seek(clamped);
        }
        self.buffered_until = seg_start;
        if let Some(audio_dec) = &mut self.audio_decoder {
            audio_dec.reset();
        }
        if let Some(audio_out) = &self.audio_output {
            audio_out.reset(clamped);
        }
        self.clock.seek(clamped, Instant::now());
        self.present_seek_frame(clamped, scrub_gen);
    }

    fn present_seek_frame(&mut self, clamped: Duration, scrub_gen: Option<u64>) {
        let mut shown = None;
        while let Some((slot, pts_us)) = self.decode_next_frame() {
            let pts = Duration::from_micros(pts_us);
            if let Some((prev_slot, _)) = shown.replace((slot, pts))
                && let Some(dec) = &mut self.decoder
            {
                let _ = dec.give_back(prev_slot);
            }
            if pts >= clamped {
                break;
            }
        }
        if self.shared.has_error() {
            self.playing = false;
            self.clock.pause(Instant::now());
            if let Some(output) = &self.audio_output {
                output.set_paused(true);
            }
        }
        if let Some((slot, pts)) = shown {
            self.push_slot(slot);
            self.shared.set_position(pts);
        } else {
            self.shared.set_position(clamped);
        }
        if let Some(generation) = scrub_gen {
            self.shared.clear_scrub_if(generation);
        }
        self.shared.signal();
    }

    fn reset_decoder(&mut self) {
        self.decoder = None;
        self.video_codec = None;
        self.decoder_gen = self.decoder_gen.wrapping_add(1);
        self.pusher.invalidate_slots();
    }

    fn ensure_decoder(&mut self, codec: VideoCodec, first_packet: &[u8]) -> bool {
        if self.decoder.is_some() && self.video_codec == Some(codec) {
            return true;
        }
        let hint = self
            .stream
            .variants()
            .get(self.stream.variant())
            .and_then(|v| v.resolution)
            .unwrap_or(HLS_DEFAULT_SIZE);
        let opened = CpuDecoder::open(codec, hint)
            .map(|dec| Box::new(dec.with_auto_resize(true)) as Box<dyn Decoder>)
            .map_err(|err| VideoError::Decode(ArcError::new(err)))
            .or_else(|_| open_decoder_for(codec, hint, HLS_DEFAULT_LARGEST_PACKET, first_packet));
        match opened {
            Ok(dec) => {
                self.decoder = Some(dec);
                self.video_codec = Some(codec);
                self.decoder_gen = self.decoder_gen.wrapping_add(1);
                self.pusher.invalidate_slots();
                true
            }
            Err(error) => {
                self.shared.set_error(error.to_string());
                false
            }
        }
    }

    fn fetch_next_segment(&mut self) -> bool {
        self.shared.set_buffering(true, self.buffered_until);
        let fetched = self.stream.next_segment();
        match fetched {
            Ok(Some(segment)) => {
                let end = segment.start + segment.duration;
                self.buffered_until = self.buffered_until.max(end);
                self.shared.set_buffering(false, self.buffered_until);
                if segment.discontinuity {
                    self.reset_decoder();
                }
                match segment.demux() {
                    Ok(demuxed) => {
                        self.enqueue_demuxed(demuxed);
                        true
                    }
                    Err(error) => {
                        self.record_hls_error(&error);
                        false
                    }
                }
            }
            Ok(None) => {
                self.segments_done = true;
                self.shared.set_buffering(false, self.stream.duration());
                false
            }
            Err(error) => {
                self.record_hls_error(&error);
                false
            }
        }
    }

    fn enqueue_demuxed(&mut self, demuxed: Demuxed) {
        if let Some(video) = demuxed.video {
            if self.video_codec.is_some_and(|c| c != video.codec) {
                self.reset_decoder();
            }
            if self.video_codec.is_none()
                && let Some(first) = video.packets.first()
            {
                let _ = self.ensure_decoder(video.codec, &first.data);
            }
            self.video_queue.extend(video.packets);
        }
        if self.audio_stream.is_none()
            && let Some(audio) = demuxed.audio
        {
            self.ensure_audio_output(
                &audio.track,
                audio.packets.first().map(|p| p.data.as_slice()),
            );
            self.audio_queue.extend(audio.packets);
        }
    }

    fn ensure_audio_output(&mut self, track: &AudioTrack, first_packet: Option<&[u8]>) {
        if self.audio_decoder.is_some() {
            return;
        }
        let Ok(mut decoder) = AudioDecoder::open(track) else {
            return;
        };
        let mut initial_pcm = Vec::new();
        if let Some(pkt) = first_packet {
            let _ = decoder.decode(pkt, &mut initial_pcm);
        }
        if let Ok(output) = AudioOutput::start(
            &self.media_name,
            decoder.sample_rate(),
            decoder.channels(),
            !self.playing,
        ) {
            output.set_muted(self.shared.muted.load(Ordering::Acquire));
            output.set_volume(self.shared.volume());
            output.set_rate(self.shared.rate());
            output.reset(self.clock.position(Instant::now()));
            if !initial_pcm.is_empty() {
                output.push(&initial_pcm);
            }
            self.audio_decoder = Some(decoder);
            self.audio_output = Some(output);
            self.shared.has_audio.store(true, Ordering::Release);
            self.shared.signal();
        }
    }

    fn record_hls_error(&self, error: &HlsError) {
        tracing::warn!("HLS playback error: {error}");
        self.shared.set_buffering(false, self.buffered_until);
        self.shared.set_error(error.to_string());
    }

    fn pump_audio(&mut self) {
        if self.audio_queue.is_empty()
            && let Some(audio_stream) = &mut self.audio_stream
            && let Ok(Some(seg)) = audio_stream.next_segment()
            && let Ok(demuxed) = seg.demux()
            && let Some(audio) = demuxed.audio
        {
            self.ensure_audio_output(&audio.track, None);
            self.audio_queue.extend(audio.packets);
        }
        let (Some(decoder), Some(output)) =
            (self.audio_decoder.as_mut(), self.audio_output.as_ref())
        else {
            return;
        };
        while output.queued_duration() < AUDIO_LEAD_TARGET {
            let Some(packet) = self.audio_queue.pop_front() else {
                break;
            };
            self.pcm_buf.clear();
            if decoder.decode(&packet.data, &mut self.pcm_buf).is_ok() && !self.pcm_buf.is_empty() {
                output.push(&self.pcm_buf);
            }
        }
    }

    fn master_clock(&mut self) -> Duration {
        let now = Instant::now();
        if let Some(output) = &self.audio_output
            && output.is_alive()
            && !(self.audio_queue.is_empty()
                && self.segments_done
                && output.queued_duration().is_zero())
        {
            let pos = output.position();
            self.clock.seek(pos, now);
            return pos;
        }
        self.clock.position(now)
    }

    fn has_queued_seek(&self) -> bool {
        self.queued_commands
            .iter()
            .any(|cmd| matches!(cmd, Command::Seek(_, _)))
    }

    fn should_abort_decode(&mut self) -> bool {
        if !self.pull_commands() || !self.pusher.is_connected() {
            self.stopped = true;
            return true;
        }
        if self
            .queued_commands
            .iter()
            .any(|cmd| matches!(cmd, Command::Stop))
        {
            self.stopped = true;
            return true;
        }
        self.has_queued_seek()
    }

    fn decode_next_frame(&mut self) -> Option<(usize, u64)> {
        loop {
            if self.should_abort_decode() {
                return None;
            }
            self.reclaim_released();
            if let Some(dec) = &mut self.decoder {
                match dec.take() {
                    Ok(Some(frame)) => return Some(frame),
                    Ok(None) => {}
                    Err(error) => {
                        self.shared.set_error(error.to_string());
                        return None;
                    }
                }
            }
            if let Some(packet) = self.video_queue.pop_front() {
                if !self.feed_packet(packet) {
                    return None;
                }
            } else if !self.segments_done {
                if !self.fetch_next_segment() && self.shared.has_error() {
                    return None;
                }
            } else if !self.eof_flushed {
                self.eof_flushed = true;
                if let Some(dec) = &mut self.decoder
                    && let Err(error) = dec.flush()
                {
                    self.shared.set_error(error.to_string());
                    return None;
                }
            } else {
                return None;
            }
        }
    }

    fn feed_packet(&mut self, packet: MediaPacket) -> bool {
        let Some(dec) = &mut self.decoder else {
            return true;
        };
        let pts_us = u64::try_from(packet.pts.as_micros()).unwrap_or(u64::MAX);
        match dec.feed(pts_us, &packet.data) {
            Ok(Fed::Accepted | Fed::Skipped) => true,
            Ok(Fed::Full) => {
                self.video_queue.push_front(packet);
                if let Ok((gen_id, slot)) = self.release_rx.recv_timeout(Duration::from_millis(5))
                    && gen_id == self.decoder_gen
                {
                    let _ = dec.give_back(slot);
                }
                true
            }
            Err(error) => {
                self.shared.set_error(error.to_string());
                false
            }
        }
    }

    fn reclaim_released(&mut self) {
        while let Ok((gen_id, slot)) = self.release_rx.try_recv() {
            if gen_id == self.decoder_gen
                && let Some(dec) = &mut self.decoder
            {
                let _ = dec.give_back(slot);
            }
        }
    }

    fn push_slot(&mut self, slot: usize) {
        let Some(dec) = &mut self.decoder else {
            return;
        };
        if let DecodeBuffers::Shm(buffers) = dec.buffers()
            && let Some(shm) = buffers.get(slot)
        {
            *self
                .shared
                .coded_size
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = (shm.width, shm.height);
        }
        push_decoded_slot(
            &mut **dec,
            slot,
            self.decoder_gen,
            &self.pusher,
            &self.release_tx,
            &mut self.shm_buf,
        );
    }
}

pub(super) fn off_thread_io_error() -> VideoError {
    VideoError::Io(Arc::new(io::Error::other(
        "video stream loader thread panicked",
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hls_detection_matches_url_and_manifest_magic() {
        assert!(url_looks_like_hls("https://cdn.example/live/master.m3u8"));
        assert!(url_looks_like_hls(
            "https://cdn.example/video.M3U8?token=abc#frag"
        ));
        assert!(!url_looks_like_hls("https://cdn.example/movie.mp4"));
        assert!(bytes_look_like_hls(b"#EXTM3U\n#EXT-X-VERSION:7\n"));
        assert!(bytes_look_like_hls(b"\xef\xbb\xbf#EXTM3U\n"));
        assert!(!bytes_look_like_hls(b"\x00\x00\x00\x18ftypisom"));
    }

    #[test]
    fn variant_labels_format_name_resolution_and_bandwidth() {
        let named = Variant {
            name: Some("High".to_owned()),
            bandwidth: 5_000_000,
            ..Variant::default()
        };
        let res = Variant {
            resolution: Some((1280, 720)),
            bandwidth: 2_500_000,
            ..Variant::default()
        };
        let bw = Variant {
            bandwidth: 1_500_000,
            ..Variant::default()
        };
        assert_eq!(variant_label(&named, 0), "High");
        assert_eq!(variant_label(&res, 1), "720p");
        assert_eq!(variant_label(&bw, 2), "1.5 Mbps");
    }

    #[test]
    fn stream_options_builder_populates_headers_mirrors_and_qualities() {
        let opts = StreamOptions::new()
            .referer("https://media.example/")
            .user_agent("TestAgent/1.0")
            .header("X-Token", "abc")
            .mirrors(["https://mirror.example/v.mp4"])
            .start_at(Duration::from_secs(30))
            .qualities(
                [
                    QualityOption::new("720p", "https://media.example/720.mp4")
                        .resolution(1280, 720)
                        .bandwidth(2_500_000),
                    QualityOption::new("1080p", "https://media.example/1080.mp4")
                        .resolution(1920, 1080)
                        .bandwidth(5_000_000),
                ],
                1,
            );
        assert_eq!(
            opts.headers.referer.as_deref(),
            Some("https://media.example/")
        );
        assert_eq!(opts.headers.user_agent.as_deref(), Some("TestAgent/1.0"));
        assert_eq!(
            opts.headers.custom,
            vec![("X-Token".to_owned(), "abc".to_owned())]
        );
        assert_eq!(opts.mirrors, vec!["https://mirror.example/v.mp4"]);
        assert_eq!(opts.start_at, Duration::from_secs(30));
        assert_eq!(opts.qualities.len(), 2);
        assert_eq!(opts.initial_quality, 1);
    }
}
