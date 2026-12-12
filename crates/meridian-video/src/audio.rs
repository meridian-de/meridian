//! Audio decoding and a PipeWire F32LE playback sink with a sample-counted
//! master clock for A/V sync.
//!
//! Opus decodes through `libopus` and Vorbis through `lewton`. With the
//! `symphonia` feature AAC-LC, MP3, FLAC, ALAC and PCM decode in pure Rust,
//! and [`symphonia::AudioFile`] plays whole audio files and streams. AAC
//! otherwise decodes through runtime-loaded `libfdk-aac.so.2`, and whatever
//! no other backend takes (HE-AAC without `libfdk-aac`, AC-3, E-AC-3) through
//! runtime-loaded `libavcodec`.

#![expect(
    unsafe_code,
    reason = "libfdk-aac is loaded dynamically from the system's shared library"
)]

#[cfg(feature = "symphonia")]
pub mod symphonia;

use std::{
    borrow::Cow,
    collections::VecDeque,
    ffi::{CStr, c_int, c_uint, c_void},
    ptr::NonNull,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use pipewire::{
    context::ContextRc,
    keys,
    main_loop::MainLoopRc,
    properties::properties,
    spa::{pod::Pod, sys as spa_sys, utils::Direction},
    stream::{StreamFlags, StreamRc},
};

use crate::{
    avcodec::{AvcodecAudio, AvcodecError},
    clock::clamp_rate,
    mp4::{AudioCodec, AudioTrack},
};

const FDK_LIBRARY: &str = "libfdk-aac.so.2";
const TT_MP4_RAW: c_int = 0;
const AAC_DEC_OK: c_int = 0;
const AAC_DEC_NOT_ENOUGH_BITS: c_int = 0x1002;
const AAC_PCM_MAX_OUTPUT_CHANNELS: c_int = 0x0012;
const AAC_TPDEC_CLEAR_BUFFER: c_int = 0x0603;
const AAC_MAX_CHANNELS: usize = 8;
const OUTPUT_MAX_CHANNELS: usize = 2;
const AAC_MAX_FRAME_SAMPLES: usize = 4096 * AAC_MAX_CHANNELS;
/// MPEG-4 audio object type of AAC-LC in an `AudioSpecificConfig`.
const AAC_LC: u8 = 2;
const OPUS_RATE: u32 = 48_000;
const OPUS_MAX_FRAME: usize = 5760;
const MAX_QUEUED_MILLIS: usize = 500;
const PLAYBACK_QUANTUM: usize = 1024;

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("AAC decoder library {FDK_LIBRARY} is not available: {0}")]
    AacUnavailable(String),
    #[error("AAC decode error (code 0x{0:x})")]
    AacDecode(c_int),
    #[error("Opus error: {0}")]
    Opus(#[from] opus::Error),
    #[error("Vorbis error: {0}")]
    Vorbis(String),
    #[error("PipeWire error: {0}")]
    PipeWire(#[from] pipewire::Error),
    #[error("audio thread error: {0}")]
    Thread(#[from] std::io::Error),
    #[error("unsupported channel count: {0}")]
    Channels(u8),
    #[error(transparent)]
    Avcodec(#[from] AvcodecError),
    #[cfg(feature = "symphonia")]
    #[error("audio decoding failed: {0}")]
    Symphonia(#[from] ::symphonia::core::errors::Error),
    #[error("no decoder in this build handles {0}")]
    Unsupported(&'static str),
    #[error("the audio stream has no track {0}")]
    NoTrack(usize),
}

#[repr(C)]
struct FdkStreamInfoHead {
    sample_rate: c_int,
    frame_size: c_int,
    num_channels: c_int,
}

type HandleAacDecoder = *mut c_void;

struct FdkApi {
    open: unsafe extern "C" fn(c_int, c_uint) -> HandleAacDecoder,
    close: unsafe extern "C" fn(HandleAacDecoder),
    config_raw: unsafe extern "C" fn(HandleAacDecoder, *mut *mut u8, *const c_uint) -> c_int,
    fill: unsafe extern "C" fn(HandleAacDecoder, *mut *mut u8, *const c_uint, *mut c_uint) -> c_int,
    decode_frame: unsafe extern "C" fn(HandleAacDecoder, *mut i16, c_int, c_uint) -> c_int,
    get_stream_info: unsafe extern "C" fn(HandleAacDecoder) -> *const FdkStreamInfoHead,
    set_param: unsafe extern "C" fn(HandleAacDecoder, c_int, c_int) -> c_int,
    _library: libloading::Library,
}

#[derive(Debug, Clone, thiserror::Error)]
enum FdkLoadError {
    #[error("{0}")]
    Open(String),
    #[error("{0}")]
    Symbol(String),
}

fn fdk_api() -> Result<&'static FdkApi, AudioError> {
    static API: OnceLock<Result<FdkApi, FdkLoadError>> = OnceLock::new();
    API.get_or_init(load_fdk_api)
        .as_ref()
        .map_err(|err| AudioError::AacUnavailable(err.to_string()))
}

fn load_fdk_api() -> Result<FdkApi, FdkLoadError> {
    // SAFETY: libfdk-aac has no unsafe static initialization side effects.
    let library = unsafe { libloading::Library::new(FDK_LIBRARY) }
        .map_err(|err| FdkLoadError::Open(err.to_string()))?;
    let symbol = |err: libloading::Error| FdkLoadError::Symbol(err.to_string());
    // SAFETY: symbol signatures match `fdk-aac/aacdecoder_lib.h` (ABI 2); the
    // `Library` is kept alive beside the function pointers in `FdkApi`.
    unsafe {
        Ok(FdkApi {
            open: *library.get(b"aacDecoder_Open\0").map_err(symbol)?,
            close: *library.get(b"aacDecoder_Close\0").map_err(symbol)?,
            config_raw: *library.get(b"aacDecoder_ConfigRaw\0").map_err(symbol)?,
            fill: *library.get(b"aacDecoder_Fill\0").map_err(symbol)?,
            decode_frame: *library.get(b"aacDecoder_DecodeFrame\0").map_err(symbol)?,
            get_stream_info: *library.get(b"aacDecoder_GetStreamInfo\0").map_err(symbol)?,
            set_param: *library.get(b"aacDecoder_SetParam\0").map_err(symbol)?,
            _library: library,
        })
    }
}

/// Whether `libfdk-aac.so.2` can be loaded on this machine.
pub fn aac_available() -> bool {
    fdk_api().is_ok()
}

struct AacDecoder {
    api: &'static FdkApi,
    handle: NonNull<c_void>,
    pcm_i16: Vec<i16>,
    sample_rate: u32,
    channels: usize,
}

// SAFETY: `HANDLE_AACDECODER` is owned exclusively by this struct and only accessed
// through `&mut self`.
unsafe impl Send for AacDecoder {}

impl AacDecoder {
    fn new(config: &[u8], sample_rate: u32, channels: u8) -> Result<Self, AudioError> {
        let api = fdk_api()?;
        // SAFETY: `TT_MP4_RAW` and 1 layer are valid arguments to `aacDecoder_Open`.
        let raw = unsafe { (api.open)(TT_MP4_RAW, 1) };
        let handle = NonNull::new(raw).ok_or_else(|| {
            AudioError::AacUnavailable("aacDecoder_Open returned null".to_owned())
        })?;
        let mut decoder = Self {
            api,
            handle,
            pcm_i16: vec![0i16; AAC_MAX_FRAME_SAMPLES],
            sample_rate: sample_rate.max(8_000),
            channels: usize::from(channels.clamp(1, 2)),
        };
        // Downmix multichannel streams (5.1/7.1) to stereo inside libfdk-aac so
        // output channel layout matches the stereo PipeWire sink.
        // SAFETY: handle is valid; `AAC_PCM_MAX_OUTPUT_CHANNELS` accepts `0..=8`.
        let configured = unsafe {
            (api.set_param)(
                decoder.handle.as_ptr(),
                AAC_PCM_MAX_OUTPUT_CHANNELS,
                c_int::try_from(OUTPUT_MAX_CHANNELS).unwrap_or(2),
            )
        };
        if configured != AAC_DEC_OK {
            return Err(AudioError::AacDecode(configured));
        }
        let mut conf_buf = config.to_vec();
        let mut conf_ptr = conf_buf.as_mut_ptr();
        let conf_len = u32::try_from(conf_buf.len()).unwrap_or(u32::MAX);
        // SAFETY: `conf_ptr` points to `conf_len` readable bytes for the duration of the call.
        let status = unsafe {
            (api.config_raw)(
                decoder.handle.as_ptr(),
                &raw mut conf_ptr,
                &raw const conf_len,
            )
        };
        if status != AAC_DEC_OK {
            return Err(AudioError::AacDecode(status));
        }
        decoder.refresh_stream_info();
        Ok(decoder)
    }

    fn refresh_stream_info(&mut self) {
        // SAFETY: handle is valid; returned pointer is owned by the decoder.
        let info = unsafe { (self.api.get_stream_info)(self.handle.as_ptr()) };
        if info.is_null() {
            return;
        }
        // SAFETY: `FdkStreamInfoHead` matches the leading three `INT` fields of `CStreamInfo`.
        let head = unsafe { &*info };
        if head.sample_rate > 0 {
            self.sample_rate = head.sample_rate.cast_unsigned();
        }
        if head.num_channels > 0 {
            self.channels = (head.num_channels as usize).clamp(1, OUTPUT_MAX_CHANNELS);
        }
    }

    fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<(), AudioError> {
        if packet.is_empty() {
            return Ok(());
        }
        let mut input = packet.to_vec();
        let mut ptr = input.as_mut_ptr();
        let size = u32::try_from(input.len()).unwrap_or(u32::MAX);
        let mut valid = size;
        // SAFETY: `ptr` points to `size` bytes; `valid` starts at `size`.
        let filled = unsafe {
            (self.api.fill)(
                self.handle.as_ptr(),
                &raw mut ptr,
                &raw const size,
                &raw mut valid,
            )
        };
        if filled != AAC_DEC_OK {
            return Err(AudioError::AacDecode(filled));
        }
        // SAFETY: `pcm_i16` has room for `pcm_i16.len()` `i16` samples.
        let decoded = unsafe {
            (self.api.decode_frame)(
                self.handle.as_ptr(),
                self.pcm_i16.as_mut_ptr(),
                c_int::try_from(self.pcm_i16.len()).unwrap_or(c_int::MAX),
                0,
            )
        };
        if decoded == AAC_DEC_NOT_ENOUGH_BITS {
            return Ok(());
        }
        if decoded != AAC_DEC_OK {
            return Err(AudioError::AacDecode(decoded));
        }
        // SAFETY: handle is valid; returned pointer is owned by the decoder.
        let info = unsafe { (self.api.get_stream_info)(self.handle.as_ptr()) };
        if info.is_null() {
            return Ok(());
        }
        // SAFETY: leading three fields of `CStreamInfo`.
        let head = unsafe { &*info };
        if head.sample_rate > 0 {
            self.sample_rate = head.sample_rate.cast_unsigned();
        }
        let decoded_channels = (head.num_channels.max(1) as usize).min(AAC_MAX_CHANNELS);
        let out_channels = decoded_channels.min(OUTPUT_MAX_CHANNELS);
        self.channels = out_channels;
        let frames = (head.frame_size.max(0) as usize).min(self.pcm_i16.len() / decoded_channels);
        let pcm = &self.pcm_i16[..frames * decoded_channels];
        append_downmixed(pcm, decoded_channels, out, i16_sample);
        Ok(())
    }

    fn reset(&mut self) {
        // SAFETY: handle is valid; clears internal bitstream buffer on seek.
        unsafe {
            (self.api.set_param)(self.handle.as_ptr(), AAC_TPDEC_CLEAR_BUFFER, 1);
        }
    }
}

impl Drop for AacDecoder {
    fn drop(&mut self) {
        // SAFETY: handle was allocated by `aacDecoder_Open` and is freed once.
        unsafe { (self.api.close)(self.handle.as_ptr()) };
    }
}

fn i16_sample(sample: i16) -> f32 {
    f32::from(sample) / 32768.0
}

/// Appends interleaved `pcm` of `channels` channels to `out` as `f32` in
/// `-1.0..=1.0`, folding layouts wider than stereo into two channels.
fn append_downmixed<S: Copy>(
    pcm: &[S],
    channels: usize,
    out: &mut Vec<f32>,
    to_f32: impl Fn(S) -> f32,
) {
    if channels <= OUTPUT_MAX_CHANNELS {
        out.extend(pcm.iter().map(|&sample| to_f32(sample)));
        return;
    }
    let frames = pcm.len() / channels;
    out.reserve(frames * OUTPUT_MAX_CHANNELS);
    for frame in pcm.chunks_exact(channels) {
        // Fold multichannel layouts (typically C, L, R, Ls, Rs, LFE) into stereo.
        let mut left = to_f32(frame[0]);
        let mut right = to_f32(frame[1]);
        if channels >= 3 {
            let center = to_f32(frame[2]) * 0.707;
            left += center;
            right += center;
        }
        for pair in frame[3..].chunks(2) {
            left += to_f32(pair[0]) * 0.5;
            if let Some(&r) = pair.get(1) {
                right += to_f32(r) * 0.5;
            }
        }
        out.push(left.clamp(-1.0, 1.0));
        out.push(right.clamp(-1.0, 1.0));
    }
}

struct VorbisDecoder {
    ident: lewton::header::IdentHeader,
    setup: lewton::header::SetupHeader,
    prev: lewton::audio::PreviousWindowRight,
    sample_rate: u32,
    out_channels: usize,
}

impl VorbisDecoder {
    fn new(headers: &[Vec<u8>; 3]) -> Result<Self, AudioError> {
        let ident = lewton::header::read_header_ident(&headers[0])
            .map_err(|err| AudioError::Vorbis(err.to_string()))?;
        let _comment = lewton::header::read_header_comment(&headers[1])
            .map_err(|err| AudioError::Vorbis(err.to_string()))?;
        let setup = lewton::header::read_header_setup(
            &headers[2],
            ident.audio_channels,
            (ident.blocksize_0, ident.blocksize_1),
        )
        .map_err(|err| AudioError::Vorbis(err.to_string()))?;
        let sample_rate = ident.audio_sample_rate.clamp(8_000, 384_000);
        let out_channels = usize::from(ident.audio_channels).clamp(1, OUTPUT_MAX_CHANNELS);
        Ok(Self {
            ident,
            setup,
            prev: lewton::audio::PreviousWindowRight::new(),
            sample_rate,
            out_channels,
        })
    }

    fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<(), AudioError> {
        let decoded: lewton::samples::InterleavedSamples<i16> =
            lewton::audio::read_audio_packet_generic(
                &self.ident,
                &self.setup,
                packet,
                &mut self.prev,
            )
            .map_err(|err| AudioError::Vorbis(err.to_string()))?;
        let src_channels = usize::from(self.ident.audio_channels).max(1);
        append_downmixed(&decoded.samples, src_channels, out, i16_sample);
        Ok(())
    }

    fn reset(&mut self) {
        self.prev = lewton::audio::PreviousWindowRight::new();
    }
}

/// Decodes container audio packets into interleaved `f32` PCM of at most two channels.
pub struct AudioDecoder(AudioDecoderInner);

enum AudioDecoderInner {
    Opus {
        decoder: opus::Decoder,
        channels: usize,
        skip_remaining: usize,
        pre_skip: usize,
        scratch: Vec<f32>,
    },
    Aac(Box<AacDecoder>),
    Vorbis(Box<VorbisDecoder>),
    #[cfg(feature = "symphonia")]
    Symphonia(Box<symphonia::PacketDecoder>),
    Avcodec {
        decoder: Box<AvcodecAudio>,
        scratch: Vec<f32>,
    },
}

impl AudioDecoder {
    /// Opens a decoder for `track`.
    ///
    /// # Errors
    /// When the codec library is unavailable or rejects the track parameters.
    pub fn open(track: &AudioTrack) -> Result<Self, AudioError> {
        let inner = match &track.codec {
            AudioCodec::Opus => open_opus(track)?,
            AudioCodec::Aac { config } => open_aac(track, config)?,
            AudioCodec::Vorbis { headers } => {
                AudioDecoderInner::Vorbis(Box::new(VorbisDecoder::new(headers)?))
            }
            _ => open_lossless_or_avcodec(track)?,
        };
        Ok(Self(inner))
    }

    pub fn sample_rate(&self) -> u32 {
        match &self.0 {
            AudioDecoderInner::Opus { .. } => OPUS_RATE,
            AudioDecoderInner::Aac(decoder) => decoder.sample_rate,
            AudioDecoderInner::Vorbis(decoder) => decoder.sample_rate,
            #[cfg(feature = "symphonia")]
            AudioDecoderInner::Symphonia(decoder) => decoder.sample_rate(),
            AudioDecoderInner::Avcodec { decoder, .. } => decoder.sample_rate(),
        }
    }

    pub fn channels(&self) -> usize {
        match &self.0 {
            AudioDecoderInner::Opus { channels, .. } => *channels,
            AudioDecoderInner::Aac(decoder) => decoder.channels,
            AudioDecoderInner::Vorbis(decoder) => decoder.out_channels,
            #[cfg(feature = "symphonia")]
            AudioDecoderInner::Symphonia(decoder) => decoder.channels(),
            AudioDecoderInner::Avcodec { decoder, .. } => {
                decoder.channels().clamp(1, OUTPUT_MAX_CHANNELS)
            }
        }
    }

    /// Decodes one compressed packet and appends interleaved `f32` samples to `out`.
    ///
    /// # Errors
    /// When decoding fails.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<(), AudioError> {
        match &mut self.0 {
            AudioDecoderInner::Opus {
                decoder,
                channels,
                skip_remaining,
                scratch,
                ..
            } => {
                let frames = decoder.decode_float(packet, scratch, false)?;
                let skip = (*skip_remaining).min(frames);
                *skip_remaining -= skip;
                let start = skip * *channels;
                let end = frames * *channels;
                out.extend_from_slice(&scratch[start..end]);
                Ok(())
            }
            AudioDecoderInner::Aac(decoder) => decoder.decode(packet, out),
            AudioDecoderInner::Vorbis(decoder) => decoder.decode(packet, out),
            #[cfg(feature = "symphonia")]
            AudioDecoderInner::Symphonia(decoder) => decoder.decode(packet, out),
            AudioDecoderInner::Avcodec { decoder, scratch } => {
                scratch.clear();
                decoder.decode(packet, scratch)?;
                append_downmixed(scratch, decoder.channels(), out, |sample| sample);
                Ok(())
            }
        }
    }

    /// Clears internal decoder history after a seek.
    pub fn reset(&mut self) {
        match &mut self.0 {
            AudioDecoderInner::Opus {
                decoder,
                skip_remaining,
                pre_skip,
                ..
            } => {
                let _ = decoder.reset_state();
                *skip_remaining = *pre_skip;
            }
            AudioDecoderInner::Aac(decoder) => decoder.reset(),
            AudioDecoderInner::Vorbis(decoder) => decoder.reset(),
            #[cfg(feature = "symphonia")]
            AudioDecoderInner::Symphonia(decoder) => decoder.reset(),
            AudioDecoderInner::Avcodec { decoder, .. } => decoder.reset(),
        }
    }
}

fn open_opus(track: &AudioTrack) -> Result<AudioDecoderInner, AudioError> {
    let opus_channels = match track.channels {
        1 => opus::Channels::Mono,
        2 => opus::Channels::Stereo,
        other => return Err(AudioError::Channels(other)),
    };
    let channels = usize::from(track.channels);
    let decoder = opus::Decoder::new(OPUS_RATE, opus_channels)?;
    let pre_skip = usize::from(track.pre_skip);
    Ok(AudioDecoderInner::Opus {
        decoder,
        channels,
        skip_remaining: pre_skip,
        pre_skip,
        scratch: vec![0.0f32; OPUS_MAX_FRAME * channels],
    })
}

/// AAC-LC decodes in pure Rust when the build has it; HE-AAC, and AAC-LC
/// without it, through `libfdk-aac` and then `libavcodec`.
fn open_aac(track: &AudioTrack, config: &[u8]) -> Result<AudioDecoderInner, AudioError> {
    if config.first().map(|byte| byte >> 3) == Some(AAC_LC)
        && let Some(decoder) = open_symphonia(track)
    {
        return Ok(decoder);
    }
    match AacDecoder::new(config, track.sample_rate, track.channels) {
        Ok(decoder) => Ok(AudioDecoderInner::Aac(Box::new(decoder))),
        Err(error) => {
            tracing::debug!(%error, "libfdk-aac cannot decode the track, trying libavcodec");
            open_avcodec(track, c"aac", config)
        }
    }
}

fn open_lossless_or_avcodec(track: &AudioTrack) -> Result<AudioDecoderInner, AudioError> {
    if let Some(decoder) = open_symphonia(track) {
        return Ok(decoder);
    }
    let (name, extradata): (&CStr, Cow<'_, [u8]>) = match &track.codec {
        AudioCodec::Mp3 => (c"mp3float", Cow::Borrowed(&[])),
        AudioCodec::Flac { stream_info } => (c"flac", Cow::Borrowed(stream_info)),
        AudioCodec::Alac { config } => (c"alac", Cow::Owned(alac_atom(config))),
        AudioCodec::Ac3 => (c"ac3", Cow::Borrowed(&[])),
        AudioCodec::Eac3 => (c"eac3", Cow::Borrowed(&[])),
        codec => return Err(AudioError::Unsupported(codec.name())),
    };
    open_avcodec(track, name, &extradata)
}

/// The pure-Rust decoder for `track`, when the build has one that takes it.
#[cfg(feature = "symphonia")]
fn open_symphonia(track: &AudioTrack) -> Option<AudioDecoderInner> {
    match symphonia::PacketDecoder::open(track) {
        Ok(decoder) => Some(AudioDecoderInner::Symphonia(Box::new(decoder))),
        Err(error) => {
            tracing::debug!(%error, "no pure-Rust decoder takes the track");
            None
        }
    }
}

#[cfg(not(feature = "symphonia"))]
fn open_symphonia(_track: &AudioTrack) -> Option<AudioDecoderInner> {
    None
}

fn open_avcodec(
    track: &AudioTrack,
    name: &CStr,
    extradata: &[u8],
) -> Result<AudioDecoderInner, AudioError> {
    let decoder = AvcodecAudio::new(
        name,
        extradata,
        track.sample_rate,
        usize::from(track.channels),
    )?;
    Ok(AudioDecoderInner::Avcodec {
        decoder: Box::new(decoder),
        scratch: Vec::new(),
    })
}

/// `ALACSpecificConfig` wrapped in the `alac` atom `libavcodec` expects as
/// extradata.
fn alac_atom(config: &[u8]) -> Vec<u8> {
    let size = u32::try_from(config.len() + 12).unwrap_or(u32::MAX);
    [&size.to_be_bytes()[..], b"alac", &[0; 4], config].concat()
}

struct AudioBuffer {
    ring: VecDeque<f32>,
    played_frames: u64,
    /// How far playback is between the ring's first frame and its second.
    phase: f64,
    origin_nanos: u64,
}

struct SharedAudio {
    buffer: Mutex<AudioBuffer>,
    sample_rate: u32,
    channels: usize,
    paused: AtomicBool,
    muted: AtomicBool,
    alive: AtomicBool,
    /// `f32` bits of the gain in `0.0..=1.0`.
    volume: AtomicU32,
    /// `f32` bits of the playback rate in [`crate::clock::PLAYBACK_RATES`].
    rate: AtomicU32,
}

impl SharedAudio {
    fn new(sample_rate: u32, channels: usize, paused: bool) -> Self {
        Self {
            buffer: Mutex::new(AudioBuffer {
                ring: VecDeque::new(),
                played_frames: 0,
                phase: 0.0,
                origin_nanos: 0,
            }),
            sample_rate,
            channels,
            paused: AtomicBool::new(paused),
            muted: AtomicBool::new(false),
            alive: AtomicBool::new(false),
            volume: AtomicU32::new(1.0f32.to_bits()),
            rate: AtomicU32::new(1.0f32.to_bits()),
        }
    }

    fn max_samples(&self) -> usize {
        let max_frames = ((self.sample_rate as usize).saturating_mul(MAX_QUEUED_MILLIS) / 1000)
            .max(PLAYBACK_QUANTUM);
        max_frames.saturating_mul(self.channels)
    }

    fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Acquire))
    }

    fn rate(&self) -> f32 {
        f32::from_bits(self.rate.load(Ordering::Acquire))
    }

    /// Fills `out` with whole frames, stepping through the queue `rate`
    /// frames per frame written and interpolating between neighbors.
    fn pull(&self, out: &mut [f32]) {
        if self.paused.load(Ordering::Acquire) {
            out.fill(0.0);
            return;
        }
        let gain = if self.muted.load(Ordering::Acquire) {
            0.0
        } else {
            self.volume()
        };
        let step = f64::from(self.rate());
        // Never block the PipeWire RT callback on the decode thread's mutex.
        let Ok(mut state) = self.buffer.try_lock() else {
            out.fill(0.0);
            return;
        };
        let channels = self.channels.max(1);
        for frame in out.chunks_mut(channels) {
            if state.ring.len() < channels {
                frame.fill(0.0);
                continue;
            }
            let weight = state.phase as f32;
            for (channel, slot) in frame.iter_mut().enumerate() {
                let current = state.ring[channel];
                let next = state
                    .ring
                    .get(channels + channel)
                    .copied()
                    .unwrap_or(current);
                *slot = (current + (next - current) * weight) * gain;
            }
            state.phase += step;
            while state.phase >= 1.0 && state.ring.len() >= channels {
                state.ring.drain(..channels);
                state.phase -= 1.0;
                state.played_frames = state.played_frames.saturating_add(1);
            }
        }
    }
}

enum Control {
    SetActive(bool),
    Stop,
}

/// PipeWire F32LE audio playback sink with sample-counted clock for A/V sync.
pub struct AudioOutput {
    shared: Arc<SharedAudio>,
    control: pipewire::channel::Sender<Control>,
    thread: Option<thread::JoinHandle<()>>,
}

impl AudioOutput {
    /// Starts a PipeWire audio playback stream for `sample_rate` Hz and `channels`.
    ///
    /// # Errors
    /// When the playback thread cannot be spawned or PipeWire cannot connect.
    pub fn start(
        media_name: &str,
        sample_rate: u32,
        channels: usize,
        start_paused: bool,
    ) -> Result<Self, AudioError> {
        let channels = channels.clamp(1, OUTPUT_MAX_CHANNELS);
        let shared = Arc::new(SharedAudio::new(
            sample_rate.max(8_000),
            channels,
            start_paused,
        ));
        let (control, receiver) = pipewire::channel::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let thread_shared = Arc::clone(&shared);
        let name = media_name.to_owned();
        let thread = thread::Builder::new()
            .name("video-audio".to_owned())
            .spawn(move || {
                run_pipewire(&thread_shared, receiver, &name, start_paused, &ready_tx);
                thread_shared.alive.store(false, Ordering::Release);
            })?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                shared,
                control,
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                let _ = thread.join();
                Err(AudioError::PipeWire(pipewire::Error::CreationFailed))
            }
        }
    }

    /// Whether the PipeWire playback stream is still running.
    pub fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Acquire)
    }

    /// Pushes interleaved `f32` samples into the playback buffer, keeping whole
    /// multi-channel frames intact.
    pub fn push(&self, samples: &[f32]) {
        let channels = self.shared.channels.max(1);
        let cap = self.shared.max_samples();
        let mut state = self
            .shared
            .buffer
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let room = cap.saturating_sub(state.ring.len());
        let aligned = samples.len().min(room);
        let aligned = aligned - (aligned % channels);
        state.ring.extend(samples[..aligned].iter().copied());
    }

    /// Media duration of decoded audio currently buffered waiting to play;
    /// it plays out in this time divided by the playback rate.
    pub fn queued_duration(&self) -> Duration {
        let samples = self
            .shared
            .buffer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ring
            .len();
        frames_to_duration(
            (samples / self.shared.channels.max(1)) as u64,
            self.shared.sample_rate,
        )
    }

    /// Resets queued audio and sets the master clock origin after a seek.
    pub fn reset(&self, position: Duration) {
        let mut state = self
            .shared
            .buffer
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.ring.clear();
        state.played_frames = 0;
        state.phase = 0.0;
        state.origin_nanos = u64::try_from(position.as_nanos()).unwrap_or(u64::MAX);
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Release);
        let _ = self.control.send(Control::SetActive(!paused));
    }

    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Release);
    }

    /// Sets the gain, `0.0` silent to `1.0` full, clamped to that range with
    /// NaN read as silence; muting stays separate and keeps the volume.
    pub fn set_volume(&self, volume: f32) {
        let volume = if volume.is_nan() {
            0.0
        } else {
            volume.clamp(0.0, 1.0)
        };
        self.shared
            .volume
            .store(volume.to_bits(), Ordering::Release);
    }

    pub fn volume(&self) -> f32 {
        self.shared.volume()
    }

    /// Sets the playback rate, clamped to [`crate::clock::PLAYBACK_RATES`]:
    /// queued samples are resampled so the media clock in
    /// [`Self::position`] advances `rate` times as fast as the wall clock.
    pub fn set_rate(&self, rate: f32) {
        self.shared
            .rate
            .store(clamp_rate(rate).to_bits(), Ordering::Release);
    }

    pub fn rate(&self) -> f32 {
        self.shared.rate()
    }

    /// Current media position measured by samples consumed by PipeWire.
    pub fn position(&self) -> Duration {
        let state = self
            .shared
            .buffer
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let origin = Duration::from_nanos(state.origin_nanos);
        let played = frames_to_duration(state.played_frames, self.shared.sample_rate);
        let between = Duration::from_secs_f64(state.phase / f64::from(self.shared.sample_rate));
        origin.saturating_add(played).saturating_add(between)
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        let _ = self.control.send(Control::Stop);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn frames_to_duration(frames: u64, sample_rate: u32) -> Duration {
    let nanos = (u128::from(frames) * 1_000_000_000) / u128::from(sample_rate.max(1));
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

fn channel_positions(channels: usize) -> &'static [u32] {
    if channels == 1 {
        &[spa_sys::SPA_AUDIO_CHANNEL_MONO]
    } else {
        &[spa_sys::SPA_AUDIO_CHANNEL_FL, spa_sys::SPA_AUDIO_CHANNEL_FR]
    }
}

fn run_pipewire(
    shared: &Arc<SharedAudio>,
    receiver: pipewire::channel::Receiver<Control>,
    media_name: &str,
    start_paused: bool,
    ready: &mpsc::SyncSender<Result<(), AudioError>>,
) {
    let connected = setup_pipewire(shared, media_name, start_paused);
    let (main_loop, stream, _listener) = match connected {
        Ok(parts) => {
            shared.alive.store(true, Ordering::Release);
            let _ = ready.send(Ok(()));
            parts
        }
        Err(error) => {
            tracing::warn!("video audio playback unavailable: {error}");
            let _ = ready.send(Err(error));
            return;
        }
    };
    let loop_ref = main_loop.clone();
    let stream_ref = stream.clone();
    let _receiver = receiver.attach(main_loop.loop_(), move |message| match message {
        Control::SetActive(active) => {
            let _ = stream_ref.set_active(active);
        }
        Control::Stop => loop_ref.quit(),
    });
    main_loop.run();
}

fn setup_pipewire(
    shared: &Arc<SharedAudio>,
    media_name: &str,
    start_paused: bool,
) -> Result<(MainLoopRc, StreamRc, pipewire::stream::StreamListener<()>), AudioError> {
    pipewire::init();
    let main_loop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    let latency = format!("{PLAYBACK_QUANTUM}/{}", shared.sample_rate);
    let stream = StreamRc::new(
        core,
        "meridian-video",
        properties! {
            *keys::MEDIA_TYPE => "Audio",
            *keys::MEDIA_CATEGORY => "Playback",
            *keys::MEDIA_ROLE => "Movie",
            *keys::MEDIA_NAME => media_name,
            *keys::NODE_LATENCY => latency.as_str(),
        },
    )?;
    let channels = shared.channels;
    let stride = i32::try_from(channels * size_of::<f32>()).unwrap_or(8);
    let mut scratch = vec![0.0f32; PLAYBACK_QUANTUM * 4 * channels];
    let pulled = Arc::clone(shared);
    let listener = stream
        .add_local_listener()
        .process(move |stream, ()| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let stride_usize = stride.cast_unsigned() as usize;
            let requested = match buffer.requested() {
                0 => PLAYBACK_QUANTUM,
                count => usize::try_from(count).unwrap_or(PLAYBACK_QUANTUM),
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let Some(bytes) = data.data() else {
                return;
            };
            let frames = (bytes.len() / stride_usize)
                .min(requested)
                .min(PLAYBACK_QUANTUM * 4);
            let samples = &mut scratch[..frames * channels];
            pulled.pull(samples);
            for (dst, sample) in bytes
                .as_chunks_mut::<{ size_of::<f32>() }>()
                .0
                .iter_mut()
                .zip(samples.iter())
            {
                dst.copy_from_slice(&sample.to_le_bytes());
            }
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride;
            *chunk.size_mut() = (frames * stride_usize) as u32;
        })
        .register()?;
    let format = meridian_pipewire::f32_format(shared.sample_rate, channel_positions(channels));
    let pod = Pod::from_bytes(&format).ok_or(pipewire::Error::CreationFailed)?;
    let mut flags = StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS;
    if start_paused {
        flags |= StreamFlags::INACTIVE;
    }
    stream.connect(Direction::Output, None, flags, &mut [pod])?;
    Ok((main_loop, stream, listener))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_decoder_decodes_encoded_silence_and_applies_pre_skip() {
        let mut encoder =
            opus::Encoder::new(48_000, opus::Channels::Stereo, opus::Application::Audio)
                .expect("opus encoder");
        let silence = vec![0.0f32; 960 * 2];
        let mut packet = vec![0u8; 512];
        let len = encoder
            .encode_float(&silence, &mut packet)
            .expect("encoded packet");
        packet.truncate(len);

        let track = AudioTrack {
            codec: AudioCodec::Opus,
            sample_rate: 48_000,
            channels: 2,
            pre_skip: 120,
            timescale: 48_000,
            samples: Vec::new(),
            language: None,
            title: None,
        };
        let mut decoder = AudioDecoder::open(&track).expect("opus decoder");
        let mut pcm = Vec::new();
        decoder.decode(&packet, &mut pcm).expect("decoded");
        assert_eq!(pcm.len(), (960 - 120) * 2);
    }

    #[test]
    fn shared_audio_clock_advances_only_when_playing_and_while_muted() {
        let shared = SharedAudio::new(48_000, 2, true);
        shared.buffer.lock().unwrap().ring = VecDeque::from(vec![0.5f32; 480 * 2]);
        let mut buf = vec![1.0f32; 240 * 2];
        shared.pull(&mut buf);
        assert!(buf.iter().all(|&s| s == 0.0));
        assert_eq!(shared.buffer.lock().unwrap().played_frames, 0);

        shared.paused.store(false, Ordering::Release);
        shared.muted.store(true, Ordering::Release);
        shared.pull(&mut buf);
        assert!(buf.iter().all(|&s| s == 0.0));
        assert_eq!(shared.buffer.lock().unwrap().played_frames, 240);
        assert_eq!(frames_to_duration(240, 48_000), Duration::from_millis(5));
    }

    #[test]
    fn max_samples_is_channel_aligned_and_multichannel_pcm_downmixes_to_stereo() {
        let shared = SharedAudio::new(11_025, 2, false);
        assert_eq!(shared.max_samples() % 2, 0);

        // One 6-channel frame downmixes to 2 stereo samples.
        let six_ch = [8192i16, -8192, 4096, 0, 0, 0];
        let mut out = Vec::new();
        append_downmixed(&six_ch, 6, &mut out, i16_sample);
        assert_eq!(out.len(), 2);
        assert!(out[0] > 0.25);
        assert!(out[1] < 0.0);
    }

    #[test]
    fn volume_scales_samples_and_mute_silences_without_losing_it() {
        let shared = SharedAudio::new(48_000, 1, false);
        shared.buffer.lock().unwrap().ring = VecDeque::from(vec![0.8f32; 8]);
        shared.volume.store(0.25f32.to_bits(), Ordering::Release);
        let mut out = [0.0f32; 4];
        shared.pull(&mut out);
        assert!(
            out.iter().all(|&sample| (sample - 0.2).abs() < 1e-6),
            "{out:?}"
        );

        shared.muted.store(true, Ordering::Release);
        shared.pull(&mut out);
        assert!(out.iter().all(|&sample| sample == 0.0));
        assert!((shared.volume() - 0.25).abs() < f32::EPSILON);
        assert_eq!(shared.buffer.lock().unwrap().played_frames, 8);
    }

    #[test]
    fn playback_rate_resamples_and_advances_the_clock_by_the_rate() {
        let ramp = |frames: usize| (0..frames).map(|frame| frame as f32 / 100.0).collect();
        let shared = SharedAudio::new(1_000, 1, false);
        shared.buffer.lock().unwrap().ring = ramp(64);
        shared.rate.store(2.0f32.to_bits(), Ordering::Release);
        let mut out = [0.0f32; 8];
        shared.pull(&mut out);
        let expected: Vec<f32> = (0..8).map(|frame| (frame * 2) as f32 / 100.0).collect();
        assert!(
            out.iter().zip(&expected).all(|(a, b)| (a - b).abs() < 1e-6),
            "{out:?}"
        );
        assert_eq!(shared.buffer.lock().unwrap().played_frames, 16);

        let slow = SharedAudio::new(1_000, 1, false);
        slow.buffer.lock().unwrap().ring = ramp(64);
        slow.rate.store(0.5f32.to_bits(), Ordering::Release);
        slow.pull(&mut out);
        let expected = [0.0, 0.005, 0.01, 0.015, 0.02, 0.025, 0.03, 0.035];
        assert!(
            out.iter().zip(&expected).all(|(a, b)| (a - b).abs() < 1e-6),
            "{out:?}"
        );
        let state = slow.buffer.lock().unwrap();
        assert_eq!((state.played_frames, state.phase), (4, 0.0));
        drop(state);

        let at_rate = |rate: f32| {
            let audio = SharedAudio::new(1_000, 2, false);
            audio.buffer.lock().unwrap().ring = VecDeque::from(vec![0.0f32; 2 * 400]);
            audio
                .rate
                .store(clamp_rate(rate).to_bits(), Ordering::Release);
            let mut quantum = vec![0.0f32; 2 * 100];
            audio.pull(&mut quantum);
            audio.buffer.lock().unwrap().played_frames
        };
        assert_eq!([at_rate(1.0), at_rate(1.5), at_rate(9.0)], [100, 150, 200]);
    }

    #[test]
    fn rejects_unsupported_opus_channel_count() {
        let track = AudioTrack {
            codec: AudioCodec::Opus,
            sample_rate: 48_000,
            channels: 6,
            pre_skip: 0,
            timescale: 48_000,
            samples: Vec::new(),
            language: None,
            title: None,
        };
        assert!(matches!(
            AudioDecoder::open(&track),
            Err(AudioError::Channels(6))
        ));
    }

    #[test]
    fn vorbis_rejects_malformed_headers() {
        let track = AudioTrack {
            codec: AudioCodec::Vorbis {
                headers: [b"bad".to_vec(), Vec::new(), Vec::new()],
            },
            sample_rate: 48_000,
            channels: 2,
            pre_skip: 0,
            timescale: 48_000,
            samples: Vec::new(),
            language: None,
            title: None,
        };
        assert!(matches!(
            AudioDecoder::open(&track),
            Err(AudioError::Vorbis(_))
        ));
    }

    #[test]
    fn aac_surround_left_downmixes_to_left_channel() {
        const SURROUND_LEFT_FRAMES: &[&[u8]] = &[
            &[
                0x01, 0x18, 0x20, 0x01, 0x08, 0x80, 0x23, 0x04, 0x60, 0x22, 0xb1, 0x44, 0x6c, 0x52,
                0xc8, 0xbb, 0x24, 0xec, 0xa3, 0x7f, 0xb7, 0xef, 0xe6, 0xbf, 0xe3, 0xf7, 0xf3, 0x7f,
                0xf4, 0xfd, 0xfc, 0xfd, 0xff, 0xfa, 0x7e, 0x3c, 0x85, 0x93, 0x19, 0x95, 0xae, 0x13,
                0xb9, 0x03, 0xda, 0xa5, 0xfd, 0x7c, 0xa7, 0x68, 0x96, 0x05, 0xe8, 0xb0, 0xec, 0x7f,
                0x2d, 0x97, 0x22, 0x0c, 0x09, 0x0c, 0x8c, 0x3a, 0x90, 0x33, 0x2e, 0xfb, 0x8e, 0x61,
                0x48, 0xdd, 0x8a, 0x44, 0x21, 0x89, 0x9f, 0x28, 0x98, 0x4a, 0x87, 0x2c, 0x27, 0xe0,
                0x3c, 0xe2, 0xce, 0x04, 0xc6, 0x08, 0x00, 0xc2, 0x30, 0x00, 0x0e,
            ],
            &[
                0x01, 0x18, 0x20, 0x01, 0x08, 0x80, 0x23, 0x04, 0x60, 0x22, 0x9c, 0x75, 0x05, 0x46,
                0x3f, 0x4f, 0xe9, 0xfa, 0xf5, 0xc7, 0x1c, 0x75, 0x3a, 0x9c, 0x34, 0xd5, 0x87, 0xfe,
                0x0c, 0x97, 0xdc, 0xf8, 0xf8, 0xcc, 0x67, 0x7d, 0xfd, 0xc1, 0xfe, 0x3e, 0x02, 0x7d,
                0xfd, 0xc0, 0xf8, 0xf8, 0x03, 0xdf, 0xde, 0x11, 0xf1, 0xf1, 0x18, 0x20, 0x03, 0x08,
                0xc0, 0x00, 0x38,
            ],
        ];
        if !aac_available() {
            return;
        }
        let track = AudioTrack {
            codec: AudioCodec::Aac {
                config: vec![0x11, 0xb0],
            },
            sample_rate: 48_000,
            channels: 6,
            pre_skip: 0,
            timescale: 48_000,
            samples: Vec::new(),
            language: None,
            title: None,
        };
        let mut decoder = AudioDecoder::open(&track).expect("AAC decoder opens");
        let mut pcm = Vec::new();
        for frame in SURROUND_LEFT_FRAMES {
            pcm.clear();
            decoder.decode(frame, &mut pcm).expect("AAC frame decodes");
        }
        assert_eq!(decoder.channels(), 2);
        assert_eq!(pcm.len(), 1024 * 2);

        let (mut max_left, mut max_right) = (0.0f32, 0.0f32);
        for sample in pcm.as_chunks::<2>().0 {
            max_left = max_left.max(sample[0].abs());
            max_right = max_right.max(sample[1].abs());
        }
        assert!(
            max_left > 0.05 && max_right < 0.001,
            "expected surround-left tone on left stereo channel, got L={max_left} R={max_right}"
        );
    }
}
