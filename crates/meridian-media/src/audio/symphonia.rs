//! Pure-Rust decoding: container packets (AAC-LC, MP3, FLAC, ALAC, PCM) and
//! whole audio files and streams (MP4, Matroska, Ogg, WAV, FLAC, MP3, ADTS).

use std::{
    io::{self, Read, Seek, SeekFrom},
    time::Duration,
};

use symphonia::core::{
    audio::{AudioBufferRef, Channels, SampleBuffer, SignalSpec},
    codecs::{self, CodecParameters, CodecType, Decoder, DecoderOptions},
    errors::Error,
    formats::{FormatOptions, FormatReader, Packet, SeekMode, SeekTo, Track},
    io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions},
    meta::MetadataOptions,
    probe::Hint,
    units::{Time, TimeBase},
};

use super::{AudioError, OUTPUT_MAX_CHANNELS, append_downmixed};
use crate::mp4::{AudioCodec, AudioTrack};

/// Decodes one container track's packets.
pub(super) struct PacketDecoder {
    decoder: Box<dyn Decoder>,
    samples: Option<SampleBuffer<f32>>,
    sample_rate: u32,
    channels: usize,
}

impl PacketDecoder {
    pub(super) fn open(track: &AudioTrack) -> Result<Self, AudioError> {
        let params = codec_parameters(track).ok_or(AudioError::Unsupported(track.codec.name()))?;
        let decoder = symphonia::default::get_codecs().make(&params, &DecoderOptions::default())?;
        let opened = decoder.codec_params();
        Ok(Self {
            sample_rate: opened.sample_rate.unwrap_or(track.sample_rate),
            channels: opened
                .channels
                .map_or(usize::from(track.channels), Channels::count),
            decoder,
            samples: None,
        })
    }

    pub(super) fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub(super) fn channels(&self) -> usize {
        self.channels.clamp(1, OUTPUT_MAX_CHANNELS)
    }

    pub(super) fn decode(&mut self, packet: &[u8], out: &mut Vec<f32>) -> Result<(), AudioError> {
        let packet = Packet::new_from_slice(0, 0, 0, packet);
        let decoded = self.decoder.decode(&packet)?;
        let spec = append_decoded(decoded, &mut self.samples, out);
        self.sample_rate = spec.rate;
        self.channels = spec.channels.count();
        Ok(())
    }

    pub(super) fn reset(&mut self) {
        self.decoder.reset();
    }
}

/// Appends `decoded` to `out` as interleaved samples of at most two
/// channels, returning its signal layout.
fn append_decoded(
    decoded: AudioBufferRef<'_>,
    samples: &mut Option<SampleBuffer<f32>>,
    out: &mut Vec<f32>,
) -> SignalSpec {
    let spec = *decoded.spec();
    let channels = spec.channels.count();
    let needed = decoded.capacity() * channels;
    let buffer = match samples {
        Some(buffer) if buffer.capacity() >= needed => buffer,
        _ => samples.insert(SampleBuffer::new(decoded.capacity() as u64, spec)),
    };
    buffer.copy_interleaved_ref(decoded);
    append_downmixed(buffer.samples(), channels, out, |sample| sample);
    spec
}

fn codec_parameters(track: &AudioTrack) -> Option<CodecParameters> {
    let mut params = CodecParameters::new();
    params
        .with_sample_rate(track.sample_rate)
        .with_channels(channel_mask(usize::from(track.channels)));
    match &track.codec {
        AudioCodec::Aac { config } => {
            params
                .for_codec(codecs::CODEC_TYPE_AAC)
                .with_extra_data(config.clone().into_boxed_slice());
        }
        AudioCodec::Mp3 => {
            params.for_codec(codecs::CODEC_TYPE_MP3);
        }
        AudioCodec::Flac { stream_info } => {
            params
                .for_codec(codecs::CODEC_TYPE_FLAC)
                .with_extra_data(stream_info.clone().into_boxed_slice());
        }
        AudioCodec::Alac { config } => {
            params
                .for_codec(codecs::CODEC_TYPE_ALAC)
                .with_extra_data(config.clone().into_boxed_slice());
        }
        &AudioCodec::Pcm {
            bits,
            float,
            big_endian,
        } => {
            let frame_bytes = usize::from(bits / 8) * usize::from(track.channels.max(1));
            let largest = track.samples.iter().map(|sample| sample.size).max()?;
            params
                .for_codec(pcm_codec(bits, float, big_endian)?)
                .with_bits_per_coded_sample(u32::from(bits))
                .with_max_frames_per_packet((largest as usize / frame_bytes.max(1)) as u64);
        }
        AudioCodec::Opus | AudioCodec::Vorbis { .. } | AudioCodec::Ac3 | AudioCodec::Eac3 => {
            return None;
        }
    }
    Some(params)
}

fn pcm_codec(bits: u8, float: bool, big_endian: bool) -> Option<CodecType> {
    Some(match (bits, float, big_endian) {
        // Matroska stores 8-bit integer PCM unsigned.
        (8, false, _) => codecs::CODEC_TYPE_PCM_U8,
        (16, false, false) => codecs::CODEC_TYPE_PCM_S16LE,
        (16, false, true) => codecs::CODEC_TYPE_PCM_S16BE,
        (24, false, false) => codecs::CODEC_TYPE_PCM_S24LE,
        (24, false, true) => codecs::CODEC_TYPE_PCM_S24BE,
        (32, false, false) => codecs::CODEC_TYPE_PCM_S32LE,
        (32, false, true) => codecs::CODEC_TYPE_PCM_S32BE,
        (32, true, false) => codecs::CODEC_TYPE_PCM_F32LE,
        (32, true, true) => codecs::CODEC_TYPE_PCM_F32BE,
        (64, true, false) => codecs::CODEC_TYPE_PCM_F64LE,
        (64, true, true) => codecs::CODEC_TYPE_PCM_F64BE,
        _ => return None,
    })
}

/// The first `count` channel positions, for a container that gives only a count.
fn channel_mask(count: usize) -> Channels {
    let bits = u32::try_from((1u64 << count.clamp(1, 32)) - 1).unwrap_or(u32::MAX);
    Channels::from_bits_truncate(bits)
}

/// One decodable audio track of an [`AudioFile`].
#[derive(Debug, Clone, PartialEq)]
pub struct FileTrack {
    pub id: u32,
    /// The codec's short name (`"aac"`, `"flac"`, ...).
    pub codec: &'static str,
    /// The language tag the container gives the track.
    pub language: Option<String>,
    pub sample_rate: Option<u32>,
    pub channels: Option<usize>,
    pub duration: Option<Duration>,
}

/// An audio file or stream demuxed and decoded in pure Rust: MP4 and M4A,
/// Matroska and `WebM`, Ogg, WAV, FLAC, MP3 and ADTS AAC.
pub struct AudioFile {
    format: Box<dyn FormatReader>,
    tracks: Vec<FileTrack>,
    track: usize,
    decoder: Box<dyn Decoder>,
    samples: Option<SampleBuffer<f32>>,
    sample_rate: u32,
    channels: usize,
    /// Where the last seek asked to land, until a packet reaches past it.
    seek_target: Option<Duration>,
}

impl AudioFile {
    /// Probes `reader` for its container, using the file `extension` as a
    /// hint when known, and opens a decoder for its first audio track.
    ///
    /// # Errors
    /// When the container is not recognized, has no decodable audio track,
    /// or reading fails.
    pub fn open<R: Read + Seek + Send + Sync + 'static>(
        reader: R,
        extension: Option<&str>,
    ) -> Result<Self, AudioError> {
        let source = Source::new(reader)?;
        let stream = MediaSourceStream::new(Box::new(source), MediaSourceStreamOptions::default());
        let mut hint = Hint::new();
        if let Some(extension) = extension {
            hint.with_extension(extension);
        }
        let options = FormatOptions {
            enable_gapless: true,
            ..FormatOptions::default()
        };
        let probed = symphonia::default::get_probe().format(
            &hint,
            stream,
            &options,
            &MetadataOptions::default(),
        )?;
        let format = probed.format;
        let tracks = file_tracks(format.tracks());
        let first = tracks.first().ok_or(AudioError::NoTrack(0))?;
        let decoder = open_decoder(format.tracks(), first.id)?;
        let mut file = Self {
            format,
            tracks,
            track: 0,
            decoder,
            samples: None,
            sample_rate: 0,
            channels: 0,
            seek_target: None,
        };
        file.refresh_format();
        Ok(file)
    }

    /// The decodable audio tracks, in container order.
    pub fn tracks(&self) -> &[FileTrack] {
        &self.tracks
    }

    /// The position in [`Self::tracks`] of the track being decoded.
    pub fn track(&self) -> usize {
        self.track
    }

    /// Switches decoding to track `index` of [`Self::tracks`].
    ///
    /// # Errors
    /// When there is no such track or its decoder cannot be opened.
    pub fn select_track(&mut self, index: usize) -> Result<(), AudioError> {
        let id = self.tracks.get(index).ok_or(AudioError::NoTrack(index))?.id;
        self.decoder = open_decoder(self.format.tracks(), id)?;
        self.track = index;
        self.samples = None;
        self.refresh_format();
        Ok(())
    }

    /// Sample rate of the decoded samples.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Channels of the decoded samples, folded to at most two.
    pub fn channels(&self) -> usize {
        self.channels.clamp(1, OUTPUT_MAX_CHANNELS)
    }

    /// Length of the track being decoded, when the container states it.
    pub fn duration(&self) -> Option<Duration> {
        self.tracks.get(self.track)?.duration
    }

    /// Moves decoding to `position`, returning where decoding resumes: the
    /// next decoded samples start there, the part of their packet before it
    /// dropped.
    ///
    /// # Errors
    /// When the stream cannot seek there.
    pub fn seek(&mut self, position: Duration) -> Result<Duration, AudioError> {
        let id = self.tracks[self.track].id;
        let time = Time::new(position.as_secs(), f64::from(position.subsec_nanos()) / 1e9);
        let seeked = self.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time,
                track_id: Some(id),
            },
        )?;
        self.decoder.reset();
        let target = self.timestamp(seeked.required_ts);
        self.seek_target = Some(target);
        Ok(target)
    }

    /// Decodes the next packet of the selected track, appending interleaved
    /// samples to `out`, and returns its presentation time, or `None` at the
    /// end of the stream.
    ///
    /// # Errors
    /// When reading fails or the packet does not decode; decoding may go on
    /// with the next call.
    pub fn decode_next(&mut self, out: &mut Vec<f32>) -> Result<Option<Duration>, AudioError> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(packet) => packet,
                Err(Error::IoError(err)) if err.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(Error::ResetRequired) => {
                    self.reopen()?;
                    continue;
                }
                Err(err) => return Err(err.into()),
            };
            if packet.track_id() != self.tracks[self.track].id {
                continue;
            }
            let decoded = self.decoder.decode(&packet)?;
            let start = out.len();
            let spec = append_decoded(decoded, &mut self.samples, out);
            self.sample_rate = spec.rate;
            self.channels = spec.channels.count();
            let pts = self.timestamp(packet.ts());
            return Ok(Some(self.trim_to_seek_target(pts, start, out)));
        }
    }

    /// Drops the samples appended from `start` that lie before the pending
    /// seek target, returning the time of the first sample kept.
    fn trim_to_seek_target(&mut self, pts: Duration, start: usize, out: &mut Vec<f32>) -> Duration {
        let Some(target) = self.seek_target.take() else {
            return pts;
        };
        let early = target.saturating_sub(pts);
        let frames = (early.as_secs_f64() * f64::from(self.sample_rate)).round() as usize;
        let samples = frames.saturating_mul(self.channels());
        if samples >= out.len() - start {
            out.truncate(start);
            self.seek_target = Some(target);
            return target;
        }
        out.drain(start..start + samples);
        pts.max(target)
    }

    /// Picks the tracks up again after a chained stream changed them.
    fn reopen(&mut self) -> Result<(), AudioError> {
        self.tracks = file_tracks(self.format.tracks());
        self.track = 0;
        let first = self.tracks.first().ok_or(AudioError::NoTrack(0))?;
        self.decoder = open_decoder(self.format.tracks(), first.id)?;
        self.samples = None;
        self.refresh_format();
        Ok(())
    }

    fn refresh_format(&mut self) {
        let params = self.decoder.codec_params();
        self.sample_rate = params.sample_rate.unwrap_or(self.sample_rate);
        self.channels = params.channels.map_or(self.channels, Channels::count);
    }

    /// `ts` of the selected track as a time; audio tracks without a stated
    /// time base count timestamps in sample frames.
    fn timestamp(&self, ts: u64) -> Duration {
        let id = self.tracks[self.track].id;
        let time_base = self
            .format
            .tracks()
            .iter()
            .find(|track| track.id == id)
            .and_then(|track| track.codec_params.time_base)
            .unwrap_or_else(|| TimeBase::new(1, self.sample_rate.max(1)));
        time_to_duration(time_base, ts)
    }
}

fn time_to_duration(time_base: TimeBase, ts: u64) -> Duration {
    let time = time_base.calc_time(ts);
    Duration::from_secs(time.seconds).saturating_add(Duration::from_secs_f64(time.frac))
}

fn file_tracks(tracks: &[Track]) -> Vec<FileTrack> {
    let registry = symphonia::default::get_codecs();
    tracks
        .iter()
        .filter_map(|track| {
            let params = &track.codec_params;
            let descriptor = registry.get_codec(params.codec)?;
            Some(FileTrack {
                id: track.id,
                codec: descriptor.short_name,
                language: track.language.clone().filter(|tag| tag != "und"),
                sample_rate: params.sample_rate,
                channels: params.channels.map(Channels::count),
                duration: params
                    .time_base
                    .zip(params.n_frames)
                    .map(|(time_base, frames)| time_to_duration(time_base, frames)),
            })
        })
        .collect()
}

fn open_decoder(tracks: &[Track], id: u32) -> Result<Box<dyn Decoder>, AudioError> {
    let track = tracks
        .iter()
        .find(|track| track.id == id)
        .ok_or(AudioError::NoTrack(id as usize))?;
    Ok(symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?)
}

/// Any seekable reader as a symphonia source; its length is known when the
/// reader can seek to its end.
struct Source<R> {
    reader: R,
    len: Option<u64>,
}

impl<R: Read + Seek> Source<R> {
    fn new(mut reader: R) -> io::Result<Self> {
        let len = match reader.seek(SeekFrom::End(0)) {
            Ok(len) => Some(len),
            Err(err) if err.kind() == io::ErrorKind::Unsupported => None,
            Err(err) => return Err(err),
        };
        reader.seek(SeekFrom::Start(0))?;
        Ok(Self { reader, len })
    }
}

impl<R: Read> Read for Source<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buf)
    }
}

impl<R: Seek> Seek for Source<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.reader.seek(pos)
    }
}

impl<R: Read + Seek + Send + Sync> MediaSource for Source<R> {
    fn is_seekable(&self) -> bool {
        self.len.is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.len
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::{audio::AudioDecoder, mp4::AudioSample};

    const RATE: u32 = 8_000;
    /// AAC-LC `AudioSpecificConfig`: 44.1 kHz, mono.
    const AAC_LC_MONO: [u8; 2] = [0x12, 0x08];
    /// A raw AAC-LC frame holding one channel element without spectral data.
    const AAC_SILENT_FRAME: [u8; 4] = [0x01, 0x40, 0x20, 0x07];
    /// MPEG-1 Layer III, 128 kbit/s, 44.1 kHz, mono: 417 bytes per frame.
    const MP3_HEADER: [u8; 4] = [0xff, 0xfb, 0x90, 0xc0];
    const MP3_FRAME_BYTES: usize = 417;

    fn ramp(count: usize) -> Vec<i16> {
        (0..count)
            .map(|index| i16::try_from(index * 1000).unwrap() - 8000)
            .collect()
    }

    fn as_f32(samples: &[i16]) -> Vec<f32> {
        samples
            .iter()
            .map(|&sample| f32::from(sample) / 32768.0)
            .collect()
    }

    fn assert_samples_eq(decoded: &[f32], expected: &[f32]) {
        assert_eq!(decoded.len(), expected.len());
        for (got, want) in decoded.iter().zip(expected) {
            assert!((got - want).abs() < 1e-6, "{got} != {want}");
        }
    }

    fn wav(samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&1u16.to_le_bytes());
        fmt.extend_from_slice(&1u16.to_le_bytes());
        fmt.extend_from_slice(&RATE.to_le_bytes());
        fmt.extend_from_slice(&(RATE * 2).to_le_bytes());
        fmt.extend_from_slice(&2u16.to_le_bytes());
        fmt.extend_from_slice(&16u16.to_le_bytes());
        let chunk = |id: &[u8], body: &[u8]| {
            [id, &u32::try_from(body.len()).unwrap().to_le_bytes(), body].concat()
        };
        let body = [&b"WAVE"[..], &chunk(b"fmt ", &fmt), &chunk(b"data", &data)].concat();
        chunk(b"RIFF", &body)
    }

    fn crc8(bytes: &[u8]) -> u8 {
        bytes.iter().fold(0u8, |crc, &byte| {
            (0..8).fold(crc ^ byte, |crc, _| {
                if crc & 0x80 == 0 {
                    crc << 1
                } else {
                    (crc << 1) ^ 0x07
                }
            })
        })
    }

    fn crc16(bytes: &[u8]) -> u16 {
        bytes.iter().fold(0u16, |crc, &byte| {
            (0..8).fold(crc ^ (u16::from(byte) << 8), |crc, _| {
                if crc & 0x8000 == 0 {
                    crc << 1
                } else {
                    (crc << 1) ^ 0x8005
                }
            })
        })
    }

    const FLAC_BLOCK: usize = 16;

    fn flac_stream_info(total: usize) -> Vec<u8> {
        let block = u16::try_from(FLAC_BLOCK).unwrap().to_be_bytes();
        let mut info = [block, block].concat();
        info.extend_from_slice(&[0; 6]);
        let packed = (u64::from(RATE) << 44) | (15 << 36) | total as u64;
        info.extend_from_slice(&packed.to_be_bytes());
        info.extend_from_slice(&[0; 16]);
        info
    }

    /// One mono 16-bit FLAC frame of verbatim samples.
    fn flac_frame(number: u8, samples: &[i16]) -> Vec<u8> {
        let mut frame = vec![0xff, 0xf8, 0x60, 0x08, number, (samples.len() - 1) as u8];
        frame.push(crc8(&frame));
        frame.push(0x02);
        frame.extend(samples.iter().flat_map(|sample| sample.to_be_bytes()));
        let crc = crc16(&frame);
        frame.extend_from_slice(&crc.to_be_bytes());
        frame
    }

    fn flac(samples: &[i16]) -> Vec<u8> {
        let mut file = b"fLaC\x80\x00\x00\x22".to_vec();
        file.extend_from_slice(&flac_stream_info(samples.len()));
        for (number, block) in samples.chunks(FLAC_BLOCK).enumerate() {
            file.extend_from_slice(&flac_frame(u8::try_from(number).unwrap(), block));
        }
        file
    }

    fn mp3_frame() -> Vec<u8> {
        let mut frame = MP3_HEADER.to_vec();
        frame.resize(MP3_FRAME_BYTES, 0);
        frame
    }

    fn adts_frame() -> Vec<u8> {
        [
            &[0xff, 0xf1, 0x50, 0x40, 0x01, 0x7f, 0xfc][..],
            &AAC_SILENT_FRAME,
        ]
        .concat()
    }

    fn decode_file(bytes: Vec<u8>, extension: &str) -> (AudioFile, Vec<f32>, usize) {
        let mut file = AudioFile::open(Cursor::new(bytes), Some(extension)).expect("opens");
        let mut pcm = Vec::new();
        let mut packets = 0;
        while file.decode_next(&mut pcm).expect("decodes").is_some() {
            packets += 1;
        }
        (file, pcm, packets)
    }

    fn track(codec: AudioCodec, sample_rate: u32, largest: u32) -> AudioTrack {
        AudioTrack {
            codec,
            sample_rate,
            channels: 1,
            pre_skip: 0,
            timescale: sample_rate,
            samples: vec![AudioSample {
                offset: 0,
                size: largest,
                pts: Duration::ZERO,
                duration: Duration::ZERO,
            }],
            language: None,
            title: None,
        }
    }

    #[test]
    fn wav_file_decodes_to_its_samples_and_seeks() {
        let samples = ramp(17);
        let (mut file, pcm, _) = decode_file(wav(&samples), "wav");
        assert_eq!((file.sample_rate(), file.channels()), (RATE, 1));
        assert_eq!(file.tracks().len(), 1);
        assert_eq!(file.tracks()[0].codec, "pcm_s16le");
        assert_samples_eq(&pcm, &as_f32(&samples));

        let landed = file.seek(Duration::from_millis(1)).expect("seeks");
        assert_eq!(landed, Duration::from_millis(1));
        let mut rest = Vec::new();
        while file.decode_next(&mut rest).expect("decodes").is_some() {}
        assert_samples_eq(&rest, &as_f32(&samples[8..]));
    }

    #[test]
    fn flac_file_decodes_losslessly() {
        let samples = ramp(FLAC_BLOCK * 2);
        let (file, pcm, packets) = decode_file(flac(&samples), "flac");
        assert_eq!(packets, 2);
        assert_eq!(file.duration(), Some(Duration::from_millis(4)));
        assert_samples_eq(&pcm, &as_f32(&samples));
    }

    #[test]
    fn mp3_and_adts_files_decode_whole_frames() {
        let (file, pcm, packets) = decode_file(mp3_frame().repeat(4), "mp3");
        assert_eq!(file.sample_rate(), 44_100);
        assert_eq!(pcm.len(), packets * 1152);
        assert!(packets >= 3, "{packets} MP3 frames");
        assert!(pcm.iter().all(|sample| sample.abs() < 1e-3));

        let (file, pcm, packets) = decode_file(adts_frame().repeat(3), "aac");
        assert_eq!((file.sample_rate(), file.channels()), (44_100, 1));
        assert_eq!((packets, pcm.len()), (3, 3 * 1024));
        assert!(pcm.iter().all(|sample| sample.abs() < 1e-3));
    }

    #[test]
    fn missing_tracks_and_unknown_containers_are_errors() {
        let mut file = AudioFile::open(Cursor::new(wav(&ramp(4))), None).expect("opens");
        assert!(matches!(file.select_track(1), Err(AudioError::NoTrack(1))));
        file.select_track(0).expect("the only track");
        assert!(matches!(
            AudioFile::open(Cursor::new(vec![0u8; 64]), None),
            Err(AudioError::Symphonia(_))
        ));
    }

    #[test]
    fn container_packets_decode_in_pure_rust() {
        let mut aac = AudioDecoder::open(&track(
            AudioCodec::Aac {
                config: AAC_LC_MONO.to_vec(),
            },
            44_100,
            4,
        ))
        .expect("AAC-LC opens");
        let mut pcm = Vec::new();
        aac.decode(&AAC_SILENT_FRAME, &mut pcm)
            .expect("AAC-LC decodes");
        assert_eq!(
            (aac.sample_rate(), aac.channels(), pcm.len()),
            (44_100, 1, 1024)
        );

        let samples = ramp(FLAC_BLOCK);
        let mut flac = AudioDecoder::open(&track(
            AudioCodec::Flac {
                stream_info: flac_stream_info(FLAC_BLOCK),
            },
            RATE,
            64,
        ))
        .expect("FLAC opens");
        pcm.clear();
        flac.decode(&flac_frame(0, &samples), &mut pcm)
            .expect("FLAC decodes");
        assert_samples_eq(&pcm, &as_f32(&samples));

        let bytes: Vec<u8> = samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect();
        let pcm_track = track(
            AudioCodec::Pcm {
                bits: 16,
                float: false,
                big_endian: false,
            },
            RATE,
            u32::try_from(bytes.len()).unwrap(),
        );
        let mut wav_pcm = AudioDecoder::open(&pcm_track).expect("PCM opens");
        pcm.clear();
        wav_pcm.decode(&bytes, &mut pcm).expect("PCM decodes");
        assert_samples_eq(&pcm, &as_f32(&samples));

        let mut mp3 = AudioDecoder::open(&track(AudioCodec::Mp3, 44_100, 417)).expect("MP3 opens");
        pcm.clear();
        mp3.decode(&mp3_frame(), &mut pcm).expect("MP3 decodes");
        assert_eq!(pcm.len(), 1152);
    }
}
