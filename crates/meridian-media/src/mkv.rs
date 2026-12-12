//! Pure-Rust EBML / Matroska / `WebM` demuxer supporting H.264, H.265, VP8, VP9,
//! and AV1 video tracks plus Opus, Vorbis, AAC, MP3, FLAC, ALAC, AC-3, E-AC-3
//! and PCM audio tracks.

use std::{
    io::{self, Read, Seek, SeekFrom},
    time::Duration,
};

use crate::{
    container::VideoCodec,
    mp4::{
        AudioCodec, AudioSample, AudioTrack, Mp4Error, Orientation, VideoSample, flac_stream_info,
        label, parse_avcc, parse_hvcc,
    },
    nal::ParameterSets,
};

/// EBML magic header bytes (`0x1A 0x45 0xDF 0xA3`).
pub(crate) const EBML_MAGIC: [u8; 4] = [0x1A, 0x45, 0xDF, 0xA3];

const ID_EBML: u32 = 0x1A45_DFA3;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_SEEK_HEAD: u32 = 0x114D_9B74;
const ID_INFO: u32 = 0x1549_A966;
const ID_TIMESTAMP_SCALE: u32 = 0x002A_D7B1;
const ID_DURATION: u32 = 0x4489;
const ID_TRACKS: u32 = 0x1654_AE6B;
const ID_TRACK_ENTRY: u32 = 0xAE;
const ID_TRACK_NUMBER: u32 = 0xD7;
const ID_TRACK_TYPE: u32 = 0x83;
const ID_DEFAULT_DURATION: u32 = 0x0023_E383;
const ID_CODEC_ID: u32 = 0x86;
const ID_CODEC_PRIVATE: u32 = 0x63A2;
const ID_CODEC_DELAY: u32 = 0x56AA;
const ID_LANGUAGE: u32 = 0x0022_B59C;
const ID_LANGUAGE_BCP47: u32 = 0x0022_B59D;
const ID_NAME: u32 = 0x536E;
const ID_CONTENT_ENCODINGS: u32 = 0x6D80;
const ID_VIDEO: u32 = 0xE0;
const ID_PIXEL_WIDTH: u32 = 0xB0;
const ID_PIXEL_HEIGHT: u32 = 0xBA;
const ID_PROJECTION: u32 = 0x7670;
const ID_PROJECTION_POSE_ROLL: u32 = 0x7675;
const ID_AUDIO: u32 = 0xE1;
const ID_SAMPLING_FREQUENCY: u32 = 0xB5;
const ID_CHANNELS: u32 = 0x9F;
const ID_BIT_DEPTH: u32 = 0x6264;
const ID_CLUSTER: u32 = 0x1F43_B675;
const ID_TIMESTAMP: u32 = 0xE7;
const ID_SIMPLE_BLOCK: u32 = 0xA3;
const ID_BLOCK_GROUP: u32 = 0xA0;
const ID_BLOCK: u32 = 0xA1;
const ID_REFERENCE_BLOCK: u32 = 0xFB;
const ID_BLOCK_DURATION: u32 = 0x9B;
const ID_CUES: u32 = 0x1C53_BB6B;
const ID_ATTACHMENTS: u32 = 0x1941_A469;
const ID_CHAPTERS: u32 = 0x1043_A770;
const ID_TAGS: u32 = 0x1254_C367;

const DEFAULT_TIMESTAMP_SCALE_NS: u64 = 1_000_000;
const MAX_TRACKS: usize = 64;
/// Maximum size of a single Info/Tracks header element read into memory (16 MiB).
const MAX_HEADER_ELEMENT_BYTES: usize = 16 << 20;
/// Maximum size of a `CodecPrivate` payload (1 MiB).
const MAX_CODEC_PRIVATE_BYTES: usize = 1 << 20;
/// Maximum number of indexed samples per track (2M samples ~= 9 hours at 60 fps).
const MAX_SAMPLES: usize = 2_000_000;
/// Maximum size of a single block payload (64 MiB).
const MAX_BLOCK_BYTES: u64 = 64 << 20;
/// Maximum frames inside one laced Matroska block.
const MAX_LACE_FRAMES: usize = 256;

#[derive(Debug, thiserror::Error)]
pub enum MkvError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("malformed Matroska/WebM stream: {0}")]
    Malformed(&'static str),
    #[error("Matroska/WebM exceeds parser bound: {0}")]
    Limit(&'static str),
    #[error("Matroska/WebM has no supported video track")]
    NoVideoTrack,
    #[error("invalid codec configuration: {0}")]
    CodecConfig(#[from] Mp4Error),
}

/// Parsed Matroska/WebM video track metadata and sample index.
#[derive(Debug, Clone)]
pub struct MkvVideoTrack {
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

/// Parsed Matroska/WebM index.
#[derive(Debug, Clone)]
pub struct MkvIndex {
    pub video: MkvVideoTrack,
    /// Every supported audio track, ordered by track number.
    pub audio: Vec<AudioTrack>,
}

struct RawTrack {
    number: u64,
    track_type: u64,
    codec_id: String,
    codec_private: Vec<u8>,
    codec_delay_ns: u64,
    default_duration_ns: u64,
    has_content_encodings: bool,
    width: u32,
    height: u32,
    orientation: Orientation,
    sample_rate: u32,
    channels: u8,
    bit_depth: u8,
    language: Vec<u8>,
    language_bcp47: Vec<u8>,
    name: Vec<u8>,
}

impl Default for RawTrack {
    fn default() -> Self {
        Self {
            number: 0,
            track_type: 0,
            codec_id: String::new(),
            codec_private: Vec::new(),
            codec_delay_ns: 0,
            default_duration_ns: 0,
            has_content_encodings: false,
            width: 0,
            height: 0,
            orientation: Orientation::Normal,
            sample_rate: 48_000,
            channels: 2,
            bit_depth: 0,
            // The Matroska specification's default for an absent Language.
            language: b"eng".to_vec(),
            language_bcp47: Vec::new(),
            name: Vec::new(),
        }
    }
}

struct SelectedVideo {
    number: u64,
    default_duration: Duration,
    track: MkvVideoTrack,
}

struct SelectedAudio {
    number: u64,
    default_duration: Duration,
    track: AudioTrack,
}

impl MkvIndex {
    /// Parses a Matroska or `WebM` container from any seekable reader.
    ///
    /// # Errors
    /// When the stream is malformed, exceeds bounds, or lacks a supported video track.
    pub fn parse<R: Read + Seek>(reader: &mut R) -> Result<Self, MkvError> {
        let file_len = reader.seek(SeekFrom::End(0))?;
        reader.seek(SeekFrom::Start(0))?;

        let (ebml_id, ebml_size) =
            read_element_header(reader, file_len)?.ok_or(MkvError::Malformed("empty file"))?;
        if ebml_id != ID_EBML {
            return Err(MkvError::Malformed("missing EBML header"));
        }
        skip_element(reader, ebml_size, file_len)?;

        let (seg_id, seg_size) = read_element_header(reader, file_len)?
            .ok_or(MkvError::Malformed("missing Segment element"))?;
        if seg_id != ID_SEGMENT {
            return Err(MkvError::Malformed("expected Segment after EBML header"));
        }
        let seg_end = seg_size
            .and_then(|s| reader.stream_position().ok()?.checked_add(s))
            .map_or(file_len, |end| end.min(file_len));

        parse_segment(reader, seg_end)
    }
}

fn parse_segment<R: Read + Seek>(reader: &mut R, seg_end: u64) -> Result<MkvIndex, MkvError> {
    let mut timestamp_scale_ns = DEFAULT_TIMESTAMP_SCALE_NS;
    let mut info_duration_ticks: Option<f64> = None;
    let mut video_track: Option<SelectedVideo> = None;
    let mut audio_tracks: Vec<SelectedAudio> = Vec::new();

    while reader.stream_position()? < seg_end {
        let Some((id, size)) = read_element_header(reader, seg_end)? else {
            break;
        };
        let payload_start = reader.stream_position()?;
        let elem_end = size
            .and_then(|s| payload_start.checked_add(s))
            .map_or(seg_end, |end| end.min(seg_end));

        match id {
            ID_INFO => {
                if size.is_none() {
                    return Err(MkvError::Malformed("unknown-size Info element"));
                }
                let bytes =
                    read_bounded_bytes(reader, elem_end - payload_start, MAX_HEADER_ELEMENT_BYTES)?;
                parse_info(&bytes, &mut timestamp_scale_ns, &mut info_duration_ticks)?;
            }
            ID_TRACKS => {
                if size.is_none() {
                    return Err(MkvError::Malformed("unknown-size Tracks element"));
                }
                let bytes =
                    read_bounded_bytes(reader, elem_end - payload_start, MAX_HEADER_ELEMENT_BYTES)?;
                let tracks = parse_tracks(&bytes)?;
                select_tracks(tracks, &mut video_track, &mut audio_tracks)?;
            }
            ID_CLUSTER => {
                parse_cluster(
                    reader,
                    elem_end,
                    timestamp_scale_ns,
                    video_track.as_mut(),
                    &mut audio_tracks,
                )?;
            }
            _ => {
                if size.is_none() {
                    break;
                }
            }
        }
        if size.is_some() && reader.stream_position()? != elem_end {
            reader.seek(SeekFrom::Start(elem_end))?;
        }
    }

    let Some(mut video) = video_track else {
        return Err(MkvError::NoVideoTrack);
    };
    finalize_video_durations(
        &mut video.track,
        video.default_duration,
        info_duration_ticks,
        timestamp_scale_ns,
    );
    Ok(MkvIndex {
        video: video.track,
        audio: audio_tracks
            .into_iter()
            .map(|selected| selected.track)
            .collect(),
    })
}

fn finalize_video_durations(
    video: &mut MkvVideoTrack,
    default_duration: Duration,
    info_duration_ticks: Option<f64>,
    timestamp_scale_ns: u64,
) {
    let mut max_end = Duration::ZERO;
    for idx in 0..video.samples.len() {
        if video.samples[idx].duration.is_zero() {
            if let Some(next) = video.samples.get(idx + 1)
                && next.pts > video.samples[idx].pts
            {
                video.samples[idx].duration = next.pts.saturating_sub(video.samples[idx].pts);
            } else if !default_duration.is_zero() {
                video.samples[idx].duration = default_duration;
            }
        }
        let end = video.samples[idx]
            .pts
            .saturating_add(video.samples[idx].duration);
        if end > max_end {
            max_end = end;
        }
    }
    let info_dur = info_duration_ticks
        .filter(|d| d.is_finite() && *d > 0.0)
        .map_or(Duration::ZERO, |ticks| {
            let nanos = (ticks * timestamp_scale_ns as f64).clamp(0.0, u64::MAX as f64) as u64;
            Duration::from_nanos(nanos)
        });
    video.duration = max_end.max(info_dur);
}

fn select_tracks(
    tracks: Vec<RawTrack>,
    video_out: &mut Option<SelectedVideo>,
    audio_out: &mut Vec<SelectedAudio>,
) -> Result<(), MkvError> {
    for raw in tracks {
        if raw.number == 0 || raw.has_content_encodings {
            continue;
        }
        let default_duration = Duration::from_nanos(raw.default_duration_ns);
        if raw.track_type == 1 && video_out.is_none() {
            if let Some(track) = build_video_track(&raw)? {
                *video_out = Some(SelectedVideo {
                    number: raw.number,
                    default_duration,
                    track,
                });
            }
        } else if raw.track_type == 2
            && !audio_out
                .iter()
                .any(|selected| selected.number == raw.number)
            && let Some(track) = build_audio_track(&raw)?
        {
            audio_out.push(SelectedAudio {
                number: raw.number,
                default_duration,
                track,
            });
        }
    }
    // Blocks find their audio track by binary search on the track number.
    audio_out.sort_by_key(|selected| selected.number);
    Ok(())
}

fn build_video_track(raw: &RawTrack) -> Result<Option<MkvVideoTrack>, MkvError> {
    let codec = match raw.codec_id.as_str() {
        "V_MPEG4/ISO/AVC" => VideoCodec::H264,
        "V_MPEGH/ISO/HEVC" => VideoCodec::H265,
        "V_VP8" => VideoCodec::Vp8,
        "V_VP9" => VideoCodec::Vp9,
        "V_AV1" => VideoCodec::Av1,
        _ => return Ok(None),
    };
    let (nal_length_size, parameter_sets, parameter_sets_annex_b) = match codec {
        VideoCodec::H264 if !raw.codec_private.is_empty() => parse_avcc(&raw.codec_private)?,
        VideoCodec::H265 if !raw.codec_private.is_empty() => parse_hvcc(&raw.codec_private)?,
        _ => (0, ParameterSets::default(), Vec::new()),
    };
    let (width, height) = if raw.width == 0 || raw.height == 0 {
        codec
            .as_nal_codec()
            .and_then(|nal_codec| {
                parameter_sets
                    .sps
                    .as_deref()
                    .and_then(|sps| crate::nal::size(nal_codec, sps))
            })
            .unwrap_or((raw.width, raw.height))
    } else {
        (raw.width, raw.height)
    };
    Ok(Some(MkvVideoTrack {
        codec,
        width,
        height,
        orientation: raw.orientation,
        nal_length_size,
        parameter_sets,
        parameter_sets_annex_b,
        duration: Duration::ZERO,
        samples: Vec::new(),
    }))
}

fn build_audio_track(raw: &RawTrack) -> Result<Option<AudioTrack>, MkvError> {
    let Some(codec) = audio_codec(raw)? else {
        return Ok(None);
    };
    let pre_skip = if matches!(codec, AudioCodec::Opus) {
        u16::try_from((raw.codec_delay_ns.saturating_mul(48_000)) / 1_000_000_000).unwrap_or(0)
    } else {
        0
    };
    let rate = raw.sample_rate.clamp(8_000, 384_000);
    Ok(Some(AudioTrack {
        codec,
        sample_rate: rate,
        channels: raw.channels.clamp(1, 8),
        pre_skip,
        timescale: rate,
        samples: Vec::new(),
        language: label(&raw.language_bcp47).or_else(|| label(&raw.language)),
        title: label(&raw.name),
    }))
}

fn audio_codec(raw: &RawTrack) -> Result<Option<AudioCodec>, MkvError> {
    let pcm = |float, big_endian| {
        (raw.bit_depth > 0).then_some(AudioCodec::Pcm {
            bits: raw.bit_depth,
            float,
            big_endian,
        })
    };
    let codec = match raw.codec_id.as_str() {
        "A_OPUS" => AudioCodec::Opus,
        "A_VORBIS" => AudioCodec::Vorbis {
            headers: parse_vorbis_codec_private(&raw.codec_private)?,
        },
        id if id == "A_AAC" || id.starts_with("A_AAC/") => AudioCodec::Aac {
            config: raw.codec_private.clone(),
        },
        "A_MPEG/L3" => AudioCodec::Mp3,
        "A_FLAC" => AudioCodec::Flac {
            stream_info: flac_stream_info(&raw.codec_private)
                .ok_or(MkvError::Malformed("FLAC CodecPrivate without STREAMINFO"))?,
        },
        "A_ALAC" => AudioCodec::Alac {
            config: raw.codec_private.clone(),
        },
        "A_AC3" => AudioCodec::Ac3,
        "A_EAC3" => AudioCodec::Eac3,
        "A_PCM/INT/LIT" => return Ok(pcm(false, false)),
        "A_PCM/INT/BIG" => return Ok(pcm(false, true)),
        "A_PCM/FLOAT/IEEE" => return Ok(pcm(true, false)),
        _ => return Ok(None),
    };
    Ok(Some(codec))
}

fn parse_vorbis_codec_private(bytes: &[u8]) -> Result<[Vec<u8>; 3], MkvError> {
    if bytes.len() < 4 || bytes[0] != 2 {
        return Err(MkvError::Malformed(
            "invalid Vorbis CodecPrivate header count",
        ));
    }
    let mut pos = 1usize;
    let len0 = read_xiph_size(bytes, &mut pos)?;
    let len1 = read_xiph_size(bytes, &mut pos)?;
    let end0 = pos
        .checked_add(len0)
        .filter(|&e| e <= bytes.len())
        .ok_or(MkvError::Malformed("truncated Vorbis ident header"))?;
    let end1 = end0
        .checked_add(len1)
        .filter(|&e| e <= bytes.len())
        .ok_or(MkvError::Malformed("truncated Vorbis comment header"))?;
    Ok([
        bytes[pos..end0].to_vec(),
        bytes[end0..end1].to_vec(),
        bytes[end1..].to_vec(),
    ])
}

fn read_xiph_size(bytes: &[u8], pos: &mut usize) -> Result<usize, MkvError> {
    let mut total = 0usize;
    loop {
        let &byte = bytes
            .get(*pos)
            .ok_or(MkvError::Malformed("truncated Xiph lace length"))?;
        *pos += 1;
        total = total
            .checked_add(usize::from(byte))
            .ok_or(MkvError::Limit("Xiph lace length overflow"))?;
        if byte != 255 {
            return Ok(total);
        }
    }
}

fn parse_info(
    bytes: &[u8],
    timestamp_scale_ns: &mut u64,
    duration_ticks: &mut Option<f64>,
) -> Result<(), MkvError> {
    let mut cur = SliceCursor(bytes);
    while let Some((id, payload)) = cur.next_element()? {
        match id {
            ID_TIMESTAMP_SCALE => {
                let scale = read_uint_be(payload)?;
                if scale > 0 {
                    *timestamp_scale_ns = scale;
                }
            }
            ID_DURATION => {
                *duration_ticks = Some(read_float_be(payload)?);
            }
            _ => {}
        }
    }
    Ok(())
}

fn parse_tracks(bytes: &[u8]) -> Result<Vec<RawTrack>, MkvError> {
    let mut cur = SliceCursor(bytes);
    let mut tracks = Vec::new();
    while let Some((id, payload)) = cur.next_element()? {
        if id != ID_TRACK_ENTRY {
            continue;
        }
        if tracks.len() >= MAX_TRACKS {
            return Err(MkvError::Limit("track count exceeds 64"));
        }
        tracks.push(parse_track_entry(payload)?);
    }
    Ok(tracks)
}

fn parse_track_entry(bytes: &[u8]) -> Result<RawTrack, MkvError> {
    let mut cur = SliceCursor(bytes);
    let mut track = RawTrack::default();
    while let Some((id, payload)) = cur.next_element()? {
        match id {
            ID_TRACK_NUMBER => track.number = read_uint_be(payload)?,
            ID_TRACK_TYPE => track.track_type = read_uint_be(payload)?,
            ID_DEFAULT_DURATION => track.default_duration_ns = read_uint_be(payload)?,
            ID_CODEC_ID => {
                track.codec_id = String::from_utf8_lossy(payload).into_owned();
            }
            ID_CODEC_PRIVATE => {
                if payload.len() > MAX_CODEC_PRIVATE_BYTES {
                    return Err(MkvError::Limit("CodecPrivate exceeds 1 MiB"));
                }
                track.codec_private = payload.to_vec();
            }
            ID_CODEC_DELAY => track.codec_delay_ns = read_uint_be(payload)?,
            ID_LANGUAGE => track.language = payload.to_vec(),
            ID_LANGUAGE_BCP47 => track.language_bcp47 = payload.to_vec(),
            ID_NAME => track.name = payload.to_vec(),
            ID_CONTENT_ENCODINGS => track.has_content_encodings = true,
            ID_VIDEO => parse_video_settings(payload, &mut track)?,
            ID_AUDIO => parse_audio_settings(payload, &mut track)?,
            _ => {}
        }
    }
    Ok(track)
}

fn parse_video_settings(bytes: &[u8], track: &mut RawTrack) -> Result<(), MkvError> {
    let mut cur = SliceCursor(bytes);
    while let Some((id, payload)) = cur.next_element()? {
        match id {
            ID_PIXEL_WIDTH => {
                track.width = u32::try_from(read_uint_be(payload)?).unwrap_or(0);
            }
            ID_PIXEL_HEIGHT => {
                track.height = u32::try_from(read_uint_be(payload)?).unwrap_or(0);
            }
            ID_PROJECTION => {
                let mut proj = SliceCursor(payload);
                while let Some((pid, pdata)) = proj.next_element()? {
                    if pid == ID_PROJECTION_POSE_ROLL {
                        let deg = read_float_be(pdata)?;
                        track.orientation = orientation_from_roll(deg);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn orientation_from_roll(degrees: f64) -> Orientation {
    if !degrees.is_finite() {
        return Orientation::Normal;
    }
    let normalized = ((degrees.round() as i64).rem_euclid(360)) as u32;
    match normalized {
        45..=134 => Orientation::Rotate90,
        135..=224 => Orientation::Rotate180,
        225..=314 => Orientation::Rotate270,
        _ => Orientation::Normal,
    }
}

fn parse_audio_settings(bytes: &[u8], track: &mut RawTrack) -> Result<(), MkvError> {
    let mut cur = SliceCursor(bytes);
    while let Some((id, payload)) = cur.next_element()? {
        match id {
            ID_SAMPLING_FREQUENCY => {
                let hz = read_float_be(payload)?;
                if hz.is_finite() && hz > 0.0 {
                    track.sample_rate = hz.clamp(8_000.0, 384_000.0).round() as u32;
                }
            }
            ID_CHANNELS => {
                track.channels = u8::try_from(read_uint_be(payload)?).unwrap_or(2);
            }
            ID_BIT_DEPTH => {
                track.bit_depth = u8::try_from(read_uint_be(payload)?).unwrap_or(0);
            }
            _ => {}
        }
    }
    Ok(())
}

fn is_segment_child(id: u32) -> bool {
    matches!(
        id,
        ID_CLUSTER
            | ID_INFO
            | ID_TRACKS
            | ID_SEEK_HEAD
            | ID_CUES
            | ID_ATTACHMENTS
            | ID_CHAPTERS
            | ID_TAGS
    )
}

fn parse_cluster<R: Read + Seek>(
    reader: &mut R,
    cluster_end: u64,
    timestamp_scale_ns: u64,
    mut video: Option<&mut SelectedVideo>,
    audio: &mut [SelectedAudio],
) -> Result<(), MkvError> {
    let mut cluster_ts: u64 = 0;
    while reader.stream_position()? < cluster_end {
        let elem_start = reader.stream_position()?;
        let Some((id, size)) = read_element_header(reader, cluster_end)? else {
            break;
        };
        // Another Cluster or top-level Segment child terminates an unknown-size Cluster.
        if is_segment_child(id) {
            reader.seek(SeekFrom::Start(elem_start))?;
            break;
        }
        let payload_start = reader.stream_position()?;
        let Some(elem_size) = size else {
            break;
        };
        let elem_end = payload_start
            .checked_add(elem_size)
            .map_or(cluster_end, |end| end.min(cluster_end));

        match id {
            ID_TIMESTAMP => {
                let bytes = read_bounded_bytes(reader, elem_end - payload_start, 8)?;
                cluster_ts = read_uint_be(&bytes)?;
            }
            ID_SIMPLE_BLOCK => {
                let mut v_opt = video.as_deref_mut();
                index_block(
                    reader,
                    payload_start,
                    elem_end - payload_start,
                    cluster_ts,
                    timestamp_scale_ns,
                    None,
                    Duration::ZERO,
                    &mut v_opt,
                    audio,
                )?;
            }
            ID_BLOCK_GROUP => {
                parse_block_group(
                    reader,
                    elem_end,
                    cluster_ts,
                    timestamp_scale_ns,
                    video.as_deref_mut(),
                    audio,
                )?;
            }
            _ => {}
        }
        if size.is_some() && reader.stream_position()? != elem_end {
            reader.seek(SeekFrom::Start(elem_end))?;
        }
    }
    Ok(())
}

fn parse_block_group<R: Read + Seek>(
    reader: &mut R,
    group_end: u64,
    cluster_ts: u64,
    timestamp_scale_ns: u64,
    video: Option<&mut SelectedVideo>,
    audio: &mut [SelectedAudio],
) -> Result<(), MkvError> {
    let mut block_span: Option<(u64, u64)> = None;
    let mut has_reference = false;
    let mut duration_ticks: u64 = 0;

    while reader.stream_position()? < group_end {
        let Some((id, Some(elem_size))) = read_element_header(reader, group_end)? else {
            break;
        };
        let payload_start = reader.stream_position()?;
        let elem_end = payload_start
            .checked_add(elem_size)
            .map_or(group_end, |end| end.min(group_end));
        match id {
            ID_BLOCK => block_span = Some((payload_start, elem_end - payload_start)),
            ID_REFERENCE_BLOCK => has_reference = true,
            ID_BLOCK_DURATION => {
                let bytes = read_bounded_bytes(reader, elem_end - payload_start, 8)?;
                duration_ticks = read_uint_be(&bytes)?;
            }
            _ => {}
        }
        if reader.stream_position()? != elem_end {
            reader.seek(SeekFrom::Start(elem_end))?;
        }
    }

    if let Some((start, len)) = block_span {
        let block_duration = ticks_to_duration(duration_ticks, timestamp_scale_ns);
        let mut video = video;
        index_block(
            reader,
            start,
            len,
            cluster_ts,
            timestamp_scale_ns,
            Some(!has_reference),
            block_duration,
            &mut video,
            audio,
        )?;
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "block indexing state passed from Cluster/BlockGroup"
)]
fn index_block<R: Read + Seek>(
    reader: &mut R,
    payload_start: u64,
    payload_len: u64,
    cluster_ts: u64,
    timestamp_scale_ns: u64,
    explicit_keyframe: Option<bool>,
    duration: Duration,
    video: &mut Option<&mut SelectedVideo>,
    audio: &mut [SelectedAudio],
) -> Result<(), MkvError> {
    if !(4..=MAX_BLOCK_BYTES).contains(&payload_len) {
        return Ok(());
    }
    let payload_end = payload_start
        .checked_add(payload_len)
        .ok_or(MkvError::Limit("block offset overflow"))?;
    reader.seek(SeekFrom::Start(payload_start))?;

    let (track_num, track_len) = read_vint_reader(reader, payload_end)?;
    if payload_start + track_len as u64 + 3 > payload_end {
        return Err(MkvError::Malformed("truncated block header"));
    }
    let mut fixed = [0u8; 3];
    reader.read_exact(&mut fixed)?;
    let rel_ts = i16::from_be_bytes([fixed[0], fixed[1]]);
    let flags = fixed[2];
    let keyframe = explicit_keyframe.unwrap_or(flags & 0x80 != 0);
    let lacing = (flags >> 1) & 0x03;

    let want_video = video.as_ref().is_some_and(|v| v.number == track_num);
    let audio_slot = if want_video {
        None
    } else {
        audio
            .binary_search_by_key(&track_num, |selected| selected.number)
            .ok()
    };
    if !want_video && audio_slot.is_none() {
        return Ok(());
    }

    let abs_ticks_signed = (i128::from(cluster_ts) + i128::from(rel_ts)).max(0);
    let abs_ticks = u64::try_from(abs_ticks_signed).unwrap_or(u64::MAX);
    let base_pts = ticks_to_duration(abs_ticks, timestamp_scale_ns);

    let frames = parse_laced_frames_reader(reader, payload_end, lacing)?;
    let frame_count = u32::try_from(frames.len()).unwrap_or(1).max(1);

    if want_video && let Some(selected) = video {
        let per_frame_dur = if !duration.is_zero() {
            duration / frame_count
        } else if frames.len() > 1 {
            selected.default_duration
        } else {
            Duration::ZERO
        };
        for (i, (offset, size)) in frames.into_iter().enumerate() {
            if selected.track.samples.len() >= MAX_SAMPLES {
                return Err(MkvError::Limit("video sample count exceeds 2M"));
            }
            let pts = base_pts.saturating_add(per_frame_dur.saturating_mul(i as u32));
            selected.track.samples.push(VideoSample {
                offset,
                size,
                dts: pts,
                pts,
                duration: per_frame_dur,
                keyframe: keyframe && i == 0,
            });
        }
    } else if let Some(selected) = audio_slot.and_then(|slot| audio.get_mut(slot)) {
        let per_frame_dur = if duration.is_zero() {
            selected.default_duration
        } else {
            duration / frame_count
        };
        for (i, (offset, size)) in frames.into_iter().enumerate() {
            if selected.track.samples.len() >= MAX_SAMPLES {
                return Err(MkvError::Limit("audio sample count exceeds 2M"));
            }
            let pts = base_pts.saturating_add(per_frame_dur.saturating_mul(i as u32));
            selected.track.samples.push(AudioSample {
                offset,
                size,
                pts,
                duration: per_frame_dur,
            });
        }
    }
    Ok(())
}

fn parse_laced_frames_reader<R: Read + Seek>(
    reader: &mut R,
    payload_end: u64,
    lacing: u8,
) -> Result<Vec<(u64, u32)>, MkvError> {
    if lacing == 0 {
        let start = reader.stream_position()?;
        let size = u32::try_from(payload_end.saturating_sub(start))
            .map_err(|_| MkvError::Limit("block frame exceeds 4 GiB"))?;
        return Ok(vec![(start, size)]);
    }
    if reader.stream_position()? >= payload_end {
        return Err(MkvError::Malformed("missing lace frame count"));
    }
    let mut count_byte = [0u8; 1];
    reader.read_exact(&mut count_byte)?;
    let count = usize::from(count_byte[0]) + 1;
    if count > MAX_LACE_FRAMES {
        return Err(MkvError::Limit("laced frame count exceeds 256"));
    }
    let mut sizes = Vec::with_capacity(count);
    match lacing {
        1 => {
            for _ in 0..(count - 1) {
                sizes.push(read_xiph_size_reader(reader, payload_end)?);
            }
        }
        2 => {
            let start = reader.stream_position()?;
            let body_len = payload_end.saturating_sub(start);
            let count_u64 = count as u64;
            if !body_len.is_multiple_of(count_u64) {
                return Err(MkvError::Malformed(
                    "fixed-size lace payload not divisible by frame count",
                ));
            }
            let frame_len = body_len / count_u64;
            let size_u32 =
                u32::try_from(frame_len).map_err(|_| MkvError::Limit("frame too large"))?;
            let mut offset = start;
            let mut out = Vec::with_capacity(count);
            for _ in 0..count {
                out.push((offset, size_u32));
                offset += frame_len;
            }
            return Ok(out);
        }
        3 => {
            if count > 1 {
                let (first, _) = read_vint_reader(reader, payload_end)?;
                sizes.push(first);
                let mut prev = first.cast_signed();
                for _ in 1..(count - 1) {
                    let (delta, _) = read_signed_vint_reader(reader, payload_end)?;
                    prev = prev
                        .checked_add(delta)
                        .filter(|&v| v >= 0)
                        .ok_or(MkvError::Malformed("negative EBML lace frame size"))?;
                    sizes.push(prev.cast_unsigned());
                }
            }
        }
        _ => return Err(MkvError::Malformed("unknown lacing mode")),
    }
    let mut offset = reader.stream_position()?;
    let mut out = Vec::with_capacity(count);
    for sz in sizes {
        let size_u32 = u32::try_from(sz).map_err(|_| MkvError::Limit("frame too large"))?;
        if offset.saturating_add(sz) > payload_end {
            return Err(MkvError::Malformed("laced frame extends past block"));
        }
        out.push((offset, size_u32));
        offset += sz;
    }
    let last_size = u32::try_from(payload_end.saturating_sub(offset))
        .map_err(|_| MkvError::Limit("last laced frame too large"))?;
    out.push((offset, last_size));
    Ok(out)
}

fn read_xiph_size_reader<R: Read + Seek>(reader: &mut R, limit: u64) -> Result<u64, MkvError> {
    let mut total = 0u64;
    let mut byte = [0u8; 1];
    loop {
        if reader.stream_position()? >= limit {
            return Err(MkvError::Malformed("truncated Xiph lace length"));
        }
        reader.read_exact(&mut byte)?;
        total = total
            .checked_add(u64::from(byte[0]))
            .ok_or(MkvError::Limit("Xiph lace length overflow"))?;
        if byte[0] != 255 {
            return Ok(total);
        }
    }
}

fn read_vint_reader<R: Read + Seek>(reader: &mut R, limit: u64) -> Result<(u64, usize), MkvError> {
    let pos = reader.stream_position()?;
    if pos >= limit {
        return Err(MkvError::Malformed("unexpected EOF reading VINT"));
    }
    let mut buf = [0u8; 8];
    reader.read_exact(&mut buf[..1])?;
    let len = vint_len(buf[0], 8)?;
    if pos + len as u64 > limit {
        return Err(MkvError::Malformed("truncated VINT"));
    }
    if len > 1 {
        reader.read_exact(&mut buf[1..len])?;
    }
    let mask = if len == 8 { 0 } else { (1u8 << (8 - len)) - 1 };
    let mut val = u64::from(buf[0] & mask);
    for &b in &buf[1..len] {
        val = (val << 8) | u64::from(b);
    }
    Ok((val, len))
}

fn read_signed_vint_reader<R: Read + Seek>(
    reader: &mut R,
    limit: u64,
) -> Result<(i64, usize), MkvError> {
    let (unsigned, len) = read_vint_reader(reader, limit)?;
    let bias = (1i64 << (7 * len - 1)) - 1;
    Ok((unsigned.cast_signed() - bias, len))
}

fn ticks_to_duration(ticks: u64, scale_ns: u64) -> Duration {
    let nanos = u128::from(ticks).saturating_mul(u128::from(scale_ns));
    let secs = u64::try_from(nanos / 1_000_000_000).unwrap_or(u64::MAX);
    let subsec = (nanos % 1_000_000_000) as u32;
    Duration::new(secs, subsec)
}

fn read_element_header<R: Read + Seek>(
    reader: &mut R,
    limit: u64,
) -> Result<Option<(u32, Option<u64>)>, MkvError> {
    let pos = reader.stream_position()?;
    if pos >= limit {
        return Ok(None);
    }
    let mut first = [0u8; 1];
    reader.read_exact(&mut first)?;
    let id_len = vint_len(first[0], 4)?;
    if pos + id_len as u64 > limit {
        return Ok(None);
    }
    let mut id_bytes = [0u8; 4];
    id_bytes[0] = first[0];
    if id_len > 1 {
        reader.read_exact(&mut id_bytes[1..id_len])?;
    }
    let mut id = 0u32;
    for &b in &id_bytes[..id_len] {
        id = (id << 8) | u32::from(b);
    }

    let pos_after_id = reader.stream_position()?;
    if pos_after_id >= limit {
        return Ok(None);
    }
    reader.read_exact(&mut first)?;
    let size_len = vint_len(first[0], 8)?;
    if pos_after_id + size_len as u64 > limit {
        return Ok(None);
    }
    let mut size_bytes = [0u8; 8];
    size_bytes[0] = first[0];
    if size_len > 1 {
        reader.read_exact(&mut size_bytes[1..size_len])?;
    }
    let mask = (1u8 << (8 - size_len)) - 1;
    let mut value = u64::from(size_bytes[0] & mask);
    let mut all_ones = (size_bytes[0] & mask) == mask;
    for &b in &size_bytes[1..size_len] {
        value = (value << 8) | u64::from(b);
        all_ones &= b == 0xFF;
    }
    Ok(Some((id, (!all_ones).then_some(value))))
}

fn skip_element<R: Seek>(reader: &mut R, size: Option<u64>, limit: u64) -> Result<(), MkvError> {
    if let Some(len) = size {
        let next = reader.stream_position()?.saturating_add(len).min(limit);
        reader.seek(SeekFrom::Start(next))?;
    }
    Ok(())
}

fn read_bounded_bytes<R: Read>(reader: &mut R, len: u64, max: usize) -> Result<Vec<u8>, MkvError> {
    let len_usize = usize::try_from(len).map_err(|_| MkvError::Limit("element size overflow"))?;
    if len_usize > max {
        return Err(MkvError::Limit("header element exceeds parser limit"));
    }
    let mut buf = vec![0u8; len_usize];
    reader.read_exact(&mut buf)?;
    Ok(buf)
}

fn vint_len(first: u8, max_len: usize) -> Result<usize, MkvError> {
    if first == 0 {
        return Err(MkvError::Malformed("zero VINT marker byte"));
    }
    let len = first.leading_zeros() as usize + 1;
    if len > max_len {
        return Err(MkvError::Malformed("VINT length exceeds maximum"));
    }
    Ok(len)
}

fn read_vint_value_slice(bytes: &[u8]) -> Result<(u64, usize), MkvError> {
    let &first = bytes
        .first()
        .ok_or(MkvError::Malformed("unexpected EOF reading VINT"))?;
    let len = vint_len(first, 8)?;
    if bytes.len() < len {
        return Err(MkvError::Malformed("truncated VINT"));
    }
    let mask = if len == 8 { 0 } else { (1u8 << (8 - len)) - 1 };
    let mut val = u64::from(first & mask);
    for &b in &bytes[1..len] {
        val = (val << 8) | u64::from(b);
    }
    Ok((val, len))
}

fn read_uint_be(bytes: &[u8]) -> Result<u64, MkvError> {
    if bytes.len() > 8 {
        return Err(MkvError::Malformed("EBML integer wider than 8 bytes"));
    }
    let mut val = 0u64;
    for &b in bytes {
        val = (val << 8) | u64::from(b);
    }
    Ok(val)
}

fn read_float_be(bytes: &[u8]) -> Result<f64, MkvError> {
    match bytes.len() {
        4 => Ok(f64::from(f32::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3],
        ]))),
        8 => Ok(f64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ])),
        0 => Ok(0.0),
        _ => Err(MkvError::Malformed("EBML float not 4 or 8 bytes")),
    }
}

struct SliceCursor<'a>(&'a [u8]);

impl<'a> SliceCursor<'a> {
    fn next_element(&mut self) -> Result<Option<(u32, &'a [u8])>, MkvError> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let id_len = vint_len(self.0[0], 4)?;
        if self.0.len() < id_len {
            return Err(MkvError::Malformed("truncated element ID"));
        }
        let mut id = 0u32;
        for &b in &self.0[..id_len] {
            id = (id << 8) | u32::from(b);
        }
        self.0 = &self.0[id_len..];
        let (size, size_len) = read_vint_value_slice(self.0)?;
        self.0 = &self.0[size_len..];
        let len = usize::try_from(size)
            .ok()
            .filter(|&l| l <= self.0.len())
            .ok_or(MkvError::Malformed("element extends past parent"))?;
        let (payload, rest) = self.0.split_at(len);
        self.0 = rest;
        Ok(Some((id, payload)))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn push_id(out: &mut Vec<u8>, id: u32) {
        let bytes = id.to_be_bytes();
        let start = bytes.iter().position(|&b| b != 0).unwrap_or(3);
        out.extend_from_slice(&bytes[start..]);
    }

    fn push_vint_size(out: &mut Vec<u8>, size: usize) {
        if size < 0x7F {
            out.push((size as u8) | 0x80);
        } else if size < 0x3FFF {
            let val = (size as u16) | 0x4000;
            out.extend_from_slice(&val.to_be_bytes());
        } else {
            let val = (size as u32) | 0x1000_0000;
            out.extend_from_slice(&val.to_be_bytes());
        }
    }

    fn elem(id: u32, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        push_id(&mut out, id);
        push_vint_size(&mut out, payload.len());
        out.extend_from_slice(payload);
        out
    }

    fn uint_elem(id: u32, val: u64) -> Vec<u8> {
        let bytes = val.to_be_bytes();
        let start = bytes.iter().position(|&b| b != 0).unwrap_or(7);
        elem(id, &bytes[start..])
    }

    #[test]
    fn parses_webm_vp8_and_opus_with_lacing() {
        let ebml = elem(ID_EBML, &elem(0x4282, b"webm"));

        let mut info_body = Vec::new();
        info_body.extend_from_slice(&uint_elem(ID_TIMESTAMP_SCALE, 1_000_000));
        info_body.extend_from_slice(&elem(ID_DURATION, &1000.0f64.to_be_bytes()));
        let info = elem(ID_INFO, &info_body);

        let mut v_settings = Vec::new();
        v_settings.extend_from_slice(&uint_elem(ID_PIXEL_WIDTH, 640));
        v_settings.extend_from_slice(&uint_elem(ID_PIXEL_HEIGHT, 360));
        let mut v_entry = Vec::new();
        v_entry.extend_from_slice(&uint_elem(ID_TRACK_NUMBER, 1));
        v_entry.extend_from_slice(&uint_elem(ID_TRACK_TYPE, 1));
        v_entry.extend_from_slice(&elem(ID_CODEC_ID, b"V_VP8"));
        v_entry.extend_from_slice(&elem(ID_VIDEO, &v_settings));

        let mut a_settings = Vec::new();
        a_settings.extend_from_slice(&elem(ID_SAMPLING_FREQUENCY, &48_000.0f64.to_be_bytes()));
        a_settings.extend_from_slice(&uint_elem(ID_CHANNELS, 2));
        let mut a_entry = Vec::new();
        a_entry.extend_from_slice(&uint_elem(ID_TRACK_NUMBER, 2));
        a_entry.extend_from_slice(&uint_elem(ID_TRACK_TYPE, 2));
        a_entry.extend_from_slice(&elem(ID_CODEC_ID, b"A_OPUS"));
        a_entry.extend_from_slice(&uint_elem(ID_CODEC_DELAY, 6_500_000));
        a_entry.extend_from_slice(&elem(ID_AUDIO, &a_settings));

        let mut tracks_body = Vec::new();
        tracks_body.extend_from_slice(&elem(ID_TRACK_ENTRY, &v_entry));
        tracks_body.extend_from_slice(&elem(ID_TRACK_ENTRY, &a_entry));
        let tracks = elem(ID_TRACKS, &tracks_body);

        // SimpleBlock video keyframe at t=0ms
        let mut sb_video = vec![0x81, 0x00, 0x00, 0x80];
        sb_video.extend_from_slice(b"VP8_FRAME_0");
        // SimpleBlock video delta at t=33ms
        let mut sb_video2 = vec![0x81, 0x00, 33, 0x00];
        sb_video2.extend_from_slice(b"VP8_FRAME_1");
        // Xiph-laced audio block (2 frames: 3 bytes + 4 bytes) at t=0ms
        let mut sb_audio = vec![0x82, 0x00, 0x00, 0x02, 1, 3];
        sb_audio.extend_from_slice(b"AAA");
        sb_audio.extend_from_slice(b"BBBB");

        let mut cluster_body = Vec::new();
        cluster_body.extend_from_slice(&uint_elem(ID_TIMESTAMP, 0));
        cluster_body.extend_from_slice(&elem(ID_SIMPLE_BLOCK, &sb_video));
        cluster_body.extend_from_slice(&elem(ID_SIMPLE_BLOCK, &sb_video2));
        cluster_body.extend_from_slice(&elem(ID_SIMPLE_BLOCK, &sb_audio));
        let cluster = elem(ID_CLUSTER, &cluster_body);

        let mut seg_body = Vec::new();
        seg_body.extend_from_slice(&info);
        seg_body.extend_from_slice(&tracks);
        seg_body.extend_from_slice(&cluster);
        let mut file_bytes = ebml;
        file_bytes.extend_from_slice(&elem(ID_SEGMENT, &seg_body));

        let mut cursor = Cursor::new(&file_bytes);
        let index = MkvIndex::parse(&mut cursor).expect("valid WebM");
        assert_eq!(index.video.codec, VideoCodec::Vp8);
        assert_eq!((index.video.width, index.video.height), (640, 360));
        assert_eq!(index.video.duration, Duration::from_secs(1));
        assert_eq!(index.video.samples.len(), 2);
        assert!(index.video.samples[0].keyframe);
        assert!(!index.video.samples[1].keyframe);
        assert_eq!(index.video.samples[1].pts, Duration::from_millis(33));

        let audio = index.audio.into_iter().next().expect("opus track");
        assert_eq!(audio.codec, AudioCodec::Opus);
        assert_eq!(audio.pre_skip, 312);
        assert_eq!(audio.samples.len(), 2);
        assert_eq!(audio.samples[0].size, 3);
        assert_eq!(audio.samples[1].size, 4);
    }

    fn build_minimal_mkv(tracks_body: &[u8], clusters: &[u8]) -> Vec<u8> {
        let ebml = elem(ID_EBML, &elem(0x4282, b"matroska"));
        let info = elem(ID_INFO, &uint_elem(ID_TIMESTAMP_SCALE, 1_000_000));
        let tracks = elem(ID_TRACKS, tracks_body);
        let mut seg_body = Vec::new();
        seg_body.extend_from_slice(&info);
        seg_body.extend_from_slice(&tracks);
        seg_body.extend_from_slice(clusters);
        let mut file_bytes = ebml;
        file_bytes.extend_from_slice(&elem(ID_SEGMENT, &seg_body));
        file_bytes
    }

    fn vp8_track_entry(track_num: u64, default_dur_ns: Option<u64>) -> Vec<u8> {
        let mut v_settings = Vec::new();
        v_settings.extend_from_slice(&uint_elem(ID_PIXEL_WIDTH, 320));
        v_settings.extend_from_slice(&uint_elem(ID_PIXEL_HEIGHT, 240));
        let mut entry = Vec::new();
        entry.extend_from_slice(&uint_elem(ID_TRACK_NUMBER, track_num));
        entry.extend_from_slice(&uint_elem(ID_TRACK_TYPE, 1));
        entry.extend_from_slice(&elem(ID_CODEC_ID, b"V_VP8"));
        if let Some(dur) = default_dur_ns {
            entry.extend_from_slice(&uint_elem(ID_DEFAULT_DURATION, dur));
        }
        entry.extend_from_slice(&elem(ID_VIDEO, &v_settings));
        elem(ID_TRACK_ENTRY, &entry)
    }

    fn opus_track_entry(track_num: u64, default_dur_ns: u64) -> Vec<u8> {
        labeled_opus_track_entry(track_num, default_dur_ns, &[])
    }

    fn labeled_opus_track_entry(track_num: u64, default_dur_ns: u64, labels: &[u8]) -> Vec<u8> {
        let mut a_settings = Vec::new();
        a_settings.extend_from_slice(&elem(ID_SAMPLING_FREQUENCY, &48_000.0f64.to_be_bytes()));
        a_settings.extend_from_slice(&uint_elem(ID_CHANNELS, 2));
        let mut entry = Vec::new();
        entry.extend_from_slice(&uint_elem(ID_TRACK_NUMBER, track_num));
        entry.extend_from_slice(&uint_elem(ID_TRACK_TYPE, 2));
        entry.extend_from_slice(&elem(ID_CODEC_ID, b"A_OPUS"));
        entry.extend_from_slice(&uint_elem(ID_DEFAULT_DURATION, default_dur_ns));
        entry.extend_from_slice(&elem(ID_AUDIO, &a_settings));
        entry.extend_from_slice(labels);
        elem(ID_TRACK_ENTRY, &entry)
    }

    #[test]
    fn ebml_lacing_handles_single_frame_and_multi_frame_and_advances_audio_pts() {
        let mut tracks = vp8_track_entry(1, Some(33_000_000));
        tracks.extend_from_slice(&opus_track_entry(2, 20_000_000));

        // Video SimpleBlock with EBML lacing (flags 0x86 = keyframe + lacing 3) and count=1 (lace_minus_one=0).
        let mut sb_ebml_one = vec![0x81, 0x00, 0x00, 0x86, 0x00];
        sb_ebml_one.extend_from_slice(b"SINGLE_VP8");

        // Audio SimpleBlock with EBML lacing (flags 0x06) and 3 frames: sizes 4, 2, 5.
        // first = 4 -> 0x84; delta = -2 -> unsigned = -2 + 63 = 61 -> 0xBD; last = remainder (5).
        let mut sb_ebml_three = vec![0x82, 0x00, 0x00, 0x06, 2, 0x84, 0xBD];
        sb_ebml_three.extend_from_slice(b"AAAA");
        sb_ebml_three.extend_from_slice(b"BB");
        sb_ebml_three.extend_from_slice(b"CCCCC");

        let mut cluster_body = Vec::new();
        cluster_body.extend_from_slice(&uint_elem(ID_TIMESTAMP, 100));
        cluster_body.extend_from_slice(&elem(ID_SIMPLE_BLOCK, &sb_ebml_one));
        cluster_body.extend_from_slice(&elem(ID_SIMPLE_BLOCK, &sb_ebml_three));
        let file_bytes = build_minimal_mkv(&tracks, &elem(ID_CLUSTER, &cluster_body));

        let mut cursor = Cursor::new(&file_bytes);
        let index = MkvIndex::parse(&mut cursor).expect("valid EBML laced MKV");
        assert_eq!(index.video.samples.len(), 1);
        assert_eq!(index.video.samples[0].size, 10);
        assert!(index.video.samples[0].keyframe);
        assert_eq!(index.video.samples[0].duration, Duration::from_millis(33));

        let audio = index.audio.into_iter().next().expect("audio");
        assert_eq!(audio.samples.len(), 3);
        assert_eq!(audio.samples[0].size, 4);
        assert_eq!(audio.samples[1].size, 2);
        assert_eq!(audio.samples[2].size, 5);
        assert_eq!(audio.samples[0].pts, Duration::from_millis(100));
        assert_eq!(audio.samples[1].pts, Duration::from_millis(120));
        assert_eq!(audio.samples[2].pts, Duration::from_millis(140));
    }

    #[test]
    fn xiph_lace_header_over_512_bytes_parses_without_truncation() {
        let mut tracks = vp8_track_entry(1, None);
        tracks.extend_from_slice(&opus_track_entry(2, 20_000_000));

        let mut sb_video = vec![0x81, 0x00, 0x00, 0x80];
        sb_video.extend_from_slice(b"KEY");

        // 200 Xiph-laced frames each 765 bytes (3x 0xFF + 0x00 = 4 bytes/frame -> 796-byte lace header).
        let frame_count = 200usize;
        let frame_size = 765usize;
        let mut sb_audio = vec![0x82, 0x00, 0x00, 0x02, (frame_count - 1) as u8];
        for _ in 0..(frame_count - 1) {
            sb_audio.extend_from_slice(&[255, 255, 255, 0]);
        }
        sb_audio.resize(sb_audio.len() + frame_count * frame_size, 0x55);

        let mut cluster_body = Vec::new();
        cluster_body.extend_from_slice(&uint_elem(ID_TIMESTAMP, 0));
        cluster_body.extend_from_slice(&elem(ID_SIMPLE_BLOCK, &sb_video));
        cluster_body.extend_from_slice(&elem(ID_SIMPLE_BLOCK, &sb_audio));
        let file_bytes = build_minimal_mkv(&tracks, &elem(ID_CLUSTER, &cluster_body));

        let mut cursor = Cursor::new(&file_bytes);
        let index = MkvIndex::parse(&mut cursor).expect("parses >512B Xiph lace header");
        let audio = index.audio.into_iter().next().expect("audio");
        assert_eq!(audio.samples.len(), frame_count);
        assert!(audio.samples.iter().all(|s| s.size == frame_size as u32));
    }

    #[test]
    fn fixed_lacing_rejects_non_divisible_payload_and_skips_content_encoded_tracks() {
        // Track 1 has ContentEncodings -> skipped; Track 2 is plain VP8 -> selected.
        let mut encoded_track = Vec::new();
        encoded_track.extend_from_slice(&uint_elem(ID_TRACK_NUMBER, 1));
        encoded_track.extend_from_slice(&uint_elem(ID_TRACK_TYPE, 1));
        encoded_track.extend_from_slice(&elem(ID_CODEC_ID, b"V_VP8"));
        encoded_track.extend_from_slice(&elem(ID_CONTENT_ENCODINGS, &[0x62, 0x40, 0x80]));
        let mut tracks = elem(ID_TRACK_ENTRY, &encoded_track);
        tracks.extend_from_slice(&vp8_track_entry(2, None));

        // Fixed-size lacing (flags 0x84) with 2 frames and 5 bytes payload -> invalid!
        let mut bad_fixed = vec![0x82, 0x00, 0x00, 0x84, 1];
        bad_fixed.extend_from_slice(b"12345");
        let mut cluster_body = Vec::new();
        cluster_body.extend_from_slice(&uint_elem(ID_TIMESTAMP, 0));
        cluster_body.extend_from_slice(&elem(ID_SIMPLE_BLOCK, &bad_fixed));
        let bad_file = build_minimal_mkv(&tracks, &elem(ID_CLUSTER, &cluster_body));
        let mut cursor = Cursor::new(&bad_file);
        assert!(matches!(
            MkvIndex::parse(&mut cursor),
            Err(MkvError::Malformed(_))
        ));

        // Valid BlockGroup with ReferenceBlock (delta) + unknown-size Cluster ended by Cues.
        let mut bg_key = Vec::new();
        let mut blk0 = vec![0x82, 0x00, 0x00, 0x00];
        blk0.extend_from_slice(b"FRAME0");
        bg_key.extend_from_slice(&elem(ID_BLOCK, &blk0));
        bg_key.extend_from_slice(&uint_elem(ID_BLOCK_DURATION, 40));

        let mut bg_delta = Vec::new();
        let mut blk1 = vec![0x82, 0x00, 40, 0x00];
        blk1.extend_from_slice(b"FRAME1");
        bg_delta.extend_from_slice(&elem(ID_BLOCK, &blk1));
        bg_delta.extend_from_slice(&elem(ID_REFERENCE_BLOCK, &[0xD8]));

        let mut unknown_cluster = Vec::new();
        push_id(&mut unknown_cluster, ID_CLUSTER);
        unknown_cluster.push(0xFF); // unknown size
        unknown_cluster.extend_from_slice(&uint_elem(ID_TIMESTAMP, 0));
        unknown_cluster.extend_from_slice(&elem(ID_BLOCK_GROUP, &bg_key));
        unknown_cluster.extend_from_slice(&elem(ID_BLOCK_GROUP, &bg_delta));
        unknown_cluster.extend_from_slice(&elem(ID_CUES, &[]));

        let ok_file = build_minimal_mkv(&tracks, &unknown_cluster);
        let mut cursor = Cursor::new(&ok_file);
        let index = MkvIndex::parse(&mut cursor).expect("parses BlockGroup and unknown cluster");
        assert_eq!(index.video.samples.len(), 2);
        assert!(index.video.samples[0].keyframe);
        assert_eq!(index.video.samples[0].duration, Duration::from_millis(40));
        assert!(!index.video.samples[1].keyframe);
    }

    #[test]
    fn every_audio_track_is_indexed_with_its_language_and_name() {
        let labeled =
            |number: u64, labels: &[u8]| labeled_opus_track_entry(number, 20_000_000, labels);
        let mut tracks = vp8_track_entry(1, None);
        tracks.extend_from_slice(&labeled(3, &elem(ID_LANGUAGE, b"jpn")));
        tracks.extend_from_slice(&labeled(
            2,
            &[
                elem(ID_LANGUAGE, b"por"),
                elem(ID_LANGUAGE_BCP47, b"pt-BR"),
                elem(ID_NAME, b"Commentary"),
            ]
            .concat(),
        ));
        tracks.extend_from_slice(&labeled(4, &elem(ID_LANGUAGE, b"und")));

        let mut cluster_body = uint_elem(ID_TIMESTAMP, 0);
        let mut video = vec![0x81, 0x00, 0x00, 0x80];
        video.extend_from_slice(b"KEY");
        cluster_body.extend_from_slice(&elem(ID_SIMPLE_BLOCK, &video));
        for (track, payload) in [(0x83u8, &b"JPN"[..]), (0x82, b"PT"), (0x82, b"PT2")] {
            let mut block = vec![track, 0x00, 0x00, 0x80];
            block.extend_from_slice(payload);
            cluster_body.extend_from_slice(&elem(ID_SIMPLE_BLOCK, &block));
        }
        let file_bytes = build_minimal_mkv(&tracks, &elem(ID_CLUSTER, &cluster_body));
        let index = MkvIndex::parse(&mut Cursor::new(&file_bytes)).expect("three audio tracks");

        let labels: Vec<_> = index
            .audio
            .iter()
            .map(|track| (track.language.as_deref(), track.title.as_deref()))
            .collect();
        assert_eq!(
            labels,
            [
                (Some("pt-BR"), Some("Commentary")),
                (Some("jpn"), None),
                (None, None),
            ]
        );
        let sizes: Vec<Vec<u32>> = index
            .audio
            .iter()
            .map(|track| track.samples.iter().map(|sample| sample.size).collect())
            .collect();
        assert_eq!(sizes, [vec![2, 3], vec![3], vec![]]);
    }

    #[test]
    fn audio_codec_ids_map_to_codecs_and_reject_incomplete_setups() {
        let raw = |codec_id: &str, codec_private: &[u8], bit_depth: u8| RawTrack {
            codec_id: codec_id.to_owned(),
            codec_private: codec_private.to_vec(),
            bit_depth,
            ..RawTrack::default()
        };
        let codec = |track: RawTrack| audio_codec(&track).expect("parses");
        assert_eq!(codec(raw("A_MPEG/L3", &[], 0)), Some(AudioCodec::Mp3));
        assert_eq!(codec(raw("A_EAC3", &[], 0)), Some(AudioCodec::Eac3));
        assert_eq!(
            codec(raw("A_PCM/INT/BIG", &[], 24)),
            Some(AudioCodec::Pcm {
                bits: 24,
                float: false,
                big_endian: true,
            })
        );
        assert_eq!(codec(raw("A_PCM/INT/LIT", &[], 0)), None);
        assert_eq!(codec(raw("A_TRUEHD", &[], 0)), None);

        let mut flac_private = b"fLaC\x80\x00\x00\x22".to_vec();
        flac_private.extend_from_slice(&[7; 34]);
        assert_eq!(
            codec(raw("A_FLAC", &flac_private, 0)),
            Some(AudioCodec::Flac {
                stream_info: vec![7; 34],
            })
        );
        assert!(matches!(
            audio_codec(&raw("A_FLAC", b"fLaC", 0)),
            Err(MkvError::Malformed(_))
        ));
    }

    #[test]
    fn orientation_from_roll_handles_non_finite_and_quadrants() {
        assert_eq!(orientation_from_roll(f64::NAN), Orientation::Normal);
        assert_eq!(orientation_from_roll(f64::INFINITY), Orientation::Normal);
        assert_eq!(orientation_from_roll(90.0), Orientation::Rotate90);
        assert_eq!(orientation_from_roll(-90.0), Orientation::Rotate270);
        assert_eq!(orientation_from_roll(180.0), Orientation::Rotate180);
    }
}
