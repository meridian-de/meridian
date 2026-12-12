//! Unified media container index supporting MP4 (ISO BMFF) and Matroska/WebM.

use std::{
    fs::File,
    io::{self, BufReader, Read, Seek, SeekFrom},
    path::Path,
    time::Duration,
};

use crate::{
    mkv::{EBML_MAGIC, MkvError, MkvIndex},
    mp4::{AudioTrack, Mp4Error, Mp4Index, Orientation, VideoSample, length_prefixed_to_annex_b},
    nal::{Codec, ParameterSets},
};

/// Maximum single video or audio sample read into memory (64 MiB).
const MAX_SAMPLE_BYTES: usize = 64 << 20;

/// Video codecs supported by playback containers and realtime call streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    H264,
    H265,
    Vp8,
    Vp9,
    Av1,
}

impl VideoCodec {
    /// Returns the NAL-based [`Codec`] for H.264 and H.265, or `None` for VP8/VP9/AV1.
    #[must_use]
    pub const fn as_nal_codec(self) -> Option<Codec> {
        match self {
            Self::H264 => Some(Codec::H264),
            Self::H265 => Some(Codec::H265),
            Self::Vp8 | Self::Vp9 | Self::Av1 => None,
        }
    }
}

impl From<Codec> for VideoCodec {
    fn from(codec: Codec) -> Self {
        match codec {
            Codec::H264 => Self::H264,
            Codec::H265 => Self::H265,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MediaError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Mp4(#[from] Mp4Error),
    #[error(transparent)]
    Mkv(#[from] MkvError),
    #[error("container sample out of range or missing track: {0}")]
    Invalid(&'static str),
}

/// Container-agnostic indexed video track.
#[derive(Debug, Clone)]
pub struct MediaVideoTrack {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub orientation: Orientation,
    pub nal_length_size: u8,
    pub parameter_sets: ParameterSets,
    pub parameter_sets_annex_b: Vec<u8>,
    pub duration: Duration,
    pub samples: Vec<VideoSample>,
}

impl MediaVideoTrack {
    /// Returns the index of the latest keyframe at or before `target` (or `0`).
    #[must_use]
    pub fn keyframe_index_at(&self, target: Duration) -> Option<usize> {
        if self.samples.is_empty() {
            return None;
        }
        let mut best: Option<(usize, Duration)> = None;
        for (index, sample) in self.samples.iter().enumerate() {
            if sample.keyframe
                && sample.pts <= target
                && best.is_none_or(|(_, best_pts)| sample.pts >= best_pts)
            {
                best = Some((index, sample.pts));
            }
        }
        Some(best.map_or(0, |(index, _)| index))
    }

    /// Largest single video packet size in bytes, including parameter set overhead.
    #[must_use]
    pub fn largest_packet_bytes(&self) -> usize {
        let max_sample = self
            .samples
            .iter()
            .map(|s| s.size as usize)
            .max()
            .unwrap_or(0);
        let sets_len = if self.parameter_sets_annex_b.is_empty() {
            self.parameter_sets.annex_b().len()
        } else {
            self.parameter_sets_annex_b.len()
        };
        max_sample.saturating_add(sets_len).saturating_add(4096)
    }
}

/// Container-agnostic media index for MP4 and Matroska/WebM files.
#[derive(Debug, Clone)]
pub struct MediaIndex {
    pub video: MediaVideoTrack,
    /// Every supported audio track; callers pick one by its position.
    pub audio: Vec<AudioTrack>,
}

impl MediaIndex {
    /// Opens and parses an MP4, MKV, or `WebM` file from disk.
    ///
    /// # Errors
    /// When the file cannot be read, is malformed, or has no supported video track.
    pub fn open(path: impl AsRef<Path>) -> Result<(Self, File), MediaError> {
        let mut file = File::open(path)?;
        let index = {
            let mut buffered = BufReader::new(&mut file);
            Self::parse(&mut buffered)?
        };
        Ok((index, file))
    }

    /// Detects the container format by magic bytes and parses its track index.
    ///
    /// # Errors
    /// When the stream is malformed or lacks a supported video track.
    pub fn parse<R: Read + Seek>(reader: &mut R) -> Result<Self, MediaError> {
        reader.seek(SeekFrom::Start(0))?;
        let mut magic = [0u8; 4];
        let is_ebml = reader.read_exact(&mut magic).is_ok() && magic == EBML_MAGIC;
        reader.seek(SeekFrom::Start(0))?;

        if is_ebml {
            let mkv = MkvIndex::parse(reader)?;
            Ok(Self {
                video: MediaVideoTrack {
                    codec: mkv.video.codec,
                    width: mkv.video.width,
                    height: mkv.video.height,
                    orientation: mkv.video.orientation,
                    nal_length_size: mkv.video.nal_length_size,
                    parameter_sets: mkv.video.parameter_sets,
                    parameter_sets_annex_b: mkv.video.parameter_sets_annex_b,
                    duration: mkv.video.duration,
                    samples: mkv.video.samples,
                },
                audio: mkv.audio,
            })
        } else {
            let mp4 = Mp4Index::parse(reader)?;
            Ok(Self {
                video: MediaVideoTrack {
                    codec: mp4.video.codec.into(),
                    width: mp4.video.width,
                    height: mp4.video.height,
                    orientation: mp4.video.orientation,
                    nal_length_size: mp4.video.nal_length_size,
                    parameter_sets: mp4.video.parameter_sets,
                    parameter_sets_annex_b: mp4.video.parameter_sets_annex_b,
                    duration: mp4.video.duration,
                    samples: mp4.video.samples,
                },
                audio: mp4.audio,
            })
        }
    }

    /// Overall presentation duration.
    #[must_use]
    pub fn duration(&self) -> Duration {
        self.video.duration
    }

    /// Reads video sample `index` into `out`, converting length-prefixed NALs
    /// into Annex B (with optional parameter sets) for H.264/H.265 and returning
    /// raw frames for VP8/VP9/AV1.
    ///
    /// # Errors
    /// When reading fails or the sample exceeds bounds.
    pub fn read_video_packet<R: Read + Seek>(
        &self,
        reader: &mut R,
        index: usize,
        include_parameter_sets: bool,
        out: &mut Vec<u8>,
    ) -> Result<(), MediaError> {
        let sample = self
            .video
            .samples
            .get(index)
            .ok_or(MediaError::Invalid("video sample index out of range"))?;
        let raw = read_sample(reader, sample.offset, sample.size)?;
        out.clear();
        if self.video.codec.as_nal_codec().is_some() && self.video.nal_length_size > 0 {
            if include_parameter_sets {
                if self.video.parameter_sets_annex_b.is_empty() {
                    out.extend_from_slice(&self.video.parameter_sets.annex_b());
                } else {
                    out.extend_from_slice(&self.video.parameter_sets_annex_b);
                }
            }
            length_prefixed_to_annex_b(&raw, self.video.nal_length_size, out)?;
        } else {
            out.extend_from_slice(&raw);
        }
        Ok(())
    }

    /// Reads raw packet `index` of audio track `track` into `out`.
    ///
    /// # Errors
    /// When the container has no such audio track, reading fails, or the sample exceeds bounds.
    pub fn read_audio_packet<R: Read + Seek>(
        &self,
        reader: &mut R,
        track: usize,
        index: usize,
        out: &mut Vec<u8>,
    ) -> Result<(), MediaError> {
        let audio = self
            .audio
            .get(track)
            .ok_or(MediaError::Invalid("media has no such audio track"))?;
        let sample = audio
            .samples
            .get(index)
            .ok_or(MediaError::Invalid("audio sample index out of range"))?;
        let raw = read_sample(reader, sample.offset, sample.size)?;
        out.clear();
        out.extend_from_slice(&raw);
        Ok(())
    }
}

fn read_sample<R: Read + Seek>(
    reader: &mut R,
    offset: u64,
    size: u32,
) -> Result<Vec<u8>, MediaError> {
    let len = size as usize;
    if len > MAX_SAMPLE_BYTES {
        return Err(MediaError::Invalid("sample exceeds 64 MiB limit"));
    }
    reader.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    Ok(buf)
}
