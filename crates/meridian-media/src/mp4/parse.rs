//! Parsing `moov` track tables, codec configuration records, and `moof`
//! fragments into flat sample indices.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use crate::nal::{Codec, ParameterSets};

use super::{
    AudioCodec, AudioSample, AudioTrack, Mp4Error, Orientation, VideoSample, VideoTrack,
    boxes::Cursor, flac_stream_info, label,
};

// Matches mkv::MAX_TRACKS; covers multi-angle, multi-audio, and subtitle tracks.
const MAX_TRACKS: usize = 64;
/// Maximum samples indexed per track (~9 hours at 60 fps).
const MAX_TRACK_SAMPLES: usize = 2_000_000;
// Caps aggregate indexed samples across video and audio tracks to bound memory.
const MAX_TOTAL_SAMPLES: usize = MAX_TRACK_SAMPLES * 2;
/// Maximum codec configuration payload (64 KiB).
const MAX_CONFIG_BYTES: usize = 64 << 10;
/// Maximum descriptor nesting depth in `esds` to prevent stack overflow.
const MAX_DESCRIPTOR_DEPTH: usize = 16;
const ANNEX_B_START_CODE: [u8; 4] = [0, 0, 0, 1];

#[derive(Default, Clone, Copy)]
pub(crate) struct TrexDefaults {
    pub sample_duration: u32,
    pub sample_size: u32,
    pub sample_flags: u32,
}

pub(crate) struct ParsedTrack {
    pub id: u32,
    pub timescale: u32,
    pub orientation: Orientation,
    pub kind: TrackKind,
    pub stbl_samples: Vec<RawSample>,
    pub next_decode_time: u64,
    pub language: Option<String>,
    pub title: Option<String>,
}

struct MediaInfo {
    timescale: u32,
    language: Option<String>,
    kind: TrackKind,
    samples: Vec<RawSample>,
}

pub(crate) enum TrackKind {
    Video(VideoDescriptor),
    Audio(AudioDescriptor),
    Other,
}

pub(crate) struct VideoDescriptor {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub nal_length_size: u8,
    pub parameter_sets: ParameterSets,
    pub parameter_sets_annex_b: Vec<u8>,
}

pub(crate) struct AudioDescriptor {
    pub codec: AudioCodec,
    pub sample_rate: u32,
    pub channels: u8,
    pub pre_skip: u16,
}

#[derive(Clone, Copy)]
pub(crate) struct RawSample {
    pub offset: u64,
    pub size: u32,
    pub dts: i64,
    pub pts: i64,
    pub duration: u32,
    pub keyframe: bool,
}

pub(crate) fn parse_moov(
    body: &[u8],
    file_len: u64,
) -> Result<(Vec<ParsedTrack>, HashMap<u32, TrexDefaults>), Mp4Error> {
    let mut cursor = Cursor::new(body);
    let mut tracks = Vec::new();
    let mut defaults = HashMap::new();
    let mut track_count = 0usize;
    let mut total_samples = 0usize;
    while let Some((kind, child)) = cursor.next_child()? {
        match &kind {
            b"trak" => {
                if track_count >= MAX_TRACKS {
                    return Err(Mp4Error::Limit("track count exceeds limit"));
                }
                track_count += 1;
                if let Some(track) = parse_trak(child, file_len, &mut total_samples)? {
                    tracks.push(track);
                }
            }
            b"mvex" => parse_mvex(child, &mut defaults)?,
            _ => {}
        }
    }
    Ok((tracks, defaults))
}

fn parse_mvex(body: &[u8], defaults: &mut HashMap<u32, TrexDefaults>) -> Result<(), Mp4Error> {
    let mut cursor = Cursor::new(body);
    while let Some((kind, child)) = cursor.next_child()? {
        if &kind == b"trex" {
            let mut trex = Cursor::new(child);
            let _ = trex.full_box()?;
            let track_id = trex.u32()?;
            let _desc = trex.u32()?;
            let sample_duration = trex.u32()?;
            let sample_size = trex.u32()?;
            let sample_flags = trex.u32()?;
            defaults.insert(
                track_id,
                TrexDefaults {
                    sample_duration,
                    sample_size,
                    sample_flags,
                },
            );
        }
    }
    Ok(())
}

fn parse_trak(
    body: &[u8],
    file_len: u64,
    total_samples: &mut usize,
) -> Result<Option<ParsedTrack>, Mp4Error> {
    let mut cursor = Cursor::new(body);
    let mut id = 0u32;
    let mut orientation = Orientation::Normal;
    let mut mdia = None;
    let mut title = None;
    while let Some((kind, child)) = cursor.next_child()? {
        match &kind {
            b"tkhd" => (id, orientation) = parse_tkhd(child)?,
            b"mdia" => mdia = Some(child),
            b"udta" => title = parse_udta_name(child)?,
            _ => {}
        }
    }
    let Some(mdia) = mdia else {
        return Ok(None);
    };
    let info = parse_mdia(mdia, file_len, total_samples)?;
    if matches!(info.kind, TrackKind::Other) {
        return Ok(None);
    }
    let next_decode_time = info.samples.last().map_or(0, |s| {
        (s.dts.max(0) as u64).saturating_add(u64::from(s.duration))
    });
    Ok(Some(ParsedTrack {
        id,
        timescale: info.timescale,
        orientation,
        kind: info.kind,
        stbl_samples: info.samples,
        next_decode_time,
        language: info.language,
        title,
    }))
}

fn parse_udta_name(body: &[u8]) -> Result<Option<String>, Mp4Error> {
    let mut cursor = Cursor::new(body);
    while let Some((kind, child)) = cursor.next_child()? {
        if &kind == b"name" {
            return Ok(label(child));
        }
    }
    Ok(None)
}

fn parse_tkhd(body: &[u8]) -> Result<(u32, Orientation), Mp4Error> {
    let mut cursor = Cursor::new(body);
    let (version, _) = cursor.full_box()?;
    let track_id = if version == 1 {
        cursor.skip(16)?;
        let id = cursor.u32()?;
        cursor.skip(12)?;
        id
    } else {
        cursor.skip(8)?;
        let id = cursor.u32()?;
        cursor.skip(8)?;
        id
    };
    cursor.skip(16)?;
    let mut matrix = [0i32; 9];
    for entry in &mut matrix {
        *entry = cursor.i32()?;
    }
    Ok((track_id, orientation_from_matrix(matrix)))
}

pub(crate) fn orientation_from_matrix(matrix: [i32; 9]) -> Orientation {
    let sign = |value: i32| -> i8 {
        if value > 0x4000 {
            1
        } else if value < -0x4000 {
            -1
        } else {
            0
        }
    };
    match (
        sign(matrix[0]),
        sign(matrix[1]),
        sign(matrix[3]),
        sign(matrix[4]),
    ) {
        (0, 1, -1, 0) => Orientation::Rotate90,
        (-1, 0, 0, -1) => Orientation::Rotate180,
        (0, -1, 1, 0) => Orientation::Rotate270,
        (-1, 0, 0, 1) => Orientation::Flipped,
        (0, 1, 1, 0) => Orientation::Flipped90,
        (1, 0, 0, -1) => Orientation::Flipped180,
        (0, -1, -1, 0) => Orientation::Flipped270,
        _ => Orientation::Normal,
    }
}

fn parse_mdia(
    body: &[u8],
    file_len: u64,
    total_samples: &mut usize,
) -> Result<MediaInfo, Mp4Error> {
    let mut cursor = Cursor::new(body);
    let mut timescale = 0u32;
    let mut language = None;
    let mut extended_language = None;
    let mut handler = [0u8; 4];
    let mut minf = None;
    while let Some((kind, child)) = cursor.next_child()? {
        match &kind {
            b"mdhd" => (timescale, language) = parse_mdhd(child)?,
            b"elng" => extended_language = parse_elng(child)?,
            b"hdlr" => handler = parse_hdlr(child)?,
            b"minf" => minf = Some(child),
            _ => {}
        }
    }
    let mut media = MediaInfo {
        timescale: timescale.max(1),
        language: extended_language.or(language),
        kind: TrackKind::Other,
        samples: Vec::new(),
    };
    let Some(minf) = minf else {
        return Ok(media);
    };
    let mut minf_cursor = Cursor::new(minf);
    let mut stbl = None;
    while let Some((kind, child)) = minf_cursor.next_child()? {
        if &kind == b"stbl" {
            stbl = Some(child);
        }
    }
    let Some(stbl) = stbl else {
        return Ok(media);
    };
    (media.kind, media.samples) = parse_stbl(stbl, handler, file_len, total_samples)?;
    Ok(media)
}

fn parse_mdhd(body: &[u8]) -> Result<(u32, Option<String>), Mp4Error> {
    let mut cursor = Cursor::new(body);
    let (version, _) = cursor.full_box()?;
    let timescale = if version == 1 {
        cursor.skip(16)?;
        let timescale = cursor.u32()?;
        cursor.skip(8)?;
        timescale
    } else {
        cursor.skip(8)?;
        let timescale = cursor.u32()?;
        cursor.skip(4)?;
        timescale
    };
    let language = if cursor.remaining() >= 2 {
        packed_language(cursor.u16()?)
    } else {
        None
    };
    Ok((timescale, language))
}

/// ISO 639-2/T code packed as three 5-bit letters offset from 0x60.
fn packed_language(packed: u16) -> Option<String> {
    let letters = [10u16, 5, 0].map(|shift| 0x60 + ((packed >> shift) & 0x1f) as u8);
    if !letters.iter().all(u8::is_ascii_lowercase) {
        return None;
    }
    label(&letters)
}

fn parse_elng(body: &[u8]) -> Result<Option<String>, Mp4Error> {
    let mut cursor = Cursor::new(body);
    let _ = cursor.full_box()?;
    Ok(label(cursor.take(cursor.remaining())?))
}

fn parse_hdlr(body: &[u8]) -> Result<[u8; 4], Mp4Error> {
    let mut cursor = Cursor::new(body);
    let _ = cursor.full_box()?;
    cursor.skip(4)?;
    let bytes = cursor.take(4)?;
    Ok([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[derive(Default)]
struct SampleTable {
    stts: Vec<(u32, u32)>,
    ctts: Vec<(u32, i64)>,
    stss: Option<HashSet<u32>>,
    stsc: Vec<(u32, u32)>,
    sizes: Vec<u32>,
    uniform_size: u32,
    sample_count: usize,
    chunks: Vec<u64>,
}

fn parse_stbl(
    body: &[u8],
    handler: [u8; 4],
    file_len: u64,
    total_samples: &mut usize,
) -> Result<(TrackKind, Vec<RawSample>), Mp4Error> {
    let mut cursor = Cursor::new(body);
    let mut track_kind = TrackKind::Other;
    let mut table = SampleTable::default();
    while let Some((kind, child)) = cursor.next_child()? {
        match &kind {
            b"stsd" => track_kind = parse_stsd(child, handler)?,
            b"stts" => parse_stts(child, &mut table.stts)?,
            b"ctts" => parse_ctts(child, &mut table.ctts)?,
            b"stss" => table.stss = Some(parse_stss(child)?),
            b"stsc" => parse_stsc(child, &mut table.stsc)?,
            b"stsz" => parse_stsz(child, &mut table)?,
            b"stco" => parse_stco(child, &mut table.chunks)?,
            b"co64" => parse_co64(child, &mut table.chunks)?,
            _ => {}
        }
    }
    if matches!(track_kind, TrackKind::Other) {
        return Ok((track_kind, Vec::new()));
    }
    let next_total = total_samples
        .checked_add(table.sample_count)
        .filter(|&count| count <= MAX_TOTAL_SAMPLES)
        .ok_or(Mp4Error::Limit("total track sample count exceeds limit"))?;
    let samples = build_stbl_samples(&table, matches!(track_kind, TrackKind::Audio(_)), file_len)?;
    *total_samples = next_total;
    Ok((track_kind, samples))
}

fn parse_stsd(body: &[u8], handler: [u8; 4]) -> Result<TrackKind, Mp4Error> {
    let mut cursor = Cursor::new(body);
    let _ = cursor.full_box()?;
    let count = cursor.u32()?;
    if count == 0 {
        return Ok(TrackKind::Other);
    }
    let Some((entry_kind, entry_body)) = cursor.next_child()? else {
        return Ok(TrackKind::Other);
    };
    match &handler {
        b"vide" => parse_video_entry(entry_kind, entry_body),
        b"soun" => parse_audio_entry(entry_kind, entry_body),
        _ => Ok(TrackKind::Other),
    }
}

fn parse_video_entry(kind: [u8; 4], body: &[u8]) -> Result<TrackKind, Mp4Error> {
    let codec = match &kind {
        b"avc1" | b"avc3" => Codec::H264,
        b"hvc1" | b"hev1" => Codec::H265,
        _ => return Ok(TrackKind::Other),
    };
    let mut cursor = Cursor::new(body);
    cursor.skip(24)?;
    let width = u32::from(cursor.u16()?);
    let height = u32::from(cursor.u16()?);
    cursor.skip(50)?;
    let mut nal_length_size = 4u8;
    let mut parameter_sets = ParameterSets::default();
    let mut parameter_sets_annex_b = Vec::new();
    while let Some((child_kind, child_body)) = cursor.next_child()? {
        match (codec, &child_kind) {
            (Codec::H264, b"avcC") => {
                (nal_length_size, parameter_sets, parameter_sets_annex_b) = parse_avcc(child_body)?;
            }
            (Codec::H265, b"hvcC") => {
                (nal_length_size, parameter_sets, parameter_sets_annex_b) = parse_hvcc(child_body)?;
            }
            _ => {}
        }
    }
    let (width, height) = if width == 0 || height == 0 {
        parameter_sets
            .sps
            .as_deref()
            .and_then(|sps| crate::nal::size(codec, sps))
            .unwrap_or((width, height))
    } else {
        (width, height)
    };
    Ok(TrackKind::Video(VideoDescriptor {
        codec,
        width,
        height,
        nal_length_size,
        parameter_sets,
        parameter_sets_annex_b,
    }))
}

pub(crate) fn parse_avcc(body: &[u8]) -> Result<(u8, ParameterSets, Vec<u8>), Mp4Error> {
    let mut cursor = Cursor::new(body);
    cursor.skip(4)?;
    let length_size = (cursor.u8()? & 0x03) + 1;
    let sps_count = cursor.u8()? & 0x1f;
    let mut sets = ParameterSets::default();
    let mut annex_b = Vec::new();
    for _ in 0..sps_count {
        let len = usize::from(cursor.u16()?);
        let sps = cursor.take(len)?;
        if sets.sps.is_none() {
            sets.sps = Some(sps.to_vec());
        }
        append_param_unit(&mut annex_b, sps)?;
    }
    if cursor.remaining() > 0 {
        let pps_count = cursor.u8()?;
        for _ in 0..pps_count {
            let len = usize::from(cursor.u16()?);
            let pps = cursor.take(len)?;
            if sets.pps.is_none() {
                sets.pps = Some(pps.to_vec());
            }
            append_param_unit(&mut annex_b, pps)?;
        }
    }
    Ok((length_size, sets, annex_b))
}

pub(crate) fn parse_hvcc(body: &[u8]) -> Result<(u8, ParameterSets, Vec<u8>), Mp4Error> {
    let mut cursor = Cursor::new(body);
    cursor.skip(21)?;
    let length_size = (cursor.u8()? & 0x03) + 1;
    let arrays = cursor.u8()?;
    let mut sets = ParameterSets::default();
    let mut annex_b = Vec::new();
    for _ in 0..arrays {
        let nal_type = cursor.u8()? & 0x3f;
        let count = cursor.u16()?;
        for _ in 0..count {
            let len = usize::from(cursor.u16()?);
            let unit = cursor.take(len)?;
            match nal_type {
                32 => {
                    if sets.vps.is_none() {
                        sets.vps = Some(unit.to_vec());
                    }
                    append_param_unit(&mut annex_b, unit)?;
                }
                33 => {
                    if sets.sps.is_none() {
                        sets.sps = Some(unit.to_vec());
                    }
                    append_param_unit(&mut annex_b, unit)?;
                }
                34 => {
                    if sets.pps.is_none() {
                        sets.pps = Some(unit.to_vec());
                    }
                    append_param_unit(&mut annex_b, unit)?;
                }
                _ => {}
            }
        }
    }
    Ok((length_size, sets, annex_b))
}

fn append_param_unit(out: &mut Vec<u8>, unit: &[u8]) -> Result<(), Mp4Error> {
    if out.len().saturating_add(4 + unit.len()) > MAX_CONFIG_BYTES {
        return Err(Mp4Error::Limit("video parameter sets exceed 64 KiB limit"));
    }
    out.extend_from_slice(&ANNEX_B_START_CODE);
    out.extend_from_slice(unit);
    Ok(())
}

fn parse_audio_entry(kind: [u8; 4], body: &[u8]) -> Result<TrackKind, Mp4Error> {
    let mut cursor = Cursor::new(body);
    cursor.skip(8)?;
    let version = cursor.u16()?;
    cursor.skip(6)?;
    let channels = u8::try_from(cursor.u16()?.clamp(1, 8)).unwrap_or(2);
    cursor.skip(6)?;
    let sample_rate = cursor.u32()? >> 16;
    match version {
        1 => cursor.skip(16)?,
        2 => cursor.skip(36)?,
        _ => {}
    }
    let codec = match &kind {
        b"mp4a" => return parse_mp4a_children(&mut cursor, sample_rate, channels),
        b"Opus" => return parse_opus_children(&mut cursor, sample_rate, channels),
        b".mp3" => AudioCodec::Mp3,
        b"ac-3" => AudioCodec::Ac3,
        b"ec-3" => AudioCodec::Eac3,
        b"fLaC" => AudioCodec::Flac {
            stream_info: child_full_box(&mut cursor, *b"dfLa")?
                .and_then(flac_stream_info)
                .ok_or(Mp4Error::Malformed("FLAC entry without STREAMINFO"))?,
        },
        b"alac" => AudioCodec::Alac {
            config: child_full_box(&mut cursor, *b"alac")?
                .ok_or(Mp4Error::Malformed("ALAC entry without configuration"))?
                .to_vec(),
        },
        b"sowt" | b"twos" => AudioCodec::Pcm {
            bits: 16,
            float: false,
            big_endian: &kind == b"twos",
        },
        _ => return Ok(TrackKind::Other),
    };
    Ok(TrackKind::Audio(AudioDescriptor {
        codec,
        sample_rate,
        channels,
        pre_skip: 0,
    }))
}

/// The body after the version and flags of the first child box `kind`.
fn child_full_box<'a>(
    cursor: &mut Cursor<'a>,
    kind: [u8; 4],
) -> Result<Option<&'a [u8]>, Mp4Error> {
    while let Some((child_kind, child_body)) = cursor.next_child()? {
        if child_kind == kind {
            return Ok(child_body.get(4..));
        }
    }
    Ok(None)
}

fn parse_mp4a_children(
    cursor: &mut Cursor<'_>,
    sample_rate: u32,
    channels: u8,
) -> Result<TrackKind, Mp4Error> {
    let mut esds = None;
    while let Some((child_kind, child_body)) = cursor.next_child()? {
        if &child_kind == b"esds" {
            esds = parse_esds(child_body)?;
        }
    }
    // ISO/IEC 14496-1 objectTypeIndication values.
    let codec = match esds {
        Some(Esds {
            object_type: 0x40 | 0x66..=0x68,
            specific: Some(config),
        }) => AudioCodec::Aac { config },
        Some(Esds {
            object_type: 0x69 | 0x6b,
            ..
        }) => AudioCodec::Mp3,
        Some(Esds {
            object_type: 0xa5, ..
        }) => AudioCodec::Ac3,
        Some(Esds {
            object_type: 0xa6, ..
        }) => AudioCodec::Eac3,
        _ => return Ok(TrackKind::Other),
    };
    Ok(TrackKind::Audio(AudioDescriptor {
        codec,
        sample_rate,
        channels,
        pre_skip: 0,
    }))
}

struct Esds {
    object_type: u8,
    specific: Option<Vec<u8>>,
}

fn parse_opus_children(
    cursor: &mut Cursor<'_>,
    sample_rate: u32,
    channels: u8,
) -> Result<TrackKind, Mp4Error> {
    let mut out_channels = channels;
    let mut pre_skip = 0u16;
    while let Some((child_kind, child_body)) = cursor.next_child()? {
        if &child_kind == b"dOps" && child_body.len() >= 11 {
            let mut dops = Cursor::new(child_body);
            let _version = dops.u8()?;
            out_channels = dops.u8()?.clamp(1, 8);
            pre_skip = dops.u16()?;
        }
    }
    Ok(TrackKind::Audio(AudioDescriptor {
        codec: AudioCodec::Opus,
        sample_rate: if sample_rate == 0 {
            48_000
        } else {
            sample_rate
        },
        channels: out_channels,
        pre_skip,
    }))
}

fn parse_esds(body: &[u8]) -> Result<Option<Esds>, Mp4Error> {
    let mut cursor = Cursor::new(body);
    let _ = cursor.full_box()?;
    extract_decoder_config(&mut cursor, 0, None)
}

fn read_descriptor_len(cursor: &mut Cursor<'_>) -> Result<usize, Mp4Error> {
    let mut len = 0usize;
    for _ in 0..4 {
        let byte = cursor.u8()?;
        len = (len << 7) | usize::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            break;
        }
    }
    Ok(len)
}

/// Walks the `ES_Descriptor` tree for the `DecoderConfigDescriptor` (tag 4)
/// and the `DecoderSpecificInfo` (tag 5) inside it; `object_type` is the
/// enclosing tag 4's `objectTypeIndication`.
fn extract_decoder_config(
    cursor: &mut Cursor<'_>,
    depth: usize,
    object_type: Option<u8>,
) -> Result<Option<Esds>, Mp4Error> {
    if depth >= MAX_DESCRIPTOR_DEPTH {
        return Err(Mp4Error::Limit("esds descriptor nesting exceeds limit"));
    }
    while cursor.remaining() >= 2 {
        let tag = cursor.u8()?;
        let len = read_descriptor_len(cursor)?;
        let payload = cursor.take(len.min(cursor.remaining()))?;
        let mut inner = Cursor::new(payload);
        match tag {
            0x03 => {
                skip_es_descriptor_header(&mut inner)?;
                if let Some(config) = extract_decoder_config(&mut inner, depth + 1, object_type)? {
                    return Ok(Some(config));
                }
            }
            0x04 => {
                let indication = inner.u8()?;
                inner.skip(12)?;
                let nested = extract_decoder_config(&mut inner, depth + 1, Some(indication))?;
                return Ok(Some(nested.unwrap_or(Esds {
                    object_type: indication,
                    specific: None,
                })));
            }
            0x05 => {
                let Some(object_type) = object_type else {
                    continue;
                };
                if payload.len() > MAX_CONFIG_BYTES {
                    return Err(Mp4Error::Limit("AAC AudioSpecificConfig too large"));
                }
                return Ok(Some(Esds {
                    object_type,
                    specific: Some(payload.to_vec()),
                }));
            }
            _ => {}
        }
    }
    Ok(None)
}

fn skip_es_descriptor_header(cursor: &mut Cursor<'_>) -> Result<(), Mp4Error> {
    cursor.skip(2)?;
    let flags = cursor.u8()?;
    if flags & 0x80 != 0 {
        cursor.skip(2)?;
    }
    if flags & 0x40 != 0 {
        let url_len = usize::from(cursor.u8()?);
        cursor.skip(url_len)?;
    }
    if flags & 0x20 != 0 {
        cursor.skip(2)?;
    }
    Ok(())
}

fn parse_stts(body: &[u8], out: &mut Vec<(u32, u32)>) -> Result<(), Mp4Error> {
    let mut cursor = Cursor::new(body);
    let _ = cursor.full_box()?;
    let count = read_table_count(&mut cursor, 8)?;
    out.clear();
    out.reserve(count);
    for _ in 0..count {
        out.push((cursor.u32()?, cursor.u32()?));
    }
    Ok(())
}

fn parse_ctts(body: &[u8], out: &mut Vec<(u32, i64)>) -> Result<(), Mp4Error> {
    let mut cursor = Cursor::new(body);
    let (version, _) = cursor.full_box()?;
    let count = read_table_count(&mut cursor, 8)?;
    out.clear();
    out.reserve(count);
    for _ in 0..count {
        let sample_count = cursor.u32()?;
        let offset = if version == 0 {
            i64::from(cursor.u32()?)
        } else {
            i64::from(cursor.i32()?)
        };
        out.push((sample_count, offset));
    }
    Ok(())
}

fn parse_stss(body: &[u8]) -> Result<HashSet<u32>, Mp4Error> {
    let mut cursor = Cursor::new(body);
    let _ = cursor.full_box()?;
    let count = read_table_count(&mut cursor, 4)?;
    let mut sync = HashSet::with_capacity(count);
    for _ in 0..count {
        sync.insert(cursor.u32()?);
    }
    Ok(sync)
}

fn parse_stsc(body: &[u8], out: &mut Vec<(u32, u32)>) -> Result<(), Mp4Error> {
    let mut cursor = Cursor::new(body);
    let _ = cursor.full_box()?;
    let count = read_table_count(&mut cursor, 12)?;
    out.clear();
    out.reserve(count);
    for _ in 0..count {
        let first_chunk = cursor.u32()?;
        let samples_per_chunk = cursor.u32()?;
        let _desc = cursor.u32()?;
        out.push((first_chunk, samples_per_chunk));
    }
    Ok(())
}

fn parse_stsz(body: &[u8], table: &mut SampleTable) -> Result<(), Mp4Error> {
    let mut cursor = Cursor::new(body);
    let _ = cursor.full_box()?;
    table.uniform_size = cursor.u32()?;
    table.sizes.clear();
    table.sample_count = if table.uniform_size == 0 {
        let count = read_table_count(&mut cursor, 4)?;
        table.sizes.reserve(count);
        for _ in 0..count {
            table.sizes.push(cursor.u32()?);
        }
        count
    } else {
        checked_count(cursor.u32()?)?
    };
    Ok(())
}

fn parse_stco(body: &[u8], out: &mut Vec<u64>) -> Result<(), Mp4Error> {
    let mut cursor = Cursor::new(body);
    let _ = cursor.full_box()?;
    let count = read_table_count(&mut cursor, 4)?;
    out.clear();
    out.reserve(count);
    for _ in 0..count {
        out.push(u64::from(cursor.u32()?));
    }
    Ok(())
}

fn parse_co64(body: &[u8], out: &mut Vec<u64>) -> Result<(), Mp4Error> {
    let mut cursor = Cursor::new(body);
    let _ = cursor.full_box()?;
    let count = read_table_count(&mut cursor, 8)?;
    out.clear();
    out.reserve(count);
    for _ in 0..count {
        out.push(cursor.u64()?);
    }
    Ok(())
}

fn checked_count(count: u32) -> Result<usize, Mp4Error> {
    let count =
        usize::try_from(count).map_err(|_| Mp4Error::Limit("table entry count overflow"))?;
    if count > MAX_TRACK_SAMPLES {
        return Err(Mp4Error::Limit("track sample table exceeds limit"));
    }
    Ok(count)
}

fn read_table_count(cursor: &mut Cursor<'_>, entry_bytes: usize) -> Result<usize, Mp4Error> {
    let raw = cursor.u32()?;
    let count = checked_count(raw)?;
    let needed = count
        .checked_mul(entry_bytes)
        .ok_or(Mp4Error::Malformed("sample table size overflow"))?;
    if needed > cursor.remaining() {
        return Err(Mp4Error::Malformed("truncated sample table"));
    }
    Ok(count)
}

fn sample_byte_total(table: &SampleTable) -> Result<u64, Mp4Error> {
    if table.uniform_size != 0 {
        u64::try_from(table.sample_count)
            .ok()
            .and_then(|count| count.checked_mul(u64::from(table.uniform_size)))
            .ok_or(Mp4Error::Malformed("sample byte total overflow"))
    } else {
        table
            .sizes
            .iter()
            .try_fold(0u64, |acc, &size| acc.checked_add(u64::from(size)))
            .ok_or(Mp4Error::Malformed("sample byte total overflow"))
    }
}

fn build_stbl_samples(
    table: &SampleTable,
    all_sync: bool,
    file_len: u64,
) -> Result<Vec<RawSample>, Mp4Error> {
    if table.sample_count == 0 {
        return Ok(Vec::new());
    }
    if sample_byte_total(table)? > file_len {
        return Err(Mp4Error::Malformed("sample sizes exceed file length"));
    }
    let durations = expand_runs(&table.stts, table.sample_count, 0);
    let cts_offsets = expand_runs(&table.ctts, table.sample_count, 0);
    let offsets = compute_sample_offsets(table)?;
    let mut samples = Vec::with_capacity(table.sample_count);
    let mut dts = 0i64;
    for index in 0..table.sample_count {
        let size = if table.uniform_size != 0 {
            table.uniform_size
        } else {
            table.sizes[index]
        };
        let duration = durations[index];
        let pts = dts.saturating_add(cts_offsets[index]);
        let sample_number = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let keyframe = all_sync
            || table
                .stss
                .as_ref()
                .is_none_or(|sync| sync.contains(&sample_number));
        samples.push(RawSample {
            offset: offsets[index],
            size,
            dts,
            pts,
            duration,
            keyframe,
        });
        dts = dts.saturating_add(i64::from(duration));
    }
    Ok(samples)
}

fn expand_runs<T: Copy>(runs: &[(u32, T)], total: usize, default: T) -> Vec<T> {
    let mut out = Vec::with_capacity(total);
    for &(count, value) in runs {
        let take = (count as usize).min(total.saturating_sub(out.len()));
        out.resize(out.len() + take, value);
        if out.len() == total {
            break;
        }
    }
    if out.len() < total {
        out.resize(total, default);
    }
    out
}

fn compute_sample_offsets(table: &SampleTable) -> Result<Vec<u64>, Mp4Error> {
    let mut offsets = Vec::with_capacity(table.sample_count);
    let mut stsc_index = 0usize;
    for (chunk_idx, &chunk_offset) in table.chunks.iter().enumerate() {
        let chunk_number = u32::try_from(chunk_idx + 1).unwrap_or(u32::MAX);
        while stsc_index + 1 < table.stsc.len() && table.stsc[stsc_index + 1].0 <= chunk_number {
            stsc_index += 1;
        }
        let per_chunk = table.stsc.get(stsc_index).map_or(0, |entry| entry.1);
        let mut cursor = chunk_offset;
        for _ in 0..per_chunk {
            if offsets.len() == table.sample_count {
                return Ok(offsets);
            }
            let size = if table.uniform_size != 0 {
                table.uniform_size
            } else {
                *table
                    .sizes
                    .get(offsets.len())
                    .ok_or(Mp4Error::Malformed("stsz shorter than stsc"))?
            };
            offsets.push(cursor);
            cursor = cursor
                .checked_add(u64::from(size))
                .ok_or(Mp4Error::Malformed("sample file offset overflow"))?;
        }
    }
    if offsets.len() < table.sample_count {
        return Err(Mp4Error::Malformed("chunk table shorter than sample count"));
    }
    Ok(offsets)
}

pub(crate) fn parse_moof(
    body: &[u8],
    moof_offset: u64,
    file_len: u64,
    tracks: &mut [ParsedTrack],
    defaults: &HashMap<u32, TrexDefaults>,
) -> Result<(), Mp4Error> {
    let mut cursor = Cursor::new(body);
    while let Some((kind, child)) = cursor.next_child()? {
        if &kind == b"traf" {
            parse_traf(child, moof_offset, file_len, tracks, defaults)?;
        }
    }
    Ok(())
}

struct Tfhd {
    track_id: u32,
    base_data_offset: Option<u64>,
    default_duration: Option<u32>,
    default_size: Option<u32>,
    default_flags: Option<u32>,
}

#[derive(Clone, Copy)]
struct FragOffsets {
    base: u64,
    running: u64,
    file_len: u64,
}

struct TrunBounds {
    count: usize,
    flags: u32,
    remaining: usize,
    default_size: u32,
    offset: u64,
    file_len: u64,
}

fn parse_traf(
    body: &[u8],
    moof_offset: u64,
    file_len: u64,
    tracks: &mut [ParsedTrack],
    defaults: &HashMap<u32, TrexDefaults>,
) -> Result<(), Mp4Error> {
    let mut cursor = Cursor::new(body);
    let mut tfhd = None;
    let mut tfdt = None;
    let mut truns = Vec::new();
    while let Some((kind, child)) = cursor.next_child()? {
        match &kind {
            b"tfhd" => tfhd = Some(parse_tfhd(child)?),
            b"tfdt" => tfdt = Some(parse_tfdt(child)?),
            b"trun" => truns.push(child),
            _ => {}
        }
    }
    let Some(tfhd) = tfhd else {
        return Ok(());
    };
    let mut total_samples: usize = tracks.iter().map(|t| t.stbl_samples.len()).sum();
    let Some(track) = tracks.iter_mut().find(|t| t.id == tfhd.track_id) else {
        return Ok(());
    };
    if matches!(track.kind, TrackKind::Other) {
        return Ok(());
    }
    let trex = defaults.get(&tfhd.track_id).copied().unwrap_or_default();
    let base_offset = tfhd.base_data_offset.unwrap_or(moof_offset);
    if let Some(decode_time) = tfdt {
        track.next_decode_time = decode_time;
    }
    let mut running_offset = base_offset;
    for trun in truns {
        let offsets = FragOffsets {
            base: base_offset,
            running: running_offset,
            file_len,
        };
        running_offset = parse_trun(trun, &tfhd, trex, offsets, track, &mut total_samples)?;
    }
    Ok(())
}

fn parse_tfhd(body: &[u8]) -> Result<Tfhd, Mp4Error> {
    let mut cursor = Cursor::new(body);
    let (_, flags) = cursor.full_box()?;
    let track_id = cursor.u32()?;
    let base_data_offset = if flags & 0x0001 != 0 {
        Some(cursor.u64()?)
    } else {
        None
    };
    if flags & 0x0002 != 0 {
        let _ = cursor.u32()?;
    }
    let default_duration = if flags & 0x0008 != 0 {
        Some(cursor.u32()?)
    } else {
        None
    };
    let default_size = if flags & 0x0010 != 0 {
        Some(cursor.u32()?)
    } else {
        None
    };
    let default_flags = if flags & 0x0020 != 0 {
        Some(cursor.u32()?)
    } else {
        None
    };
    Ok(Tfhd {
        track_id,
        base_data_offset,
        default_duration,
        default_size,
        default_flags,
    })
}

fn parse_tfdt(body: &[u8]) -> Result<u64, Mp4Error> {
    let mut cursor = Cursor::new(body);
    let (version, _) = cursor.full_box()?;
    if version == 1 {
        cursor.u64()
    } else {
        Ok(u64::from(cursor.u32()?))
    }
}

fn check_trun_bounds(
    bounds: &TrunBounds,
    track_samples: usize,
    total_samples: usize,
) -> Result<usize, Mp4Error> {
    if track_samples
        .checked_add(bounds.count)
        .is_none_or(|n| n > MAX_TRACK_SAMPLES)
    {
        return Err(Mp4Error::Limit(
            "fragmented track sample count exceeds limit",
        ));
    }
    let next_total = total_samples
        .checked_add(bounds.count)
        .filter(|&n| n <= MAX_TOTAL_SAMPLES)
        .ok_or(Mp4Error::Limit("total track sample count exceeds limit"))?;
    let entry_fields = usize::from(bounds.flags & 0x0100 != 0)
        + usize::from(bounds.flags & 0x0200 != 0)
        + usize::from(bounds.flags & 0x0400 != 0)
        + usize::from(bounds.flags & 0x0800 != 0);
    let needed = bounds
        .count
        .checked_mul(entry_fields * 4)
        .ok_or(Mp4Error::Malformed("fragment run size overflow"))?;
    if needed > bounds.remaining {
        return Err(Mp4Error::Malformed("truncated fragment run"));
    }
    if bounds.count > 0 && (bounds.flags & 0x0200) == 0 {
        if bounds.default_size == 0 {
            return Err(Mp4Error::Malformed("fragment run has zero sample size"));
        }
        let total_bytes = u64::try_from(bounds.count)
            .ok()
            .and_then(|n| n.checked_mul(u64::from(bounds.default_size)))
            .ok_or(Mp4Error::Malformed("fragment sample byte total overflow"))?;
        if total_bytes > bounds.file_len
            || bounds
                .offset
                .checked_add(total_bytes)
                .is_none_or(|end| end > bounds.file_len)
        {
            return Err(Mp4Error::Malformed("fragment samples exceed file length"));
        }
    }
    Ok(next_total)
}

struct TrunEntry {
    duration: u32,
    size: u32,
    flags: u32,
    cts: i64,
}

fn read_trun_entry(
    cursor: &mut Cursor<'_>,
    version: u8,
    flags: u32,
    defaults: (u32, u32, u32),
) -> Result<TrunEntry, Mp4Error> {
    let duration = if flags & 0x0100 != 0 {
        cursor.u32()?
    } else {
        defaults.0
    };
    let size = if flags & 0x0200 != 0 {
        cursor.u32()?
    } else {
        defaults.1
    };
    let sample_flags = if flags & 0x0400 != 0 {
        cursor.u32()?
    } else {
        defaults.2
    };
    let cts = if flags & 0x0800 != 0 {
        if version == 0 {
            i64::from(cursor.u32()?)
        } else {
            i64::from(cursor.i32()?)
        }
    } else {
        0
    };
    Ok(TrunEntry {
        duration,
        size,
        flags: sample_flags,
        cts,
    })
}

fn parse_trun(
    body: &[u8],
    tfhd: &Tfhd,
    trex: TrexDefaults,
    offsets: FragOffsets,
    track: &mut ParsedTrack,
    total_samples: &mut usize,
) -> Result<u64, Mp4Error> {
    let mut cursor = Cursor::new(body);
    let (version, flags) = cursor.full_box()?;
    let count = checked_count(cursor.u32()?)?;
    let mut offset = if flags & 0x0001 != 0 {
        let rel = cursor.i32()?;
        offsets
            .base
            .checked_add_signed(i64::from(rel))
            .ok_or(Mp4Error::Malformed("negative fragment sample offset"))?
    } else {
        offsets.running
    };
    let first_flags = if flags & 0x0004 != 0 {
        Some(cursor.u32()?)
    } else {
        None
    };
    let default_duration = tfhd.default_duration.unwrap_or(trex.sample_duration);
    let default_size = tfhd.default_size.unwrap_or(trex.sample_size);
    let default_flags = tfhd.default_flags.unwrap_or(trex.sample_flags);
    let next_total = check_trun_bounds(
        &TrunBounds {
            count,
            flags,
            remaining: cursor.remaining(),
            default_size,
            offset,
            file_len: offsets.file_len,
        },
        track.stbl_samples.len(),
        *total_samples,
    )?;
    track.stbl_samples.reserve(count);
    let is_audio = matches!(track.kind, TrackKind::Audio(_));
    for index in 0..count {
        let fallback_flags = if index == 0 {
            first_flags.unwrap_or(default_flags)
        } else {
            default_flags
        };
        let entry = read_trun_entry(
            &mut cursor,
            version,
            flags,
            (default_duration, default_size, fallback_flags),
        )?;
        let end = offset
            .checked_add(u64::from(entry.size))
            .ok_or(Mp4Error::Malformed("fragment sample offset overflow"))?;
        if entry.size > 0 && end > offsets.file_len {
            return Err(Mp4Error::Malformed("fragment samples exceed file length"));
        }
        let dts = i64::try_from(track.next_decode_time).unwrap_or(i64::MAX);
        let pts = dts.saturating_add(entry.cts);
        let has_flags = (flags & 0x0400) != 0
            || (index == 0 && first_flags.is_some())
            || tfhd.default_flags.is_some()
            || trex.sample_flags != 0;
        let non_sync = (entry.flags & 0x0001_0000) != 0;
        let depends_on_others = (entry.flags & 0x0300_0000) == 0x0100_0000;
        let keyframe = is_audio
            || (has_flags && !non_sync && !depends_on_others)
            || (!has_flags && index == 0);
        track.stbl_samples.push(RawSample {
            offset,
            size: entry.size,
            dts,
            pts,
            duration: entry.duration,
            keyframe,
        });
        track.next_decode_time = track
            .next_decode_time
            .saturating_add(u64::from(entry.duration));
        offset = end;
    }
    *total_samples = next_total;
    Ok(offset)
}

pub(crate) fn finalize_tracks(
    tracks: Vec<ParsedTrack>,
) -> Result<(VideoTrack, Vec<AudioTrack>), Mp4Error> {
    let (video, audio) = split_tracks(tracks);
    let video = video.ok_or(Mp4Error::NoVideoTrack)?;
    // Use a single shared presentation origin across video and audio so any
    // start-time offset between the tracks is preserved for A/V sync.
    let origin_nanos = std::iter::once(min_pts_nanos(&video.samples, video.timescale))
        .chain(
            audio
                .iter()
                .map(|raw| min_pts_nanos(&raw.samples, raw.timescale)),
        )
        .flatten()
        .min()
        .unwrap_or(0);
    Ok((
        build_video_track(video, origin_nanos),
        audio
            .into_iter()
            .map(|raw| build_audio_track(raw, origin_nanos))
            .collect(),
    ))
}

/// Tracks with the times their samples state, for media segments placed
/// on a timeline by their container.
pub(crate) fn fragment_tracks(tracks: Vec<ParsedTrack>) -> (Option<VideoTrack>, Vec<AudioTrack>) {
    let (video, audio) = split_tracks(tracks);
    (
        video.map(|raw| build_video_track(raw, 0)),
        audio
            .into_iter()
            .map(|raw| build_audio_track(raw, 0))
            .collect(),
    )
}

/// The first video track and every audio track.
fn split_tracks(tracks: Vec<ParsedTrack>) -> (Option<RawVideo>, Vec<RawAudio>) {
    let mut video = None;
    let mut audio = Vec::new();
    for track in tracks {
        match track.kind {
            TrackKind::Video(desc) if video.is_none() => {
                video = Some(RawVideo {
                    desc,
                    timescale: track.timescale,
                    orientation: track.orientation,
                    samples: track.stbl_samples,
                });
            }
            TrackKind::Audio(desc) => audio.push(RawAudio {
                desc,
                timescale: track.timescale,
                samples: track.stbl_samples,
                language: track.language,
                title: track.title,
            }),
            _ => {}
        }
    }
    (video, audio)
}

struct RawVideo {
    desc: VideoDescriptor,
    timescale: u32,
    orientation: Orientation,
    samples: Vec<RawSample>,
}

struct RawAudio {
    desc: AudioDescriptor,
    timescale: u32,
    samples: Vec<RawSample>,
    language: Option<String>,
    title: Option<String>,
}

fn min_pts_nanos(raw: &[RawSample], timescale: u32) -> Option<i128> {
    raw.iter()
        .map(|s| signed_ticks_to_nanos(s.pts, timescale))
        .min()
}

fn build_video_track(raw: RawVideo, origin_nanos: i128) -> VideoTrack {
    let timescale = raw.timescale;
    let samples: Vec<VideoSample> = raw
        .samples
        .iter()
        .map(|s| VideoSample {
            offset: s.offset,
            size: s.size,
            dts: shifted_duration(s.dts, timescale, origin_nanos),
            pts: shifted_duration(s.pts, timescale, origin_nanos),
            duration: ticks_to_duration(u64::from(s.duration), timescale),
            keyframe: s.keyframe,
        })
        .collect();
    let duration = samples
        .iter()
        .map(|s| s.pts.saturating_add(s.duration))
        .max()
        .unwrap_or(Duration::ZERO);
    let desc = raw.desc;
    VideoTrack {
        codec: desc.codec,
        width: desc.width,
        height: desc.height,
        orientation: raw.orientation,
        nal_length_size: desc.nal_length_size,
        parameter_sets: desc.parameter_sets,
        parameter_sets_annex_b: desc.parameter_sets_annex_b,
        timescale,
        duration,
        samples,
    }
}

fn build_audio_track(raw: RawAudio, origin_nanos: i128) -> AudioTrack {
    let samples: Vec<AudioSample> = raw
        .samples
        .iter()
        .map(|s| AudioSample {
            offset: s.offset,
            size: s.size,
            pts: shifted_duration(s.pts, raw.timescale, origin_nanos),
            duration: ticks_to_duration(u64::from(s.duration), raw.timescale),
        })
        .collect();
    AudioTrack {
        codec: raw.desc.codec,
        sample_rate: raw.desc.sample_rate,
        channels: raw.desc.channels,
        pre_skip: raw.desc.pre_skip,
        timescale: raw.timescale,
        samples,
        language: raw.language,
        title: raw.title,
    }
}

fn signed_ticks_to_nanos(ticks: i64, timescale: u32) -> i128 {
    let scale = i128::from(timescale.max(1));
    (i128::from(ticks) * 1_000_000_000) / scale
}

fn shifted_duration(ticks: i64, timescale: u32, origin_nanos: i128) -> Duration {
    let nanos = signed_ticks_to_nanos(ticks, timescale)
        .saturating_sub(origin_nanos)
        .max(0);
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

fn ticks_to_duration(ticks: u64, timescale: u32) -> Duration {
    let scale = u128::from(timescale.max(1));
    let nanos = (u128::from(ticks) * 1_000_000_000) / scale;
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
        [
            &u32::try_from(body.len() + 8).unwrap().to_be_bytes()[..],
            &kind,
            body,
        ]
        .concat()
    }

    fn entry_codec(kind: [u8; 4], children: &[u8]) -> Result<Option<AudioCodec>, Mp4Error> {
        let mut body = vec![0u8; 16];
        body.extend_from_slice(&1u16.to_be_bytes());
        body.extend_from_slice(&16u16.to_be_bytes());
        body.extend_from_slice(&[0; 4]);
        body.extend_from_slice(&(44_100u32 << 16).to_be_bytes());
        body.extend_from_slice(children);
        Ok(match parse_audio_entry(kind, &body)? {
            TrackKind::Audio(descriptor) => Some(descriptor.codec),
            _ => None,
        })
    }

    fn esds(object_type: u8, specific: &[u8]) -> Vec<u8> {
        let mut config = vec![
            0x04,
            u8::try_from(13 + 2 + specific.len()).unwrap(),
            object_type,
        ];
        config.extend_from_slice(&[0; 12]);
        config.extend_from_slice(&[0x05, u8::try_from(specific.len()).unwrap()]);
        config.extend_from_slice(specific);
        let mut descriptor = vec![0x03, u8::try_from(3 + config.len()).unwrap(), 0, 1, 0];
        descriptor.extend_from_slice(&config);
        boxed(*b"esds", &[&[0u8; 4][..], &descriptor].concat())
    }

    #[test]
    fn sample_entries_and_object_types_name_their_codecs() {
        assert_eq!(entry_codec(*b".mp3", &[]).unwrap(), Some(AudioCodec::Mp3));
        assert_eq!(entry_codec(*b"ac-3", &[]).unwrap(), Some(AudioCodec::Ac3));
        assert_eq!(
            entry_codec(*b"mp4a", &esds(0x6b, &[])).unwrap(),
            Some(AudioCodec::Mp3)
        );
        assert_eq!(
            entry_codec(*b"mp4a", &esds(0x40, &[0x12, 0x08])).unwrap(),
            Some(AudioCodec::Aac {
                config: vec![0x12, 0x08],
            })
        );
        assert_eq!(entry_codec(*b"mp4a", &esds(0x20, &[])).unwrap(), None);
        let dfla = boxed(
            *b"dfLa",
            &[&[0u8; 4][..], &[0x80, 0, 0, 34], &[5; 34]].concat(),
        );
        assert_eq!(
            entry_codec(*b"fLaC", &dfla).unwrap(),
            Some(AudioCodec::Flac {
                stream_info: vec![5; 34],
            })
        );
        assert!(matches!(
            entry_codec(*b"fLaC", &[]),
            Err(Mp4Error::Malformed(_))
        ));
        assert!(matches!(
            entry_codec(*b"alac", &[]),
            Err(Mp4Error::Malformed(_))
        ));
    }
}
