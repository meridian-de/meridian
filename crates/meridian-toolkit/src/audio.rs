//! Low-latency `Communication`-role PipeWire call audio, WebRTC acoustic echo
//! cancellation, device enumeration, and Opus voice/call codec helpers.
//!
//! Requires the `audio` Cargo feature.
//!
//! ```no_run
//! use meridian_toolkit::audio::{OpusEncoder, OpusPreset, list_devices};
//!
//! async fn probe() {
//!     let _devices = list_devices().await;
//!     let _encoder = OpusEncoder::new(48_000, 1, OpusPreset::Voip, 32_000);
//! }
//! ```

use std::fmt;

pub use meridian_pipewire::{
    AudioCapture, AudioCaptureConfig, AudioDevice, AudioDeviceKind, CALL_QUANTUM_FRAMES,
    CALL_SAMPLE_RATE, CallAudio, CallAudioConfig, PipeWireError,
};

use crate::error::ArcError;

/// Enumerates PipeWire audio input and output devices off the UI main loop.
///
/// # Errors
/// When PipeWire cannot be reached or enumeration times out.
pub async fn list_devices() -> Result<Vec<AudioDevice>, PipeWireError> {
    meridian_loop::off_thread(meridian_pipewire::list_audio_devices)
        .await
        .map_err(|_| PipeWireError::ThreadEnded)?
}

/// Starts a full-duplex [`CallAudio`] session off the UI main loop.
///
/// # Errors
/// When PipeWire cannot be reached, channel count is unsupported, or streams fail to start.
pub async fn start_call(
    config: CallAudioConfig,
    on_capture: impl FnMut(&[f32]) + Send + 'static,
) -> Result<CallAudio, PipeWireError> {
    meridian_loop::off_thread(move || CallAudio::start(config, on_capture))
        .await
        .map_err(|_| PipeWireError::ThreadEnded)?
}

/// Starts a standalone [`AudioCapture`] microphone stream off the UI main loop.
///
/// # Errors
/// When PipeWire cannot be reached or channel count is unsupported.
pub async fn start_capture(
    config: AudioCaptureConfig,
    on_capture: impl FnMut(&[f32]) + Send + 'static,
) -> Result<AudioCapture, PipeWireError> {
    meridian_loop::off_thread(move || AudioCapture::start(config, on_capture))
        .await
        .map_err(|_| PipeWireError::ThreadEnded)?
}

/// Maximum encoded Opus packet buffer size in bytes.
const MAX_OPUS_PACKET_BYTES: usize = 4000;
/// Maximum Opus frame duration at 48 kHz (120 ms = 5760 samples per channel).
const MAX_OPUS_FRAME_SAMPLES: usize = 5760;

/// Why an Opus encoder or decoder call failed.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum OpusError {
    #[error("Opus error: {0}")]
    Codec(#[source] ArcError),
    #[error("unsupported Opus channel count {0} (must be 1 or 2)")]
    Channels(u8),
}

fn opus_err(error: opus::Error) -> OpusError {
    OpusError::Codec(ArcError::new(error))
}

/// Opus encoder tuning preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OpusPreset {
    /// Interactive voice calls (optimized for speech intelligibility and FEC).
    Voip,
    /// Music and voice-note recordings.
    Audio,
}

/// Realtime Opus audio encoder for calls and voice notes.
pub struct OpusEncoder {
    encoder: opus::Encoder,
    channels: usize,
    sample_rate: u32,
}

impl fmt::Debug for OpusEncoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpusEncoder")
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .finish_non_exhaustive()
    }
}

impl OpusEncoder {
    /// Creates a new Opus encoder at `sample_rate` Hz (`8000`, `12000`, `16000`,
    /// `24000`, or `48000`) with `1` (mono) or `2` (stereo) channels.
    ///
    /// # Errors
    /// When `channels` is not 1 or 2, or libopus rejects the parameters.
    pub fn new(
        sample_rate: u32,
        channels: u8,
        preset: OpusPreset,
        bitrate_bps: i32,
    ) -> Result<Self, OpusError> {
        let opus_ch = match channels {
            1 => opus::Channels::Mono,
            2 => opus::Channels::Stereo,
            other => return Err(OpusError::Channels(other)),
        };
        let app = match preset {
            OpusPreset::Voip => opus::Application::Voip,
            OpusPreset::Audio => opus::Application::Audio,
        };
        let mut encoder = opus::Encoder::new(sample_rate, opus_ch, app).map_err(opus_err)?;
        encoder
            .set_bitrate(opus::Bitrate::Bits(bitrate_bps.clamp(6_000, 510_000)))
            .map_err(opus_err)?;
        if preset == OpusPreset::Voip {
            let _ = encoder.set_inband_fec(true);
            let _ = encoder.set_packet_loss_perc(10);
        }
        Ok(Self {
            encoder,
            channels: usize::from(channels),
            sample_rate,
        })
    }

    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Updates target bitrate in bits per second.
    ///
    /// # Errors
    /// When libopus rejects the bitrate.
    pub fn set_bitrate(&mut self, bitrate_bps: i32) -> Result<(), OpusError> {
        self.encoder
            .set_bitrate(opus::Bitrate::Bits(bitrate_bps.clamp(6_000, 510_000)))
            .map_err(opus_err)?;
        Ok(())
    }

    /// Enables or disables Opus in-band forward error correction (FEC).
    ///
    /// # Errors
    /// When libopus rejects the option.
    pub fn set_inband_fec(&mut self, enabled: bool) -> Result<(), OpusError> {
        self.encoder.set_inband_fec(enabled).map_err(opus_err)?;
        Ok(())
    }

    /// Configures expected packet loss percentage (`0..=100`) to guide FEC.
    ///
    /// # Errors
    /// When libopus rejects the option.
    pub fn set_packet_loss_perc(&mut self, percent: i32) -> Result<(), OpusError> {
        self.encoder
            .set_packet_loss_perc(percent.clamp(0, 100))
            .map_err(opus_err)?;
        Ok(())
    }

    /// Algorithmic encoder lookahead in samples (for container `pre_skip`).
    ///
    /// # Errors
    /// When querying libopus fails.
    pub fn lookahead(&mut self) -> Result<u16, OpusError> {
        let samples = self.encoder.get_lookahead().map_err(opus_err)?;
        Ok(u16::try_from(samples).unwrap_or(0))
    }

    /// Encodes one interleaved `f32` PCM frame (e.g. 960 samples/ch = 20 ms at 48 kHz).
    ///
    /// # Errors
    /// When frame length is invalid or encoding fails.
    pub fn encode(&mut self, pcm_f32: &[f32]) -> Result<Vec<u8>, OpusError> {
        let mut out = vec![0u8; MAX_OPUS_PACKET_BYTES];
        let written = self
            .encoder
            .encode_float(pcm_f32, &mut out)
            .map_err(opus_err)?;
        out.truncate(written);
        Ok(out)
    }
}

/// Realtime Opus audio decoder with packet-loss concealment (PLC).
pub struct OpusDecoder {
    decoder: opus::Decoder,
    channels: usize,
    sample_rate: u32,
    scratch: Vec<f32>,
}

impl fmt::Debug for OpusDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpusDecoder")
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .finish_non_exhaustive()
    }
}

impl OpusDecoder {
    /// Creates an Opus decoder at `sample_rate` Hz with `1` or `2` channels.
    ///
    /// # Errors
    /// When `channels` is not 1 or 2, or libopus rejects the parameters.
    pub fn new(sample_rate: u32, channels: u8) -> Result<Self, OpusError> {
        let opus_ch = match channels {
            1 => opus::Channels::Mono,
            2 => opus::Channels::Stereo,
            other => return Err(OpusError::Channels(other)),
        };
        let ch_usize = usize::from(channels);
        let decoder = opus::Decoder::new(sample_rate, opus_ch).map_err(opus_err)?;
        Ok(Self {
            decoder,
            channels: ch_usize,
            sample_rate,
            scratch: vec![0.0; MAX_OPUS_FRAME_SAMPLES * ch_usize],
        })
    }

    #[must_use]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    #[must_use]
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Decodes `packet` and appends interleaved `f32` samples to `out`, returning
    /// the number of decoded frames per channel.
    ///
    /// # Errors
    /// When decoding fails.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<usize, OpusError> {
        let frames = self
            .decoder
            .decode_float(packet, &mut self.scratch, false)
            .map_err(opus_err)?;
        out.extend_from_slice(&self.scratch[..frames * self.channels]);
        Ok(frames)
    }

    /// Recovers a lost packet using in-band forward error correction (FEC) carried
    /// by `next_packet`, appending `frame_samples` per-channel `f32` PCM to `out`.
    ///
    /// # Errors
    /// When decoding fails.
    pub fn decode_fec(
        &mut self,
        next_packet: &[u8],
        frame_samples: usize,
        out: &mut Vec<f32>,
    ) -> Result<usize, OpusError> {
        let clamped = frame_samples.min(MAX_OPUS_FRAME_SAMPLES);
        let slice = &mut self.scratch[..clamped * self.channels];
        let frames = self
            .decoder
            .decode_float(next_packet, slice, true)
            .map_err(opus_err)?;
        out.extend_from_slice(&self.scratch[..frames * self.channels]);
        Ok(frames)
    }

    /// Generates `frame_samples` per-channel concealment audio for a lost packet.
    ///
    /// # Errors
    /// When PLC fails.
    pub fn decode_plc(
        &mut self,
        frame_samples: usize,
        out: &mut Vec<f32>,
    ) -> Result<usize, OpusError> {
        let clamped = frame_samples.min(MAX_OPUS_FRAME_SAMPLES);
        let slice = &mut self.scratch[..clamped * self.channels];
        let frames = self
            .decoder
            .decode_float(&[], slice, false)
            .map_err(opus_err)?;
        out.extend_from_slice(&self.scratch[..frames * self.channels]);
        Ok(frames)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_voip_roundtrip_and_plc() {
        let mut enc = OpusEncoder::new(48_000, 1, OpusPreset::Voip, 32_000).expect("encoder");
        let mut dec = OpusDecoder::new(48_000, 1).expect("decoder");
        let pcm: Vec<f32> = (0..960).map(|i| (i as f32 * 0.05).sin() * 0.25).collect();
        let packet = enc.encode(&pcm).expect("encoded");
        assert_ne!(packet, [] as [u8; 0]);

        let mut decoded = Vec::new();
        let frames = dec.decode(&packet, &mut decoded).expect("decoded");
        assert_eq!(frames, 960);
        assert_eq!(decoded.len(), 960);

        let mut plc = Vec::new();
        let plc_frames = dec.decode_plc(960, &mut plc).expect("plc");
        assert_eq!(plc_frames, 960);
        assert_eq!(plc.len(), 960);

        let packet2 = enc.encode(&pcm).expect("encoded second");
        let mut fec = Vec::new();
        let fec_frames = dec.decode_fec(&packet2, 960, &mut fec).expect("fec");
        assert_eq!(fec_frames, 960);
        assert_eq!(fec.len(), 960);
    }

    #[test]
    fn rejects_invalid_channel_count() {
        assert!(matches!(
            OpusEncoder::new(48_000, 6, OpusPreset::Voip, 32_000),
            Err(OpusError::Channels(6))
        ));
    }
}
