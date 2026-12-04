//! Background decode, A/V clock synchronization, and frame delivery worker for
//! [`super::VideoPlayer`].

use std::{
    collections::VecDeque,
    fs::{self, File},
    os::unix::fs::MetadataExt,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    },
    time::{Duration, Instant},
};

use meridian_video::{
    audio::{AudioDecoder, AudioOutput},
    container::MediaIndex,
    decode::{DecodeBuffers, DecodeError, Decoder, Fed, cpu::CpuDecoder, v4l2::V4l2},
    gpu::{Gpu, Planes},
    video_decode::{Output, VideoDecoder},
};
use rustix::event::{PollFd, PollFlags, poll};

use crate::image::{ColorEncoding, FramePusher, OwnedDmabuf, OwnedDmabufPlane};

use super::VideoError;

const AUDIO_LEAD_TARGET: Duration = Duration::from_millis(200);
const LATE_DROP_THRESHOLD: Duration = Duration::from_millis(80);
const SLEEP_SLICE: Duration = Duration::from_millis(12);
const NOTIFY_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Clone, Copy)]
pub(super) enum Command {
    Play,
    Pause,
    Seek(Duration),
    SetMuted(bool),
    Stop,
}

pub(super) const NO_SCRUB: u64 = u64::MAX;

pub(super) struct SharedState {
    pub playing: AtomicBool,
    pub ended: AtomicBool,
    pub muted: AtomicBool,
    pub has_audio: AtomicBool,
    pub position_ms: AtomicU64,
    pub scrub_ms: AtomicU64,
    pub duration_ms: AtomicU64,
    pub error: Mutex<Option<String>>,
    pub notify: Option<Box<dyn Fn() + Send + Sync>>,
}

impl SharedState {
    pub(super) fn set_position(&self, at: Duration) {
        let ms = u64::try_from(at.as_millis()).unwrap_or(u64::MAX);
        self.position_ms.store(ms, Ordering::Release);
    }

    pub(super) fn set_error(&self, message: String) {
        self.playing.store(false, Ordering::Release);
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

    pub(super) fn signal(&self) {
        if let Some(notify) = &self.notify {
            notify();
        }
    }
}

struct Worker {
    index: MediaIndex,
    file: File,
    pusher: FramePusher,
    shared: Arc<SharedState>,
    commands: Receiver<Command>,
    queued_commands: VecDeque<Command>,
    decoder: Box<dyn Decoder>,
    decoder_gen: u64,
    release_tx: Sender<(u64, usize)>,
    release_rx: Receiver<(u64, usize)>,
    audio_decoder: Option<AudioDecoder>,
    audio_output: Option<AudioOutput>,
    video_cursor: usize,
    audio_cursor: usize,
    pending_frame: Option<(usize, u64)>,
    playing: bool,
    stopped: bool,
    eof_flushed: bool,
    clock_origin: Duration,
    clock_started: Instant,
    last_notify: Instant,
    packet_buf: Vec<u8>,
    audio_buf: Vec<u8>,
    pcm_buf: Vec<f32>,
    shm_buf: Vec<u8>,
}

pub(super) fn run(
    index: MediaIndex,
    mut file: File,
    pusher: FramePusher,
    shared: Arc<SharedState>,
    commands: Receiver<Command>,
    media_name: &str,
) {
    let mut first_packet = Vec::new();
    if let Err(error) = index.read_video_packet(&mut file, 0, true, &mut first_packet) {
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
    let (audio_decoder, audio_output, initial_audio_cursor) =
        open_audio(&index, &mut file, media_name);
    shared
        .has_audio
        .store(audio_output.is_some(), Ordering::Release);

    let (release_tx, release_rx) = mpsc::channel();
    let now = Instant::now();
    let mut worker = Worker {
        index,
        file,
        pusher,
        shared,
        commands,
        queued_commands: VecDeque::new(),
        decoder,
        decoder_gen: 1,
        release_tx,
        release_rx,
        audio_decoder,
        audio_output,
        video_cursor: 0,
        audio_cursor: initial_audio_cursor,
        pending_frame: None,
        playing: false,
        stopped: false,
        eof_flushed: false,
        clock_origin: Duration::ZERO,
        clock_started: now,
        last_notify: now,
        packet_buf: Vec::new(),
        audio_buf: Vec::new(),
        pcm_buf: Vec::new(),
        shm_buf: Vec::new(),
    };
    worker.present_initial_frame();
    worker.event_loop();
}

pub(super) fn open_hardware_first(
    index: &MediaIndex,
    first_keyframe: &[u8],
) -> Result<Box<dyn Decoder>, VideoError> {
    let video = &index.video;
    let size = (video.width, video.height);
    let largest = video.largest_packet_bytes();
    if let Some(nal_codec) = video.codec.as_nal_codec() {
        if let Ok(v4l2) = V4l2::open(nal_codec, size, largest) {
            return Ok(Box::new(v4l2));
        }
        if let Some(vulkan) = open_vulkan_decoder(nal_codec, first_keyframe, largest, Output::Yuv) {
            return Ok(Box::new(vulkan));
        }
    }
    Ok(Box::new(CpuDecoder::open(video.codec, size)?))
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

fn open_audio(
    index: &MediaIndex,
    file: &mut File,
    media_name: &str,
) -> (Option<AudioDecoder>, Option<AudioOutput>, usize) {
    let Some(track) = index.audio.as_ref() else {
        return (None, None, 0);
    };
    let mut decoder = match AudioDecoder::open(track) {
        Ok(decoder) => decoder,
        Err(error) => {
            tracing::warn!("playing video without sound: {error}");
            return (None, None, 0);
        }
    };
    // Decode the first packet before starting PipeWire so HE-AAC/SBR updates
    // `sample_rate` and `channels` before the stream format is fixed.
    let mut initial_pcm = Vec::new();
    let mut cursor = 0usize;
    if !track.samples.is_empty() {
        let mut pkt = Vec::new();
        if index.read_audio_packet(file, 0, &mut pkt).is_ok() {
            cursor = 1;
            let _ = decoder.decode(&pkt, &mut initial_pcm);
        }
    }
    match AudioOutput::start(media_name, decoder.sample_rate(), decoder.channels(), true) {
        Ok(output) => {
            if !initial_pcm.is_empty() {
                output.push(&initial_pcm);
            }
            (Some(decoder), Some(output), cursor)
        }
        Err(error) => {
            tracing::warn!("PipeWire audio sink unavailable, playing silently: {error}");
            (None, None, 0)
        }
    }
}

impl Worker {
    fn present_initial_frame(&mut self) {
        if let Some((slot, pts_us)) = self.decode_next_frame() {
            self.push_slot(slot);
            self.shared.set_position(Duration::from_micros(pts_us));
            self.shared.signal();
        } else if !self.stopped && self.shared.error_message().is_none() {
            self.shared.set_error(VideoError::NoFrames.to_string());
        }
    }

    fn event_loop(&mut self) {
        while !self.stopped && self.pusher.is_connected() {
            self.reclaim_released();
            if !self.playing {
                if !self.queued_commands.is_empty() {
                    if !self.drain_commands() {
                        return;
                    }
                    continue;
                }
                match self.commands.recv() {
                    Ok(cmd) => {
                        self.queued_commands.push_back(cmd);
                        if !self.drain_commands() {
                            return;
                        }
                    }
                    Err(_) => return,
                }
                continue;
            }
            if !self.drain_commands() {
                return;
            }
            if !self.playing {
                continue;
            }
            self.pump_audio();
            if self.pending_frame.is_none() {
                self.pending_frame = self.decode_next_frame();
                if self.stopped {
                    return;
                }
            }
            let Some((slot, pts_us)) = self.pending_frame else {
                if self.shared.has_error() {
                    self.playing = false;
                    if let Some(output) = &self.audio_output {
                        output.set_paused(true);
                    }
                } else {
                    self.finish_playback();
                }
                continue;
            };
            let target_pts = Duration::from_micros(pts_us);
            let now_clock = self.master_clock();
            if target_pts > now_clock.saturating_add(Duration::from_millis(2)) {
                let wait = target_pts.saturating_sub(now_clock).min(SLEEP_SLICE);
                if !self.wait_for_command(wait) {
                    return;
                }
                continue;
            }
            self.pending_frame = None;
            let late = now_clock.saturating_sub(target_pts);
            if late > LATE_DROP_THRESHOLD && self.video_cursor < self.index.video.samples.len() {
                let _ = self.decoder.give_back(slot);
                continue;
            }
            self.push_slot(slot);
            self.shared.set_position(target_pts);
            if self.last_notify.elapsed() >= NOTIFY_INTERVAL {
                self.last_notify = Instant::now();
                self.shared.signal();
            }
        }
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
            Command::Play => {
                if self.eof_flushed && self.pending_frame.is_none() {
                    self.seek_to(Duration::ZERO);
                    if self.stopped || self.shared.has_error() {
                        return !self.stopped;
                    }
                } else {
                    self.shared.clear_error();
                }
                self.playing = true;
                self.clock_started = Instant::now();
                self.shared.ended.store(false, Ordering::Release);
                self.shared.playing.store(true, Ordering::Release);
                if let Some(output) = &self.audio_output {
                    output.set_paused(false);
                }
                self.shared.signal();
                true
            }
            Command::Pause => {
                self.clock_origin = self.master_clock();
                self.playing = false;
                self.shared.playing.store(false, Ordering::Release);
                if let Some(output) = &self.audio_output {
                    output.set_paused(true);
                }
                self.shared.signal();
                true
            }
            Command::Seek(target) => {
                self.seek_to(target);
                true
            }
            Command::SetMuted(muted) => {
                self.shared.muted.store(muted, Ordering::Release);
                if let Some(output) = &self.audio_output {
                    output.set_muted(muted);
                }
                self.shared.signal();
                true
            }
            Command::Stop => false,
        }
    }

    fn finish_playback(&mut self) {
        self.playing = false;
        self.clock_origin = self.index.duration();
        self.shared.ended.store(true, Ordering::Release);
        self.shared.playing.store(false, Ordering::Release);
        self.shared.set_position(self.index.duration());
        if let Some(output) = &self.audio_output {
            output.set_paused(true);
        }
        self.shared.signal();
    }

    fn seek_to(&mut self, target: Duration) {
        let clamped = target.min(self.index.duration());
        self.shared.ended.store(false, Ordering::Release);
        self.shared.clear_error();
        if let Some((slot, _)) = self.pending_frame.take() {
            let _ = self.decoder.give_back(slot);
        }
        self.reclaim_released();
        let Some(key_idx) = self.index.video.keyframe_index_at(clamped) else {
            self.shared.scrub_ms.store(NO_SCRUB, Ordering::Release);
            return;
        };
        if let Err(error) =
            self.index
                .read_video_packet(&mut self.file, key_idx, true, &mut self.packet_buf)
        {
            tracing::warn!("seek read failed: {error}");
            self.playing = false;
            self.shared.scrub_ms.store(NO_SCRUB, Ordering::Release);
            self.shared.set_error(error.to_string());
            return;
        }
        match open_hardware_first(&self.index, &self.packet_buf) {
            Ok(decoder) => {
                self.decoder = decoder;
                self.decoder_gen = self.decoder_gen.wrapping_add(1);
                self.pusher.invalidate_slots();
            }
            Err(error) => {
                tracing::warn!("cannot reopen video decoder for seek: {error}");
                self.playing = false;
                self.stopped = true;
                self.shared.scrub_ms.store(NO_SCRUB, Ordering::Release);
                self.shared.set_error(error.to_string());
                return;
            }
        }
        self.video_cursor = key_idx;
        self.eof_flushed = false;
        if let Some(audio) = &self.index.audio {
            self.audio_cursor = audio.sample_index_at(clamped);
        }
        if let Some(audio_dec) = &mut self.audio_decoder {
            audio_dec.reset();
        }
        if let Some(audio_out) = &self.audio_output {
            audio_out.reset(clamped);
        }
        self.clock_origin = clamped;
        self.clock_started = Instant::now();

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
        if let Some((slot, pts)) = shown {
            self.push_slot(slot);
            self.shared.set_position(pts);
        } else {
            self.shared.set_position(clamped);
        }
        self.shared.scrub_ms.store(NO_SCRUB, Ordering::Release);
        self.shared.signal();
    }

    fn master_clock(&mut self) -> Duration {
        let audio_eof = self
            .index
            .audio
            .as_ref()
            .is_none_or(|track| self.audio_cursor >= track.samples.len());
        if let Some(output) = &self.audio_output
            && output.is_alive()
            && !(audio_eof && output.queued_duration().is_zero())
        {
            let pos = output.position();
            self.clock_origin = pos;
            self.clock_started = Instant::now();
            return pos;
        }
        if self.playing {
            self.clock_origin
                .saturating_add(self.clock_started.elapsed())
        } else {
            self.clock_origin
        }
    }

    fn pump_audio(&mut self) {
        let (Some(track), Some(decoder), Some(output)) = (
            self.index.audio.as_ref(),
            self.audio_decoder.as_mut(),
            self.audio_output.as_ref(),
        ) else {
            return;
        };
        while output.queued_duration() < AUDIO_LEAD_TARGET
            && self.audio_cursor < track.samples.len()
        {
            if self
                .index
                .read_audio_packet(&mut self.file, self.audio_cursor, &mut self.audio_buf)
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

    fn decode_next_frame(&mut self) -> Option<(usize, u64)> {
        loop {
            if !self.pull_commands() || !self.pusher.is_connected() {
                self.stopped = true;
                return None;
            }
            if self
                .queued_commands
                .iter()
                .any(|cmd| matches!(cmd, Command::Stop))
            {
                self.stopped = true;
                return None;
            }
            self.reclaim_released();
            if let Ok(Some(frame)) = self.decoder.take() {
                return Some(frame);
            }
            if self.video_cursor < self.index.video.samples.len() {
                let sample = self.index.video.samples[self.video_cursor];
                let include_sets = self.video_cursor == 0 || sample.keyframe;
                if let Err(error) = self.index.read_video_packet(
                    &mut self.file,
                    self.video_cursor,
                    include_sets,
                    &mut self.packet_buf,
                ) {
                    tracing::warn!("video packet read failed: {error}");
                    self.shared.set_error(error.to_string());
                    return None;
                }
                let pts_us = u64::try_from(sample.pts.as_micros()).unwrap_or(u64::MAX);
                match self.decoder.feed(pts_us, &self.packet_buf) {
                    Ok(Fed::Accepted | Fed::Skipped) => {
                        self.video_cursor += 1;
                    }
                    Ok(Fed::Full) => {
                        if self.decoder.ready_on().is_some() {
                            self.poll_decoder(10);
                        } else if let Ok((gen_id, slot)) =
                            self.release_rx.recv_timeout(Duration::from_millis(5))
                            && gen_id == self.decoder_gen
                        {
                            let _ = self.decoder.give_back(slot);
                        }
                    }
                    Err(DecodeError::SizeChanged) => {
                        tracing::warn!("video stream changed dimensions mid-file");
                        self.shared.set_error(DecodeError::SizeChanged.to_string());
                        return None;
                    }
                    Err(error) => {
                        tracing::warn!("video decode error: {error}");
                        self.shared.set_error(error.to_string());
                        return None;
                    }
                }
            } else if !self.eof_flushed {
                self.eof_flushed = true;
                let _ = self.decoder.flush();
            } else {
                if !self.poll_decoder(20) {
                    return None;
                }
                if let Ok(Some(frame)) = self.decoder.take() {
                    return Some(frame);
                }
                return None;
            }
        }
    }

    fn poll_decoder(&self, timeout_ms: i32) -> bool {
        let Some(fd) = self.decoder.ready_on() else {
            return false;
        };
        let mut pfd = [PollFd::new(&fd, self.decoder.ready_for() | PollFlags::ERR)];
        let timeout = rustix::time::Timespec {
            tv_sec: 0,
            tv_nsec: i64::from(timeout_ms) * 1_000_000,
        };
        poll(&mut pfd, Some(&timeout)).is_ok_and(|ready| ready > 0)
    }

    fn reclaim_released(&mut self) {
        while let Ok((gen_id, slot)) = self.release_rx.try_recv() {
            if gen_id == self.decoder_gen {
                let _ = self.decoder.give_back(slot);
            }
        }
    }

    fn push_slot(&mut self, slot: usize) {
        match self.decoder.buffers() {
            DecodeBuffers::Dmabuf(planes_list) => {
                let Some(planes) = planes_list.get(slot) else {
                    let _ = self.decoder.give_back(slot);
                    return;
                };
                match clone_owned_dmabuf(planes) {
                    Ok(dmabuf) => {
                        let tx = self.release_tx.clone();
                        let gen_id = self.decoder_gen;
                        let slot_key = (gen_id << 16) | (slot as u64 & 0xffff);
                        let delivered =
                            self.pusher
                                .push_dmabuf_slot(slot_key, dmabuf, None, move || {
                                    let _ = tx.send((gen_id, slot));
                                });
                        if !delivered {
                            let _ = self.decoder.give_back(slot);
                        }
                    }
                    Err(error) => {
                        tracing::warn!("failed duplicating dmabuf planes: {error}");
                        let _ = self.decoder.give_back(slot);
                    }
                }
            }
            DecodeBuffers::Shm(buffers) => {
                if let Some(shm) = buffers.get(slot) {
                    let total = (shm.stride as usize).saturating_mul(shm.height as usize);
                    self.shm_buf.resize(total, 0);
                    if shm.read_into(&mut self.shm_buf).is_ok() {
                        set_opaque_alpha_in_place(&mut self.shm_buf);
                        self.pusher.push_pixels(
                            shm.width,
                            shm.height,
                            shm.stride,
                            self.shm_buf.clone(),
                        );
                    }
                }
                let _ = self.decoder.give_back(slot);
            }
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
            Command::Seek(_) => {
                out.retain(|existing| !matches!(existing, Command::Seek(_)));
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
    for pixel in bytes.chunks_exact_mut(4) {
        pixel[3] = 0xff;
    }
}

pub(super) fn bgrx_to_rgba_in_place(bytes: &mut [u8]) {
    for pixel in bytes.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        pixel[3] = 0xff;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_commands_drops_superseded_seeks_and_short_circuits_stop() {
        let mut queue = VecDeque::from([
            Command::Seek(Duration::from_secs(1)),
            Command::SetMuted(true),
            Command::Seek(Duration::from_secs(5)),
            Command::Seek(Duration::from_secs(9)),
        ]);
        let drained = coalesce_commands(&mut queue);
        assert_eq!(drained.len(), 2);
        assert!(matches!(drained[0], Command::SetMuted(true)));
        assert!(matches!(drained[1], Command::Seek(d) if d == Duration::from_secs(9)));

        let mut stopping = VecDeque::from([
            Command::Seek(Duration::from_secs(3)),
            Command::Stop,
            Command::Play,
        ]);
        let drained = coalesce_commands(&mut stopping);
        assert_eq!(drained.len(), 1);
        assert!(matches!(drained[0], Command::Stop));
    }
}
