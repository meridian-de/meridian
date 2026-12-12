//! Background decode, A/V clock synchronization, and frame delivery worker for
//! [`super::VideoPlayer`].

use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{Read, Seek},
    os::unix::fs::MetadataExt,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    },
    time::{Duration, Instant},
};

use meridian_video::{
    audio::{AudioDecoder, AudioOutput},
    clock::{PlaybackClock, clamp_rate},
    container::MediaIndex,
    decode::{DecodeBuffers, DecodeError, Decoder, Fed, cpu::CpuDecoder, v4l2::V4l2},
    gpu::{Gpu, Planes},
    mp4::AudioTrack,
    video_decode::{Output, VideoDecoder},
};
use rustix::event::{PollFd, PollFlags, poll};

use super::{
    AudioTrackInfo, QualityInfo, VideoError,
    subtitles::{SubtitleBank, SubtitleTrackInfo},
};
use crate::{
    error::ArcError,
    image::{ColorEncoding, FramePusher, OwnedDmabuf, OwnedDmabufPlane},
};

const AUDIO_LEAD_TARGET: Duration = Duration::from_millis(200);
const LATE_DROP_THRESHOLD: Duration = Duration::from_millis(80);
const SLEEP_SLICE: Duration = Duration::from_millis(12);
const NOTIFY_INTERVAL: Duration = Duration::from_millis(200);
const FEED_FULL_POLL_SLICE: Duration = Duration::from_millis(10);
// Bounds waiting for an async hardware decoder to emit its next trailing frame after flush.
const EOF_DRAIN_DEADLINE: Duration = Duration::from_millis(500);
const EOF_POLL_SLICE: Duration = Duration::from_millis(20);
// Ends EOF drain when a driver keeps the fd ready while returning EPIPE/Ok(None) at EOS.
const MAX_EMPTY_EOF_WAKEUPS: u32 = 8;

/// Seekable media byte source for container playback (local file or HTTP range reader).
pub(super) trait MediaStream: Read + Seek + Send + 'static {
    fn buffering_snapshot(&self, _duration: Duration) -> Option<(bool, Duration)> {
        None
    }
}

impl MediaStream for File {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TakeOutcome {
    Frame(usize, u64),
    Pending,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PollOutcome {
    NoFd,
    Ready(PollFlags),
    Timeout,
    Failed,
}

#[derive(Clone, Copy)]
pub(super) enum Command {
    Play,
    Pause,
    Seek(Duration, u64),
    SetMuted(bool),
    SetVolume(f32),
    SetRate(f32),
    SelectAudioTrack(usize),
    #[cfg(feature = "streaming")]
    SelectQuality(usize),
    Stop,
}

#[derive(Default)]
pub(super) struct ScrubState {
    position_ms: Option<u64>,
    generation: u64,
}

pub(super) struct TrackCatalog {
    pub audio_tracks: Vec<AudioTrackInfo>,
    pub active_audio_track: Option<usize>,
    pub qualities: Vec<QualityInfo>,
    pub active_quality: Option<usize>,
}

pub(super) struct SharedState {
    pub playing: AtomicBool,
    pub stopped: AtomicBool,
    pub ended: AtomicBool,
    pub buffering: AtomicBool,
    pub buffered_ms: AtomicU64,
    pub muted: AtomicBool,
    pub volume_bits: AtomicU32,
    pub rate_bits: AtomicU32,
    pub has_audio: AtomicBool,
    pub position_ms: AtomicU64,
    pub scrub: Mutex<ScrubState>,
    pub duration_ms: AtomicU64,
    pub coded_size: Mutex<(u32, u32)>,
    pub catalog: Mutex<TrackCatalog>,
    pub subtitles: Mutex<SubtitleBank>,
    pub error: Mutex<Option<String>>,
    pub notify: Option<Box<dyn Fn() + Send + Sync>>,
    pub watchers: Mutex<Vec<async_channel::Sender<()>>>,
}

impl SharedState {
    pub(super) fn new(
        coded_size: (u32, u32),
        duration: Duration,
        audio_tracks: Vec<AudioTrackInfo>,
        qualities: Vec<QualityInfo>,
        notify: Option<Box<dyn Fn() + Send + Sync>>,
    ) -> Self {
        let has_audio = !audio_tracks.is_empty();
        let active_audio_track = has_audio.then_some(0);
        let active_quality = (!qualities.is_empty()).then_some(0);
        let duration_ms = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        Self {
            playing: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            buffering: AtomicBool::new(false),
            buffered_ms: AtomicU64::new(0),
            muted: AtomicBool::new(false),
            volume_bits: AtomicU32::new(1.0f32.to_bits()),
            rate_bits: AtomicU32::new(1.0f32.to_bits()),
            has_audio: AtomicBool::new(has_audio),
            position_ms: AtomicU64::new(0),
            scrub: Mutex::new(ScrubState::default()),
            duration_ms: AtomicU64::new(duration_ms),
            coded_size: Mutex::new(coded_size),
            catalog: Mutex::new(TrackCatalog {
                audio_tracks,
                active_audio_track,
                qualities,
                active_quality,
            }),
            subtitles: Mutex::new(SubtitleBank::default()),
            error: Mutex::new(None),
            notify,
            watchers: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Acquire))
    }

    pub(super) fn set_volume(&self, volume: f32) -> f32 {
        let clamped = clamp_volume(volume);
        self.volume_bits.store(clamped.to_bits(), Ordering::Release);
        clamped
    }

    pub(super) fn rate(&self) -> f32 {
        f32::from_bits(self.rate_bits.load(Ordering::Acquire))
    }

    pub(super) fn set_rate(&self, rate: f32) -> f32 {
        let clamped = clamp_rate(rate);
        self.rate_bits.store(clamped.to_bits(), Ordering::Release);
        clamped
    }

    pub(super) fn set_position(&self, at: Duration) {
        let ms = u64::try_from(at.as_millis()).unwrap_or(u64::MAX);
        self.position_ms.store(ms, Ordering::Release);
    }

    pub(super) fn set_buffering(&self, buffering: bool, buffered: Duration) {
        let prev_buf = self.buffering.swap(buffering, Ordering::AcqRel);
        let ms = u64::try_from(buffered.as_millis()).unwrap_or(u64::MAX);
        self.buffered_ms.store(ms, Ordering::Release);
        if prev_buf != buffering {
            self.signal();
        }
    }

    pub(super) fn set_scrub(&self, position: Duration) -> u64 {
        let duration_ms = self.duration_ms.load(Ordering::Acquire);
        let ms = u64::try_from(position.as_millis())
            .unwrap_or(duration_ms)
            .min(duration_ms);
        let mut scrub = self.scrub.lock().unwrap_or_else(PoisonError::into_inner);
        scrub.generation = scrub.generation.wrapping_add(1);
        scrub.position_ms = Some(ms);
        scrub.generation
    }

    pub(super) fn scrub_position_ms(&self) -> Option<u64> {
        self.scrub
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .position_ms
    }

    pub(super) fn clear_scrub_if(&self, generation: u64) {
        let mut scrub = self.scrub.lock().unwrap_or_else(PoisonError::into_inner);
        if scrub.generation == generation {
            scrub.position_ms = None;
        }
    }

    pub(super) fn set_error(&self, message: String) {
        self.playing.store(false, Ordering::Release);
        self.buffering.store(false, Ordering::Release);
        *self.error.lock().unwrap_or_else(PoisonError::into_inner) = Some(message);
        self.signal();
    }

    pub(super) fn clear_error(&self) {
        *self.error.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub(super) fn has_error(&self) -> bool {
        self.error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    pub(super) fn error_message(&self) -> Option<String> {
        self.error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(super) fn set_active_audio_track(&self, active: Option<usize>) {
        self.catalog
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active_audio_track = active;
    }

    pub(super) fn subtitle_snapshot(
        &self,
        position: Duration,
    ) -> (Vec<SubtitleTrackInfo>, Option<usize>, Vec<String>) {
        let bank = self
            .subtitles
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (bank.tracks(), bank.active(), bank.lines_at(position))
    }

    pub(super) fn signal(&self) {
        if let Some(notify) = &self.notify {
            notify();
        }
        let mut watchers = self.watchers.lock().unwrap_or_else(PoisonError::into_inner);
        watchers.retain(|tx| !tx.is_closed());
        for tx in watchers.iter() {
            let _ = tx.try_send(());
        }
    }
}

pub(super) fn clamp_volume(volume: f32) -> f32 {
    if volume.is_finite() {
        volume.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub(super) fn describe_audio_tracks(tracks: &[AudioTrack]) -> Vec<AudioTrackInfo> {
    tracks
        .iter()
        .enumerate()
        .map(|(index, track)| {
            let codec = track.codec.name().to_owned();
            let base = match (&track.title, &track.language) {
                (Some(title), Some(lang)) if !title.is_empty() && !lang.is_empty() => {
                    format!("{title} ({lang})")
                }
                (Some(title), _) if !title.is_empty() => title.clone(),
                (_, Some(lang)) if !lang.is_empty() => lang.clone(),
                _ => format!("Track {}", index + 1),
            };
            AudioTrackInfo {
                index,
                label: format!("{base} · {codec}"),
                language: track.language.clone(),
                codec,
                channels: track.channels,
            }
        })
        .collect()
}

struct Worker<R: MediaStream> {
    index: MediaIndex,
    stream: R,
    media_name: String,
    pusher: FramePusher,
    shared: Arc<SharedState>,
    commands: Receiver<Command>,
    queued_commands: VecDeque<Command>,
    decoder: Box<dyn Decoder>,
    decoder_gen: u64,
    release_tx: Sender<(u64, usize)>,
    release_rx: Receiver<(u64, usize)>,
    audio_track: Option<usize>,
    audio_decoder: Option<AudioDecoder>,
    audio_output: Option<AudioOutput>,
    video_cursor: usize,
    audio_cursor: usize,
    pending_frame: Option<(usize, u64)>,
    playing: bool,
    stopped: bool,
    eof_flushed: bool,
    clock: PlaybackClock,
    last_notify: Instant,
    packet_buf: Vec<u8>,
    audio_buf: Vec<u8>,
    pcm_buf: Vec<f32>,
    shm_buf: Vec<u8>,
}

pub(super) struct RunOptions {
    pub media_name: String,
    pub start_at: Duration,
    pub auto_play: bool,
}

pub(super) fn apply_mute_command(
    shared: &SharedState,
    audio_output: Option<&AudioOutput>,
    muted: bool,
) {
    shared.muted.store(muted, Ordering::Release);
    if let Some(output) = audio_output {
        output.set_muted(muted);
    }
    shared.signal();
}

pub(super) fn apply_volume_command(
    shared: &SharedState,
    audio_output: Option<&AudioOutput>,
    volume: f32,
) {
    let clamped = shared.set_volume(volume);
    if let Some(output) = audio_output {
        output.set_volume(clamped);
    }
    shared.signal();
}

pub(super) fn apply_rate_command(
    shared: &SharedState,
    clock: &mut PlaybackClock,
    audio_output: Option<&AudioOutput>,
    rate: f32,
) {
    let clamped = shared.set_rate(rate);
    clock.set_rate(clamped, Instant::now());
    if let Some(output) = audio_output {
        output.set_rate(clamped);
    }
    shared.signal();
}

pub(super) fn run<R: MediaStream>(
    index: MediaIndex,
    mut stream: R,
    pusher: FramePusher,
    shared: Arc<SharedState>,
    commands: Receiver<Command>,
    options: RunOptions,
) {
    let mut first_packet = Vec::new();
    if let Err(error) = index.read_video_packet(&mut stream, 0, true, &mut first_packet) {
        tracing::warn!("failed reading initial video frame: {error}");
        shared.set_error(error.to_string());
        return;
    }
    let decoder = match open_hardware_first(&index, &first_packet) {
        Ok(decoder) => decoder,
        Err(error) => {
            tracing::warn!("no video decoder available: {error}");
            shared.set_error(error.to_string());
            return;
        }
    };
    let start_at = options.start_at;
    let auto_play = options.auto_play;
    let mut worker = init_worker(index, stream, decoder, pusher, shared, commands, options);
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

fn init_worker<R: MediaStream>(
    index: MediaIndex,
    mut stream: R,
    decoder: Box<dyn Decoder>,
    pusher: FramePusher,
    shared: Arc<SharedState>,
    commands: Receiver<Command>,
    options: RunOptions,
) -> Worker<R> {
    let (audio_track, audio_decoder, audio_output, audio_cursor) =
        open_audio_track(&index, &mut stream, 0, &options.media_name, &shared);
    shared
        .has_audio
        .store(audio_output.is_some(), Ordering::Release);
    shared.set_active_audio_track(audio_track);
    let (release_tx, release_rx) = mpsc::channel();
    let now = Instant::now();
    let mut clock = PlaybackClock::new(Duration::ZERO);
    clock.set_rate(shared.rate(), now);
    Worker {
        index,
        stream,
        media_name: options.media_name,
        pusher,
        shared,
        commands,
        queued_commands: VecDeque::new(),
        decoder,
        decoder_gen: 1,
        release_tx,
        release_rx,
        audio_track,
        audio_decoder,
        audio_output,
        video_cursor: 0,
        audio_cursor,
        pending_frame: None,
        playing: false,
        stopped: false,
        eof_flushed: false,
        clock,
        last_notify: now,
        packet_buf: Vec::new(),
        audio_buf: Vec::new(),
        pcm_buf: Vec::new(),
        shm_buf: Vec::new(),
    }
}

pub(super) fn open_hardware_first(
    index: &MediaIndex,
    first_keyframe: &[u8],
) -> Result<Box<dyn Decoder>, VideoError> {
    let video = &index.video;
    let size = (video.width, video.height);
    let largest = video.largest_packet_bytes();
    open_decoder_for(video.codec, size, largest, first_keyframe)
}

pub(super) fn open_decoder_for(
    codec: meridian_video::container::VideoCodec,
    size: (u32, u32),
    largest: usize,
    first_keyframe: &[u8],
) -> Result<Box<dyn Decoder>, VideoError> {
    if let Some(nal_codec) = codec.as_nal_codec() {
        if let Ok(v4l2) = V4l2::open(nal_codec, size, largest) {
            return Ok(Box::new(v4l2));
        }
        if let Some(vulkan) = open_vulkan_decoder(nal_codec, first_keyframe, largest, Output::Yuv) {
            return Ok(Box::new(vulkan));
        }
    }
    Ok(Box::new(
        CpuDecoder::open(codec, size).map_err(|err| VideoError::Decode(ArcError::new(err)))?,
    ))
}

pub(super) fn open_vulkan_decoder(
    codec: meridian_video::nal::Codec,
    first_keyframe: &[u8],
    largest: usize,
    output: Output,
) -> Option<VideoDecoder> {
    let entries = fs::read_dir("/dev/dri").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("renderD") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(gpu) = Gpu::open(meta.rdev()) else {
            continue;
        };
        let Some(decoding) = gpu.decoding.as_ref() else {
            continue;
        };
        let supported = match codec {
            meridian_video::nal::Codec::H265 => decoding.h265,
            meridian_video::nal::Codec::H264 => decoding.h264,
        };
        if !supported {
            continue;
        }
        if let Ok(decoder) = VideoDecoder::new_for(codec, &gpu, first_keyframe, largest, output) {
            return Some(decoder);
        }
    }
    None
}

fn open_audio_track<R: MediaStream>(
    index: &MediaIndex,
    stream: &mut R,
    track_idx: usize,
    media_name: &str,
    shared: &SharedState,
) -> (
    Option<usize>,
    Option<AudioDecoder>,
    Option<AudioOutput>,
    usize,
) {
    let Some(track) = index.audio.get(track_idx) else {
        return (None, None, None, 0);
    };
    let mut decoder = match AudioDecoder::open(track) {
        Ok(decoder) => decoder,
        Err(error) => {
            tracing::warn!("playing video without sound: {error}");
            return (None, None, None, 0);
        }
    };
    let mut initial_pcm = Vec::new();
    let mut cursor = 0usize;
    if !track.samples.is_empty() {
        let mut pkt = Vec::new();
        if index
            .read_audio_packet(stream, track_idx, 0, &mut pkt)
            .is_ok()
        {
            cursor = 1;
            let _ = decoder.decode(&pkt, &mut initial_pcm);
        }
    }
    match AudioOutput::start(media_name, decoder.sample_rate(), decoder.channels(), true) {
        Ok(output) => {
            output.set_muted(shared.muted.load(Ordering::Acquire));
            output.set_volume(shared.volume());
            output.set_rate(shared.rate());
            if !initial_pcm.is_empty() {
                output.push(&initial_pcm);
            }
            (Some(track_idx), Some(decoder), Some(output), cursor)
        }
        Err(error) => {
            tracing::warn!("PipeWire audio sink unavailable, playing silently: {error}");
            (None, None, None, 0)
        }
    }
}

impl<R: MediaStream> Worker<R> {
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

    fn update_buffering(&self) {
        if let Some((buffering, buffered)) = self.stream.buffering_snapshot(self.index.duration()) {
            self.shared.set_buffering(buffering, buffered);
        }
    }

    fn event_loop(&mut self) {
        while !self.stopped && self.pusher.is_connected() {
            self.reclaim_released();
            self.update_buffering();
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
        if late > LATE_DROP_THRESHOLD && self.video_cursor < self.index.video.samples.len() {
            let _ = self.decoder.give_back(slot);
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
        let batch = coalesce_commands(&mut self.queued_commands);
        for cmd in batch {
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
                apply_mute_command(&self.shared, self.audio_output.as_ref(), muted);
                true
            }
            Command::SetVolume(volume) => {
                apply_volume_command(&self.shared, self.audio_output.as_ref(), volume);
                true
            }
            Command::SetRate(rate) => {
                apply_rate_command(
                    &self.shared,
                    &mut self.clock,
                    self.audio_output.as_ref(),
                    rate,
                );
                true
            }
            Command::SelectAudioTrack(track_idx) => {
                self.switch_audio_track(track_idx);
                true
            }
            #[cfg(feature = "streaming")]
            Command::SelectQuality(_) => true,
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

    fn switch_audio_track(&mut self, track_idx: usize) {
        if track_idx >= self.index.audio.len() || self.audio_track == Some(track_idx) {
            return;
        }
        let current_pos = self.master_clock();
        self.audio_decoder = None;
        self.audio_output = None;
        let (active, decoder, output, _) = open_audio_track(
            &self.index,
            &mut self.stream,
            track_idx,
            &self.media_name,
            &self.shared,
        );
        self.audio_track = active;
        self.audio_decoder = decoder;
        self.audio_output = output;
        if let Some(track) = active.and_then(|idx| self.index.audio.get(idx)) {
            self.audio_cursor = track.sample_index_at(current_pos);
        } else {
            self.audio_cursor = 0;
        }
        if let Some(audio_dec) = &mut self.audio_decoder {
            audio_dec.reset();
        }
        if let Some(audio_out) = &self.audio_output {
            audio_out.reset(current_pos);
            audio_out.set_paused(!self.playing);
        }
        self.shared
            .has_audio
            .store(self.audio_output.is_some(), Ordering::Release);
        self.shared.set_active_audio_track(active);
        self.shared.signal();
    }

    fn finish_playback(&mut self) {
        let now = Instant::now();
        self.playing = false;
        self.clock.seek(self.index.duration(), now);
        self.clock.pause(now);
        self.shared.ended.store(true, Ordering::Release);
        self.shared.playing.store(false, Ordering::Release);
        self.shared.set_position(self.index.duration());
        if let Some(output) = &self.audio_output {
            output.set_paused(true);
        }
        self.shared.signal();
    }

    fn finish_scrub(&self, scrub_gen: Option<u64>) {
        if let Some(generation) = scrub_gen {
            self.shared.clear_scrub_if(generation);
        }
    }

    fn seek_to(&mut self, target: Duration, scrub_gen: Option<u64>) {
        let clamped = target.min(self.index.duration());
        self.shared.ended.store(false, Ordering::Release);
        self.shared.clear_error();
        if let Some((slot, _)) = self.pending_frame.take() {
            let _ = self.decoder.give_back(slot);
        }
        self.reclaim_released();
        let Some(key_idx) = self.index.video.keyframe_index_at(clamped) else {
            self.finish_scrub(scrub_gen);
            return;
        };
        if !self.reopen_decoder_at(key_idx, scrub_gen) {
            return;
        }
        self.reset_cursors_for_seek(key_idx, clamped);
        self.present_seek_frame(clamped, scrub_gen);
    }

    fn reopen_decoder_at(&mut self, key_idx: usize, scrub_gen: Option<u64>) -> bool {
        if let Err(error) =
            self.index
                .read_video_packet(&mut self.stream, key_idx, true, &mut self.packet_buf)
        {
            tracing::warn!("seek read failed: {error}");
            self.playing = false;
            self.finish_scrub(scrub_gen);
            self.shared.set_error(error.to_string());
            return false;
        }
        match open_hardware_first(&self.index, &self.packet_buf) {
            Ok(decoder) => {
                self.decoder = decoder;
                self.decoder_gen = self.decoder_gen.wrapping_add(1);
                self.pusher.invalidate_slots();
                true
            }
            Err(error) => {
                tracing::warn!("cannot reopen video decoder for seek: {error}");
                self.playing = false;
                self.stopped = true;
                self.finish_scrub(scrub_gen);
                self.shared.set_error(error.to_string());
                false
            }
        }
    }

    fn reset_cursors_for_seek(&mut self, key_idx: usize, clamped: Duration) {
        self.video_cursor = key_idx;
        self.eof_flushed = false;
        if let Some(audio) = self.audio_track.and_then(|idx| self.index.audio.get(idx)) {
            self.audio_cursor = audio.sample_index_at(clamped);
        }
        if let Some(audio_dec) = &mut self.audio_decoder {
            audio_dec.reset();
        }
        if let Some(audio_out) = &self.audio_output {
            audio_out.reset(clamped);
        }
        self.clock.seek(clamped, Instant::now());
    }

    fn present_seek_frame(&mut self, clamped: Duration, scrub_gen: Option<u64>) {
        let mut shown = None;
        while let Some((slot, pts_us)) = self.decode_next_frame() {
            let pts = Duration::from_micros(pts_us);
            if let Some(prev) = shown.replace((slot, pts)) {
                let _ = self.decoder.give_back(prev.0);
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
        self.finish_scrub(scrub_gen);
        self.shared.signal();
    }

    fn master_clock(&mut self) -> Duration {
        let now = Instant::now();
        let audio_eof = self
            .audio_track
            .and_then(|idx| self.index.audio.get(idx))
            .is_none_or(|track| self.audio_cursor >= track.samples.len());
        if let Some(output) = &self.audio_output
            && output.is_alive()
            && !(audio_eof && output.queued_duration().is_zero())
        {
            let pos = output.position();
            self.clock.seek(pos, now);
            return pos;
        }
        self.clock.position(now)
    }

    fn pump_audio(&mut self) {
        let (Some(track_idx), Some(decoder), Some(output)) = (
            self.audio_track,
            self.audio_decoder.as_mut(),
            self.audio_output.as_ref(),
        ) else {
            return;
        };
        let Some(track) = self.index.audio.get(track_idx) else {
            return;
        };
        let sample_count = track.samples.len();
        while output.queued_duration() < AUDIO_LEAD_TARGET && self.audio_cursor < sample_count {
            if self
                .index
                .read_audio_packet(
                    &mut self.stream,
                    track_idx,
                    self.audio_cursor,
                    &mut self.audio_buf,
                )
                .is_err()
            {
                break;
            }
            self.audio_cursor += 1;
            self.pcm_buf.clear();
            if decoder.decode(&self.audio_buf, &mut self.pcm_buf).is_ok()
                && !self.pcm_buf.is_empty()
            {
                output.push(&self.pcm_buf);
            }
        }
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

    fn record_decode_error(&self, error: &DecodeError) {
        if matches!(error, DecodeError::SizeChanged) {
            tracing::warn!("video stream changed dimensions mid-file");
        } else {
            tracing::warn!("video decode error: {error}");
        }
        self.shared.set_error(error.to_string());
    }

    fn take_decoded_frame(&mut self) -> TakeOutcome {
        match self.decoder.take() {
            Ok(Some((slot, pts_us))) => TakeOutcome::Frame(slot, pts_us),
            Ok(None) => TakeOutcome::Pending,
            Err(error) => {
                self.record_decode_error(&error);
                TakeOutcome::Failed
            }
        }
    }

    fn feed_next_sample(&mut self) -> bool {
        let sample = self.index.video.samples[self.video_cursor];
        let include_sets = self.video_cursor == 0 || sample.keyframe;
        if let Err(error) = self.index.read_video_packet(
            &mut self.stream,
            self.video_cursor,
            include_sets,
            &mut self.packet_buf,
        ) {
            tracing::warn!("video packet read failed: {error}");
            self.shared.set_error(error.to_string());
            return false;
        }
        let pts_us = u64::try_from(sample.pts.as_micros()).unwrap_or(u64::MAX);
        match self.decoder.feed(pts_us, &self.packet_buf) {
            Ok(Fed::Accepted | Fed::Skipped) => {
                self.video_cursor += 1;
                true
            }
            Ok(Fed::Full) => {
                if self.decoder.ready_on().is_some() {
                    let _ = self.poll_decoder(FEED_FULL_POLL_SLICE);
                } else if let Ok((gen_id, slot)) =
                    self.release_rx.recv_timeout(Duration::from_millis(5))
                    && gen_id == self.decoder_gen
                {
                    let _ = self.decoder.give_back(slot);
                }
                true
            }
            Err(error) => {
                self.record_decode_error(&error);
                false
            }
        }
    }

    fn drain_eof_frame(&mut self) -> Option<(usize, u64)> {
        self.decoder.ready_on()?;
        let deadline = Instant::now() + EOF_DRAIN_DEADLINE;
        let mut empty_wakeups = 0u32;
        loop {
            if self.should_abort_decode() {
                return None;
            }
            let remaining = deadline.checked_duration_since(Instant::now())?;
            let revents = match self.poll_decoder(remaining.min(EOF_POLL_SLICE)) {
                PollOutcome::NoFd | PollOutcome::Failed => return None,
                PollOutcome::Timeout => {
                    empty_wakeups = 0;
                    None
                }
                PollOutcome::Ready(flags) => Some(flags),
            };
            self.reclaim_released();
            match self.take_decoded_frame() {
                TakeOutcome::Frame(slot, pts_us) => return Some((slot, pts_us)),
                TakeOutcome::Failed => return None,
                TakeOutcome::Pending => {}
            }
            if let Some(flags) = revents {
                if flags.intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL) {
                    return None;
                }
                empty_wakeups += 1;
                if empty_wakeups >= MAX_EMPTY_EOF_WAKEUPS {
                    return None;
                }
            }
        }
    }

    fn decode_next_frame(&mut self) -> Option<(usize, u64)> {
        loop {
            if self.should_abort_decode() {
                return None;
            }
            self.reclaim_released();
            match self.take_decoded_frame() {
                TakeOutcome::Frame(slot, pts_us) => return Some((slot, pts_us)),
                TakeOutcome::Failed => return None,
                TakeOutcome::Pending => {}
            }
            if self.video_cursor < self.index.video.samples.len() {
                if !self.feed_next_sample() {
                    return None;
                }
            } else if !self.eof_flushed {
                self.eof_flushed = true;
                if let Err(error) = self.decoder.flush() {
                    self.record_decode_error(&error);
                    return None;
                }
            } else {
                return self.drain_eof_frame();
            }
        }
    }

    fn poll_decoder(&self, timeout: Duration) -> PollOutcome {
        let Some(fd) = self.decoder.ready_on() else {
            return PollOutcome::NoFd;
        };
        let mut pfd = [PollFd::new(&fd, self.decoder.ready_for() | PollFlags::ERR)];
        let spec = rustix::time::Timespec {
            tv_sec: i64::try_from(timeout.as_secs()).unwrap_or(0),
            tv_nsec: i64::from(timeout.subsec_nanos()),
        };
        match poll(&mut pfd, Some(&spec)) {
            Ok(ready) if ready > 0 => PollOutcome::Ready(pfd[0].revents()),
            Ok(_) | Err(rustix::io::Errno::INTR) => PollOutcome::Timeout,
            Err(err) => {
                tracing::debug!(%err, "polling video decoder failed");
                PollOutcome::Failed
            }
        }
    }

    fn reclaim_released(&mut self) {
        while let Ok((gen_id, slot)) = self.release_rx.try_recv() {
            if gen_id == self.decoder_gen {
                let _ = self.decoder.give_back(slot);
            }
        }
    }

    fn push_slot(&mut self, slot: usize) {
        push_decoded_slot(
            &mut *self.decoder,
            slot,
            self.decoder_gen,
            &self.pusher,
            &self.release_tx,
            &mut self.shm_buf,
        );
    }
}

pub(super) fn push_decoded_slot(
    decoder: &mut dyn Decoder,
    slot: usize,
    decoder_gen: u64,
    pusher: &FramePusher,
    release_tx: &Sender<(u64, usize)>,
    shm_buf: &mut Vec<u8>,
) {
    match decoder.buffers() {
        DecodeBuffers::Dmabuf(planes_list) => {
            let Some(planes) = planes_list.get(slot) else {
                let _ = decoder.give_back(slot);
                return;
            };
            match clone_owned_dmabuf(planes) {
                Ok(dmabuf) => {
                    let tx = release_tx.clone();
                    let slot_key = (decoder_gen << 16) | (slot as u64 & 0xffff);
                    let delivered = pusher.push_dmabuf_slot(slot_key, dmabuf, None, move || {
                        let _ = tx.send((decoder_gen, slot));
                    });
                    if !delivered {
                        let _ = decoder.give_back(slot);
                    }
                }
                Err(error) => {
                    tracing::warn!("failed duplicating dmabuf planes: {error}");
                    let _ = decoder.give_back(slot);
                }
            }
        }
        DecodeBuffers::Shm(buffers) => {
            if let Some(shm) = buffers.get(slot) {
                let total = (shm.stride as usize).saturating_mul(shm.height as usize);
                shm_buf.resize(total, 0);
                if shm.read_into(shm_buf).is_ok() {
                    set_opaque_alpha_in_place(shm_buf);
                    pusher.push_pixels(shm.width, shm.height, shm.stride, shm_buf.clone());
                }
            }
            let _ = decoder.give_back(slot);
        }
    }
}

pub(super) fn coalesce_commands(queue: &mut VecDeque<Command>) -> Vec<Command> {
    let mut out: Vec<Command> = Vec::with_capacity(queue.len());
    while let Some(cmd) = queue.pop_front() {
        match cmd {
            Command::Stop => {
                queue.clear();
                return vec![Command::Stop];
            }
            Command::Seek(_, _) => {
                out.retain(|existing| !matches!(existing, Command::Seek(_, _)));
                out.push(cmd);
            }
            Command::SetVolume(_) => {
                out.retain(|existing| !matches!(existing, Command::SetVolume(_)));
                out.push(cmd);
            }
            other => out.push(other),
        }
    }
    out
}

fn clone_owned_dmabuf(planes: &Planes) -> std::io::Result<OwnedDmabuf> {
    let mut owned = Vec::with_capacity(planes.planes.len());
    for (fd, offset, stride) in &planes.planes {
        owned.push(OwnedDmabufPlane {
            fd: fd.try_clone()?,
            offset: *offset,
            stride: *stride,
        });
    }
    Ok(OwnedDmabuf {
        width: planes.width,
        height: planes.height,
        fourcc: planes.fourcc,
        modifier: planes.modifier,
        planes: owned,
        encoding: ColorEncoding::LIMITED_BT709,
    })
}

pub(super) fn set_opaque_alpha_in_place(bytes: &mut [u8]) {
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel[3] = 0xff;
    }
}

pub(super) fn bgrx_to_rgba_in_place(bytes: &mut [u8]) {
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        pixel[3] = 0xff;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_commands_drops_superseded_seeks_volumes_and_short_circuits_stop() {
        let mut queue = VecDeque::from([
            Command::Seek(Duration::from_secs(1), 1),
            Command::SetVolume(0.2),
            Command::SetMuted(true),
            Command::SetVolume(0.8),
            Command::Seek(Duration::from_secs(5), 2),
            Command::Seek(Duration::from_secs(9), 3),
        ]);
        let drained = coalesce_commands(&mut queue);
        assert_eq!(drained.len(), 3);
        assert!(matches!(drained[0], Command::SetMuted(true)));
        assert!(matches!(drained[1], Command::SetVolume(v) if (v - 0.8).abs() < 1e-6));
        assert!(matches!(drained[2], Command::Seek(d, 3) if d == Duration::from_secs(9)));

        let mut stopping = VecDeque::from([
            Command::Seek(Duration::from_secs(3), 4),
            Command::Stop,
            Command::Play,
        ]);
        let drained = coalesce_commands(&mut stopping);
        assert_eq!(drained.len(), 1);
        assert!(matches!(drained[0], Command::Stop));
    }

    #[test]
    fn bgrx_and_alpha_helpers_preserve_channel_order() {
        let mut bgrx = [0x10u8, 0x20, 0x30, 0x00, 0xaa, 0xbb, 0xcc, 0x05];
        bgrx_to_rgba_in_place(&mut bgrx);
        assert_eq!(bgrx, [0x30, 0x20, 0x10, 0xff, 0xcc, 0xbb, 0xaa, 0xff]);

        let mut shm = [0x10u8, 0x20, 0x30, 0x00, 0xaa, 0xbb, 0xcc, 0x05];
        set_opaque_alpha_in_place(&mut shm);
        assert_eq!(shm, [0x10, 0x20, 0x30, 0xff, 0xaa, 0xbb, 0xcc, 0xff]);
    }

    #[test]
    fn shared_state_tracks_volume_rate_error_and_scrub() {
        let notified = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&notified);
        let shared = SharedState::new(
            (640, 360),
            Duration::from_secs(5),
            Vec::new(),
            Vec::new(),
            Some(Box::new(move || flag.store(true, Ordering::Release))),
        );
        shared.playing.store(true, Ordering::Release);
        assert!((shared.set_volume(1.8) - 1.0).abs() < f32::EPSILON);
        assert!((shared.set_volume(f32::NAN) - 0.0).abs() < f32::EPSILON);
        assert!((shared.set_volume(0.4) - 0.4).abs() < f32::EPSILON);
        assert!((shared.set_rate(4.0) - 2.0).abs() < f32::EPSILON);
        assert!((shared.set_rate(0.1) - 0.5).abs() < f32::EPSILON);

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

    struct TestHarness {
        _loop: meridian_loop::Loop,
        _sink: crate::image::FrameSink,
        cmd_tx: Sender<Command>,
        worker: Worker<File>,
    }

    fn make_test_worker(
        samples: Vec<meridian_video::mp4::VideoSample>,
        decoder: Box<dyn Decoder>,
    ) -> TestHarness {
        use std::io::Write;

        let event_loop = meridian_loop::Loop::new().expect("event loop");
        let sink = crate::image::FrameSink::headless();
        let pusher = sink.pusher();
        let mut file = tempfile::tempfile().expect("temp video file");
        file.write_all(&[0u8; 16]).expect("write sample bytes");
        let index = MediaIndex {
            video: meridian_video::container::MediaVideoTrack {
                codec: meridian_video::container::VideoCodec::H264,
                width: 16,
                height: 16,
                orientation: meridian_video::mp4::Orientation::Normal,
                nal_length_size: 0,
                parameter_sets: meridian_video::nal::ParameterSets::default(),
                parameter_sets_annex_b: Vec::new(),
                duration: Duration::from_secs(1),
                samples,
            },
            audio: Vec::new(),
        };
        let shared = Arc::new(SharedState::new(
            (16, 16),
            Duration::from_secs(1),
            Vec::new(),
            Vec::new(),
            None,
        ));
        shared.playing.store(true, Ordering::Release);
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let now = Instant::now();
        let mut clock = PlaybackClock::new(Duration::ZERO);
        clock.play(now);
        let worker = Worker {
            index,
            stream: file,
            media_name: "test".to_owned(),
            pusher,
            shared,
            commands: cmd_rx,
            queued_commands: VecDeque::new(),
            decoder,
            decoder_gen: 1,
            release_tx,
            release_rx,
            audio_track: None,
            audio_decoder: None,
            audio_output: None,
            video_cursor: 0,
            audio_cursor: 0,
            pending_frame: None,
            playing: true,
            stopped: false,
            eof_flushed: false,
            clock,
            last_notify: now,
            packet_buf: Vec::new(),
            audio_buf: Vec::new(),
            pcm_buf: Vec::new(),
            shm_buf: Vec::new(),
        };
        TestHarness {
            _loop: event_loop,
            _sink: sink,
            cmd_tx,
            worker,
        }
    }

    #[test]
    fn decode_next_frame_surfaces_take_error_instead_of_spinning() {
        use std::{
            io::Write,
            os::{
                fd::{AsFd, BorrowedFd},
                unix::net::UnixStream,
            },
        };

        struct ErroringTakeDecoder {
            reader: UnixStream,
            _writer: UnixStream,
            take_calls: usize,
        }

        impl Decoder for ErroringTakeDecoder {
            fn ready_on(&self) -> Option<BorrowedFd<'_>> {
                Some(self.reader.as_fd())
            }
            fn ready_for(&self) -> PollFlags {
                PollFlags::IN | PollFlags::PRI
            }
            fn feed(&mut self, _: u64, _: &[u8]) -> Result<Fed, DecodeError> {
                Ok(Fed::Full)
            }
            fn buffers(&self) -> DecodeBuffers<'_> {
                DecodeBuffers::Dmabuf(&[])
            }
            fn take(&mut self) -> Result<Option<(usize, u64)>, DecodeError> {
                self.take_calls += 1;
                assert!(self.take_calls <= 3);
                Err(DecodeError::SizeChanged)
            }
            fn give_back(&mut self, _: usize) -> Result<(), DecodeError> {
                Ok(())
            }
        }

        let (reader, mut writer) = UnixStream::pair().expect("socket pair");
        writer.write_all(&[1]).expect("assert ready event");
        let sample = meridian_video::mp4::VideoSample {
            offset: 0,
            size: 4,
            dts: Duration::ZERO,
            pts: Duration::ZERO,
            duration: Duration::from_millis(33),
            keyframe: true,
        };
        let mut harness = make_test_worker(
            vec![sample],
            Box::new(ErroringTakeDecoder {
                reader,
                _writer: writer,
                take_calls: 0,
            }),
        );
        assert_eq!(harness.worker.decode_next_frame(), None);
        assert!(harness.worker.shared.has_error());
    }

    #[test]
    fn decode_next_frame_drains_eof_past_single_poll_slice_and_non_frame_wakeup() {
        use std::{
            io::{Read, Write},
            os::{
                fd::{AsFd, BorrowedFd},
                unix::net::UnixStream,
            },
            thread,
        };

        struct AsyncDrainDecoder {
            reader: UnixStream,
            writer: Option<UnixStream>,
            signaler: Option<thread::JoinHandle<()>>,
        }

        impl Drop for AsyncDrainDecoder {
            fn drop(&mut self) {
                if let Some(handle) = self.signaler.take() {
                    let _ = handle.join();
                }
            }
        }

        impl Decoder for AsyncDrainDecoder {
            fn ready_on(&self) -> Option<BorrowedFd<'_>> {
                Some(self.reader.as_fd())
            }
            fn ready_for(&self) -> PollFlags {
                PollFlags::IN | PollFlags::PRI
            }
            fn feed(&mut self, _: u64, _: &[u8]) -> Result<Fed, DecodeError> {
                Ok(Fed::Accepted)
            }
            fn buffers(&self) -> DecodeBuffers<'_> {
                DecodeBuffers::Dmabuf(&[])
            }
            fn take(&mut self) -> Result<Option<(usize, u64)>, DecodeError> {
                let mut byte = [0u8; 1];
                match self.reader.read(&mut byte) {
                    Ok(1) => match byte[0] {
                        b'f' => Ok(Some((0, 42_000))),
                        b'x' => Err(DecodeError::Device {
                            what: "taking a decoded picture",
                            device: "test".to_owned(),
                            error: std::io::Error::other("decoder fault"),
                        }),
                        _ => Ok(None),
                    },
                    Ok(_) => Ok(None),
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
                    Err(err) => Err(DecodeError::Device {
                        what: "reading test decoder",
                        device: "test".to_owned(),
                        error: err,
                    }),
                }
            }
            fn give_back(&mut self, _: usize) -> Result<(), DecodeError> {
                Ok(())
            }
            fn flush(&mut self) -> Result<(), DecodeError> {
                if let Some(mut writer) = self.writer.take() {
                    self.signaler = Some(thread::spawn(move || {
                        let _ = writer.write_all(b"e");
                        thread::sleep(Duration::from_millis(55));
                        let _ = writer.write_all(b"f");
                        thread::sleep(Duration::from_millis(55));
                        let _ = writer.write_all(b"x");
                    }));
                }
                Ok(())
            }
        }

        let (reader, writer) = UnixStream::pair().expect("socket pair");
        reader.set_nonblocking(true).expect("nonblocking reader");
        let mut harness = make_test_worker(
            Vec::new(),
            Box::new(AsyncDrainDecoder {
                reader,
                writer: Some(writer),
                signaler: None,
            }),
        );
        assert_eq!(harness.worker.decode_next_frame(), Some((0, 42_000)));
        assert!(!harness.worker.shared.has_error());
        assert_eq!(harness.worker.decode_next_frame(), None);
        assert!(harness.worker.shared.has_error());
    }

    #[test]
    fn decode_next_frame_eof_drain_exits_on_seek_and_clean_eos() {
        use std::{
            os::{
                fd::{AsFd, BorrowedFd},
                unix::net::UnixStream,
            },
            thread,
        };

        struct IdleAsyncDecoder {
            reader: UnixStream,
            _writer: Option<UnixStream>,
        }

        impl Decoder for IdleAsyncDecoder {
            fn ready_on(&self) -> Option<BorrowedFd<'_>> {
                Some(self.reader.as_fd())
            }
            fn ready_for(&self) -> PollFlags {
                PollFlags::IN | PollFlags::PRI
            }
            fn feed(&mut self, _: u64, _: &[u8]) -> Result<Fed, DecodeError> {
                Ok(Fed::Accepted)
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
        }

        let (reader, writer) = UnixStream::pair().expect("socket pair");
        let mut seek_harness = make_test_worker(
            Vec::new(),
            Box::new(IdleAsyncDecoder {
                reader,
                _writer: Some(writer),
            }),
        );
        let tx = seek_harness.cmd_tx.clone();
        let sender = thread::spawn(move || {
            thread::sleep(Duration::from_millis(25));
            let _ = tx.send(Command::Seek(Duration::ZERO, 1));
        });
        let started = Instant::now();
        assert_eq!(seek_harness.worker.decode_next_frame(), None);
        sender.join().expect("seek sender");
        assert!(started.elapsed() < Duration::from_millis(250));
        assert!(!seek_harness.worker.stopped);
        assert!(seek_harness.worker.has_queued_seek());

        let (eos_reader, eos_writer) = UnixStream::pair().expect("eos socket pair");
        drop(eos_writer);
        let mut eos_harness = make_test_worker(
            Vec::new(),
            Box::new(IdleAsyncDecoder {
                reader: eos_reader,
                _writer: None,
            }),
        );
        let eos_started = Instant::now();
        assert_eq!(eos_harness.worker.decode_next_frame(), None);
        assert!(eos_started.elapsed() < Duration::from_millis(200));
        assert!(!eos_harness.worker.shared.has_error());
    }

    #[test]
    fn seek_to_preserves_newer_scrub_position() {
        use std::io::Write;

        struct StubDecoder;
        impl Decoder for StubDecoder {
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
                DecodeBuffers::Dmabuf(&[])
            }
            fn take(&mut self) -> Result<Option<(usize, u64)>, DecodeError> {
                Ok(None)
            }
            fn give_back(&mut self, _: usize) -> Result<(), DecodeError> {
                Ok(())
            }
        }

        let mut harness = make_test_worker(Vec::new(), Box::new(StubDecoder));
        if let Some(&codec) = meridian_video::live::supported_live_encoders().first() {
            let mut encoder = meridian_video::live::LiveVideoEncoder::open(
                meridian_video::live::LiveEncoderConfig {
                    codec,
                    width: 64,
                    height: 48,
                    fps: 30,
                    bitrate_bps: 250_000,
                },
            )
            .expect("encoder opens");
            let rgba = vec![96u8; 64 * 48 * 4];
            let frame0 = encoder
                .encode_rgba(&rgba, 64 * 4, Duration::ZERO)
                .expect("frame 0");
            encoder.request_keyframe();
            let frame1 = encoder
                .encode_rgba(&rgba, 64 * 4, Duration::from_millis(200))
                .expect("frame 1");
            let mut file = tempfile::tempfile().expect("temp media file");
            file.write_all(&frame0.data).expect("write 0");
            let offset1 = frame0.data.len() as u64;
            file.write_all(&frame1.data).expect("write 1");
            harness.worker.stream = file;
            harness.worker.index.video.codec = codec;
            harness.worker.index.video.width = 64;
            harness.worker.index.video.height = 48;
            harness.worker.index.video.samples = vec![
                meridian_video::mp4::VideoSample {
                    offset: 0,
                    size: frame0.data.len() as u32,
                    dts: Duration::ZERO,
                    pts: Duration::ZERO,
                    duration: Duration::from_millis(200),
                    keyframe: true,
                },
                meridian_video::mp4::VideoSample {
                    offset: offset1,
                    size: frame1.data.len() as u32,
                    dts: Duration::from_millis(200),
                    pts: Duration::from_millis(200),
                    duration: Duration::from_millis(800),
                    keyframe: true,
                },
            ];
        }

        let gen_first = harness.worker.shared.set_scrub(Duration::from_millis(200));
        let _gen_drag = harness.worker.shared.set_scrub(Duration::from_millis(800));
        harness
            .worker
            .seek_to(Duration::from_millis(200), Some(gen_first));
        assert_eq!(harness.worker.shared.scrub_position_ms(), Some(800));

        let gen_aba_old = harness.worker.shared.set_scrub(Duration::from_millis(200));
        let gen_aba_new = harness.worker.shared.set_scrub(Duration::from_millis(200));
        harness
            .worker
            .seek_to(Duration::from_millis(200), Some(gen_aba_old));
        assert_eq!(harness.worker.shared.scrub_position_ms(), Some(200));

        harness
            .worker
            .seek_to(Duration::from_millis(200), Some(gen_aba_new));
        assert_eq!(harness.worker.shared.scrub_position_ms(), None);
    }

    #[test]
    fn worker_command_updates_volume_and_rate_and_clamps() {
        struct StubDecoder;
        impl Decoder for StubDecoder {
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
                DecodeBuffers::Dmabuf(&[])
            }
            fn take(&mut self) -> Result<Option<(usize, u64)>, DecodeError> {
                Ok(None)
            }
            fn give_back(&mut self, _: usize) -> Result<(), DecodeError> {
                Ok(())
            }
        }

        let mut harness = make_test_worker(Vec::new(), Box::new(StubDecoder));
        assert!(harness.worker.handle_command(Command::SetVolume(0.35)));
        assert!((harness.worker.shared.volume() - 0.35).abs() < 1e-6);
        assert!(harness.worker.handle_command(Command::SetMuted(true)));
        assert!(harness.worker.shared.muted.load(Ordering::Acquire));
        assert!(
            (harness.worker.shared.volume() - 0.35).abs() < 1e-6,
            "muting must preserve volume"
        );
        assert!(harness.worker.handle_command(Command::SetRate(1.5)));
        assert!((harness.worker.shared.rate() - 1.5).abs() < 1e-6);
        assert!((harness.worker.clock.rate() - 1.5).abs() < 1e-6);
    }
}
