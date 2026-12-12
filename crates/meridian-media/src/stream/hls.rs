//! Unencrypted HLS: master and media playlists, and a VOD stream that
//! fetches, seeks and switches variants across MPEG-TS and fragmented MP4
//! segments, demuxing them into timed packets.

use std::{sync::Arc, time::Duration};

use ureq::Agent;
use url::Url;

use super::{
    http::{HttpError, StreamSource},
    ts::{self, PTS_HZ, StreamKind, TsError},
};
use crate::{
    container::VideoCodec,
    mp4::{AudioTrack, Fragment, Mp4Error},
    nal::Codec,
};

/// Largest playlist fetched: a long VOD's media playlist with margin.
const MAX_PLAYLIST_BYTES: u64 = 4 << 20;
/// Largest media segment fetched: several seconds of high-bitrate 4K.
const MAX_SEGMENT_BYTES: u64 = 64 << 20;
/// Largest initialization segment fetched.
const MAX_INIT_BYTES: u64 = 4 << 20;
/// Most segments one media playlist lists: a day of two-second segments.
const MAX_SEGMENTS: usize = 43_200;
/// Most variants or renditions one master playlist lists.
const MAX_ENTRIES: usize = 256;
/// Longest segment accepted, so durations stay in range when summed.
const MAX_SEGMENT_DURATION: Duration = Duration::from_hours(1);

#[derive(Debug, thiserror::Error)]
pub enum HlsError {
    #[error("not an HLS playlist: it does not start with #EXTM3U")]
    NotPlaylist,
    #[error("encrypted HLS ({method}) is not supported")]
    Encrypted { method: String },
    #[error("live HLS playlists without #EXT-X-ENDLIST are not supported")]
    Live,
    #[error("playlist line {line}: {reason}")]
    Malformed { line: usize, reason: &'static str },
    #[error("playlist exceeds parser bound: {0}")]
    Limit(&'static str),
    #[error("the playlist lists no segments or variants")]
    Empty,
    #[error("the stream has no variant {0}")]
    NoVariant(usize),
    #[error("cannot resolve {uri:?} against {base}")]
    Url { uri: String, base: String },
    #[error("segment holds neither MPEG-TS nor fragmented MP4")]
    UnknownSegment,
    #[error(transparent)]
    Http(#[from] HttpError),
    #[error(transparent)]
    Ts(#[from] TsError),
    #[error(transparent)]
    Mp4(#[from] Mp4Error),
}

/// A playlist of either kind.
#[derive(Debug, Clone, PartialEq)]
pub enum Playlist {
    Master(MasterPlaylist),
    Media(MediaPlaylist),
}

/// The variants of a stream and the renditions they refer to.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MasterPlaylist {
    /// In the playlist's order; the first is the one to start with.
    pub variants: Vec<Variant>,
    pub renditions: Vec<Rendition>,
}

/// One `#EXT-X-STREAM-INF` entry.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Variant {
    /// The media playlist's absolute address.
    pub uri: String,
    pub bandwidth: u64,
    pub average_bandwidth: Option<u64>,
    pub resolution: Option<(u32, u32)>,
    pub codecs: Option<String>,
    pub frame_rate: Option<f64>,
    pub name: Option<String>,
    /// Group ids of the renditions the variant plays with.
    pub audio: Option<String>,
    pub subtitles: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenditionKind {
    Audio,
    Video,
    Subtitles,
    ClosedCaptions,
}

/// One `#EXT-X-MEDIA` entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Rendition {
    pub kind: RenditionKind,
    pub group: String,
    pub name: String,
    pub language: Option<String>,
    /// The rendition's media playlist; `None` when the variant carries it.
    pub uri: Option<String>,
    pub default: bool,
    pub autoselect: bool,
}

/// Bytes `offset..offset + length` of a resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub offset: u64,
    pub length: u64,
}

/// An `#EXT-X-MAP` initialization segment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitSection {
    pub uri: String,
    pub range: Option<ByteRange>,
}

/// One media segment.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub uri: String,
    pub range: Option<ByteRange>,
    pub sequence: u64,
    /// Where on the stream's timeline the segment starts.
    pub start: Duration,
    pub duration: Duration,
    pub discontinuity: bool,
    pub init: Option<InitSection>,
}

/// The segments of one variant or rendition.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MediaPlaylist {
    pub target_duration: Duration,
    pub media_sequence: u64,
    pub segments: Vec<Segment>,
    /// Whether `#EXT-X-ENDLIST` closes the playlist, as a VOD's does.
    pub ended: bool,
}

impl MediaPlaylist {
    pub fn duration(&self) -> Duration {
        self.segments
            .last()
            .map_or(Duration::ZERO, |last| last.start + last.duration)
    }

    /// The segment holding `position`, or the last one past the end.
    pub fn segment_at(&self, position: Duration) -> Option<usize> {
        let after = self
            .segments
            .partition_point(|segment| segment.start <= position);
        after.checked_sub(1)
    }
}

/// Parses `text`, resolving its addresses against `base`, the address it
/// was fetched from.
///
/// # Errors
/// When the text is no playlist, is malformed or encrypted, or exceeds a bound.
pub fn parse_playlist(text: &str, base: &str) -> Result<Playlist, HlsError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text
        .lines()
        .enumerate()
        .map(|(index, line)| (index + 1, line.trim()));
    if lines
        .find(|(_, line)| !line.is_empty())
        .map(|(_, line)| line)
        != Some("#EXTM3U")
    {
        return Err(HlsError::NotPlaylist);
    }
    let base = Url::parse(base).map_err(|_| HlsError::Url {
        uri: String::new(),
        base: base.to_owned(),
    })?;
    let lines: Vec<(usize, &str)> = lines.filter(|(_, line)| !line.is_empty()).collect();
    if lines
        .iter()
        .any(|(_, line)| line.starts_with("#EXT-X-STREAM-INF"))
    {
        parse_master(&lines, &base).map(Playlist::Master)
    } else {
        parse_media(&lines, &base).map(Playlist::Media)
    }
}

fn resolve(base: &Url, uri: &str) -> Result<String, HlsError> {
    base.join(uri).map(String::from).map_err(|_| HlsError::Url {
        uri: uri.to_owned(),
        base: base.to_string(),
    })
}

/// `KEY=value` pairs of an attribute list, quoted values unquoted.
fn attributes(list: &str, line: usize) -> Result<Vec<(&str, &str)>, HlsError> {
    let malformed = |reason| HlsError::Malformed { line, reason };
    let mut pairs = Vec::new();
    let mut rest = list.trim();
    while !rest.is_empty() {
        let (key, after) = rest
            .split_once('=')
            .ok_or_else(|| malformed("attribute without a value"))?;
        let (value, after) = if let Some(quoted) = after.strip_prefix('"') {
            let end = quoted
                .find('"')
                .ok_or_else(|| malformed("unterminated quote"))?;
            (&quoted[..end], &quoted[end + 1..])
        } else {
            after.split_at(after.find(',').unwrap_or(after.len()))
        };
        pairs.push((key.trim(), value));
        rest = after.trim_start_matches(',').trim_start();
    }
    Ok(pairs)
}

fn attribute<'a>(pairs: &[(&str, &'a str)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, value)| *value)
}

fn reject_encryption(pairs: &[(&str, &str)]) -> Result<(), HlsError> {
    match attribute(pairs, "METHOD") {
        Some("NONE") => Ok(()),
        method => Err(HlsError::Encrypted {
            method: method.unwrap_or("unknown").to_owned(),
        }),
    }
}

fn parse_master(lines: &[(usize, &str)], base: &Url) -> Result<MasterPlaylist, HlsError> {
    let mut master = MasterPlaylist::default();
    let mut lines = lines.iter();
    while let Some(&(number, line)) = lines.next() {
        if master.variants.len() + master.renditions.len() >= MAX_ENTRIES {
            return Err(HlsError::Limit("variant and rendition count"));
        }
        if let Some(list) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let pairs = attributes(list, number)?;
            let &(_, uri) = lines
                .by_ref()
                .find(|(_, line)| !line.starts_with('#'))
                .ok_or(HlsError::Malformed {
                    line: number,
                    reason: "variant without a URI",
                })?;
            master
                .variants
                .push(variant(&pairs, resolve(base, uri)?, number)?);
        } else if let Some(list) = line.strip_prefix("#EXT-X-MEDIA:") {
            master
                .renditions
                .push(rendition(&attributes(list, number)?, base, number)?);
        } else if let Some(list) = line.strip_prefix("#EXT-X-SESSION-KEY:") {
            reject_encryption(&attributes(list, number)?)?;
        }
    }
    if master.variants.is_empty() {
        return Err(HlsError::Empty);
    }
    Ok(master)
}

fn variant(pairs: &[(&str, &str)], uri: String, line: usize) -> Result<Variant, HlsError> {
    let number = |key| attribute(pairs, key).and_then(|value: &str| value.parse::<u64>().ok());
    let bandwidth = number("BANDWIDTH").ok_or(HlsError::Malformed {
        line,
        reason: "variant without BANDWIDTH",
    })?;
    let resolution = attribute(pairs, "RESOLUTION").and_then(|value| {
        let (width, height) = value.split_once('x')?;
        Some((width.parse().ok()?, height.parse().ok()?))
    });
    let text = |key| attribute(pairs, key).map(str::to_owned);
    Ok(Variant {
        uri,
        bandwidth,
        average_bandwidth: number("AVERAGE-BANDWIDTH"),
        resolution,
        codecs: text("CODECS"),
        frame_rate: attribute(pairs, "FRAME-RATE").and_then(|value| value.parse().ok()),
        name: text("NAME"),
        audio: text("AUDIO"),
        subtitles: text("SUBTITLES"),
    })
}

fn rendition(pairs: &[(&str, &str)], base: &Url, line: usize) -> Result<Rendition, HlsError> {
    let malformed = |reason| HlsError::Malformed { line, reason };
    let kind = match attribute(pairs, "TYPE") {
        Some("AUDIO") => RenditionKind::Audio,
        Some("VIDEO") => RenditionKind::Video,
        Some("SUBTITLES") => RenditionKind::Subtitles,
        Some("CLOSED-CAPTIONS") => RenditionKind::ClosedCaptions,
        _ => return Err(malformed("rendition without a known TYPE")),
    };
    let group =
        attribute(pairs, "GROUP-ID").ok_or_else(|| malformed("rendition without GROUP-ID"))?;
    let name = attribute(pairs, "NAME").ok_or_else(|| malformed("rendition without NAME"))?;
    let flag = |key| attribute(pairs, key) == Some("YES");
    Ok(Rendition {
        kind,
        group: group.to_owned(),
        name: name.to_owned(),
        language: attribute(pairs, "LANGUAGE").map(str::to_owned),
        uri: attribute(pairs, "URI")
            .map(|uri| resolve(base, uri))
            .transpose()?,
        default: flag("DEFAULT"),
        autoselect: flag("AUTOSELECT"),
    })
}

/// What the tags since the last segment URI said about the next one.
#[derive(Default)]
struct NextSegment {
    duration: Option<Duration>,
    range: Option<(u64, Option<u64>)>,
    discontinuity: bool,
}

struct MediaBuilder<'a> {
    base: &'a Url,
    playlist: MediaPlaylist,
    next: NextSegment,
    init: Option<InitSection>,
    start: Duration,
    /// Where the previous byte range of each address ended, for ranges
    /// that leave their offset out.
    range_end: Option<(String, u64)>,
}

fn parse_media(lines: &[(usize, &str)], base: &Url) -> Result<MediaPlaylist, HlsError> {
    let mut builder = MediaBuilder {
        base,
        playlist: MediaPlaylist::default(),
        next: NextSegment::default(),
        init: None,
        start: Duration::ZERO,
        range_end: None,
    };
    for &(number, line) in lines {
        builder.line(number, line)?;
    }
    Ok(builder.playlist)
}

impl MediaBuilder<'_> {
    fn line(&mut self, number: usize, line: &str) -> Result<(), HlsError> {
        let malformed = |reason| HlsError::Malformed {
            line: number,
            reason,
        };
        if !line.starts_with('#') {
            return self.segment(number, line);
        }
        let (tag, value) = line.split_once(':').unwrap_or((line, ""));
        match tag {
            "#EXTINF" => {
                let seconds = value.split(',').next().unwrap_or_default().trim();
                self.next.duration = Some(
                    seconds_to_duration(seconds)
                        .ok_or_else(|| malformed("bad #EXTINF duration"))?,
                );
            }
            "#EXT-X-TARGETDURATION" => {
                self.playlist.target_duration =
                    seconds_to_duration(value).ok_or_else(|| malformed("bad target duration"))?;
            }
            "#EXT-X-MEDIA-SEQUENCE" => {
                self.playlist.media_sequence = value
                    .trim()
                    .parse()
                    .map_err(|_| malformed("bad media sequence"))?;
            }
            "#EXT-X-BYTERANGE" => {
                self.next.range =
                    Some(parse_range(value).ok_or_else(|| malformed("bad byte range"))?);
            }
            "#EXT-X-DISCONTINUITY" => self.next.discontinuity = true,
            "#EXT-X-ENDLIST" => self.playlist.ended = true,
            "#EXT-X-KEY" => reject_encryption(&attributes(value, number)?)?,
            "#EXT-X-MAP" => {
                let pairs = attributes(value, number)?;
                let uri = attribute(&pairs, "URI").ok_or_else(|| malformed("map without URI"))?;
                let range = attribute(&pairs, "BYTERANGE")
                    .map(|range| match parse_range(range) {
                        Some((length, Some(offset))) => Ok(ByteRange { offset, length }),
                        _ => Err(malformed("map byte range without an offset")),
                    })
                    .transpose()?;
                self.init = Some(InitSection {
                    uri: resolve(self.base, uri)?,
                    range,
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn segment(&mut self, number: usize, uri: &str) -> Result<(), HlsError> {
        let malformed = |reason| HlsError::Malformed {
            line: number,
            reason,
        };
        if self.playlist.segments.len() >= MAX_SEGMENTS {
            return Err(HlsError::Limit("segment count"));
        }
        let next = std::mem::take(&mut self.next);
        let duration = next
            .duration
            .ok_or_else(|| malformed("segment without #EXTINF"))?;
        let uri = resolve(self.base, uri)?;
        let range = match next.range {
            None => None,
            Some((length, offset)) => {
                let offset = match (offset, &self.range_end) {
                    (Some(offset), _) => offset,
                    (None, Some((previous, end))) if *previous == uri => *end,
                    (None, _) => return Err(malformed("byte range without an offset to follow")),
                };
                self.range_end = Some((uri.clone(), offset + length));
                Some(ByteRange { offset, length })
            }
        };
        let sequence = self.playlist.media_sequence + self.playlist.segments.len() as u64;
        self.playlist.segments.push(Segment {
            uri,
            range,
            sequence,
            start: self.start,
            duration,
            discontinuity: next.discontinuity,
            init: self.init.clone(),
        });
        self.start += duration;
        Ok(())
    }
}

fn seconds_to_duration(seconds: &str) -> Option<Duration> {
    let seconds: f64 = seconds.trim().parse().ok()?;
    Duration::try_from_secs_f64(seconds)
        .ok()
        .filter(|duration| *duration <= MAX_SEGMENT_DURATION)
}

/// `length[@offset]`.
fn parse_range(value: &str) -> Option<(u64, Option<u64>)> {
    let (length, offset) = match value.trim().split_once('@') {
        Some((length, offset)) => (length, Some(offset.parse().ok()?)),
        None => (value.trim(), None),
    };
    Some((length.parse().ok()?, offset))
}

/// A demuxed access unit on the stream's timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPacket {
    pub pts: Duration,
    pub dts: Duration,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

/// A segment's pictures, Annex B with their parameter sets in band.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoPackets {
    pub codec: VideoCodec,
    pub packets: Vec<MediaPacket>,
}

/// A segment's audio frames and how to decode them.
#[derive(Debug, Clone)]
pub struct AudioPackets {
    pub track: AudioTrack,
    pub packets: Vec<MediaPacket>,
}

/// What a segment held.
#[derive(Debug, Clone, Default)]
pub struct Demuxed {
    pub video: Option<VideoPackets>,
    pub audio: Option<AudioPackets>,
}

/// One fetched media segment.
#[derive(Debug, Clone)]
pub struct HlsSegment {
    pub sequence: u64,
    pub start: Duration,
    pub duration: Duration,
    /// Whether timestamps restart here, as after an `#EXT-X-DISCONTINUITY`.
    pub discontinuity: bool,
    pub bytes: Vec<u8>,
    init: Option<Arc<[u8]>>,
}

impl HlsSegment {
    /// Demuxes the segment, placing its packets on the stream's timeline:
    /// its earliest timestamp lands on [`Self::start`].
    ///
    /// # Errors
    /// When the segment is neither MPEG-TS nor fragmented MP4, or malformed.
    pub fn demux(&self) -> Result<Demuxed, HlsError> {
        let mp4 = matches!(
            self.bytes.get(4..8),
            Some(b"ftyp" | b"styp" | b"moof" | b"moov" | b"sidx")
        );
        match (mp4, &self.init) {
            (true, init) => {
                let fragment = Fragment::parse(init.as_deref().unwrap_or_default(), &self.bytes)?;
                Ok(self.demux_fragment(&fragment)?)
            }
            (false, None) => Ok(self.demux_ts()?),
            (false, Some(_)) => Err(HlsError::UnknownSegment),
        }
    }

    fn demux_ts(&self) -> Result<Demuxed, TsError> {
        let streams = ts::demux(&self.bytes)?;
        let earliest = streams
            .iter()
            .filter_map(|stream| stream.units.iter().map(|unit| unit.pts.min(unit.dts)).min())
            .min()
            .unwrap_or(0);
        let place = |ticks: u64| self.start + ticks_to_duration(ticks.saturating_sub(earliest));
        let packets = |units: &[ts::AccessUnit]| {
            units
                .iter()
                .map(|unit| MediaPacket {
                    pts: place(unit.pts),
                    dts: place(unit.dts),
                    keyframe: unit.keyframe,
                    data: unit.data.clone(),
                })
                .collect()
        };
        let mut demuxed = Demuxed::default();
        for stream in &streams {
            match (stream.kind, &stream.audio) {
                (StreamKind::H264 | StreamKind::H265, _) if demuxed.video.is_none() => {
                    let codec = if stream.kind == StreamKind::H264 {
                        VideoCodec::H264
                    } else {
                        VideoCodec::H265
                    };
                    demuxed.video = Some(VideoPackets {
                        codec,
                        packets: packets(&stream.units),
                    });
                }
                (_, Some(track)) if demuxed.audio.is_none() => {
                    demuxed.audio = Some(AudioPackets {
                        track: track.clone(),
                        packets: packets(&stream.units),
                    });
                }
                _ => {}
            }
        }
        Ok(demuxed)
    }

    fn demux_fragment(&self, fragment: &Fragment) -> Result<Demuxed, Mp4Error> {
        let video_start = fragment.video.as_ref().and_then(|video| {
            video
                .samples
                .iter()
                .map(|sample| sample.pts.min(sample.dts))
                .min()
        });
        let audio_start = fragment
            .audio
            .first()
            .and_then(|audio| audio.samples.first().map(|sample| sample.pts));
        let earliest = video_start
            .into_iter()
            .chain(audio_start)
            .min()
            .unwrap_or_default();
        let place = |time: Duration| self.start + time.saturating_sub(earliest);
        let mut demuxed = Demuxed {
            video: fragment_video(fragment, place)?,
            audio: None,
        };
        if let Some(audio) = fragment.audio.first() {
            let packets = audio
                .samples
                .iter()
                .enumerate()
                .map(|(index, sample)| {
                    Ok(MediaPacket {
                        pts: place(sample.pts),
                        dts: place(sample.pts),
                        keyframe: true,
                        data: fragment.audio_packet(0, index)?.to_vec(),
                    })
                })
                .collect::<Result<_, Mp4Error>>()?;
            let mut track = audio.clone();
            track.samples.clear();
            demuxed.audio = Some(AudioPackets { track, packets });
        }
        Ok(demuxed)
    }
}

fn fragment_video(
    fragment: &Fragment,
    place: impl Fn(Duration) -> Duration,
) -> Result<Option<VideoPackets>, Mp4Error> {
    let Some(video) = &fragment.video else {
        return Ok(None);
    };
    let mut packets = Vec::with_capacity(video.samples.len());
    for (index, sample) in video.samples.iter().enumerate() {
        let mut data = Vec::new();
        fragment.video_annex_b(index, sample.keyframe, &mut data)?;
        packets.push(MediaPacket {
            pts: place(sample.pts),
            dts: place(sample.dts),
            keyframe: sample.keyframe,
            data,
        });
    }
    let codec = match video.codec {
        Codec::H264 => VideoCodec::H264,
        Codec::H265 => VideoCodec::H265,
    };
    Ok(Some(VideoPackets { codec, packets }))
}

fn ticks_to_duration(ticks: u64) -> Duration {
    Duration::from_nanos(
        u64::try_from(u128::from(ticks) * 1_000_000_000 / u128::from(PTS_HZ)).unwrap_or(u64::MAX),
    )
}

/// A VOD HLS stream: its variants, the media playlist being played, and
/// the next segment to fetch. Every call fetches over the network and
/// blocks, so it is run off the main loop.
pub struct HlsStream {
    source: StreamSource,
    agent: Agent,
    master: Option<MasterPlaylist>,
    variant: usize,
    playlist: MediaPlaylist,
    next: usize,
    init: Option<(InitSection, Arc<[u8]>)>,
}

impl HlsStream {
    /// Fetches `source`'s playlist, falling back to its mirrors, and for a
    /// master playlist the first variant's media playlist.
    ///
    /// # Errors
    /// When fetching fails, the playlist is invalid, encrypted or live.
    pub fn open(source: StreamSource) -> Result<Self, HlsError> {
        source.validate()?;
        let agent = source.agent();
        let urls: Vec<String> = std::iter::once(source.url.clone())
            .chain(source.mirrors.iter().cloned())
            .collect();
        let mut last = HlsError::Empty;
        for url in &urls {
            match fetch_playlist(&source, &agent, url) {
                Ok(playlist) => return Self::start(source, agent, playlist),
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    fn start(source: StreamSource, agent: Agent, playlist: Playlist) -> Result<Self, HlsError> {
        let (master, playlist) = match playlist {
            Playlist::Media(media) => (None, media),
            Playlist::Master(master) => {
                let media = fetch_media(&source, &agent, &master.variants[0].uri)?;
                (Some(master), media)
            }
        };
        if !playlist.ended {
            return Err(HlsError::Live);
        }
        if playlist.segments.is_empty() {
            return Err(HlsError::Empty);
        }
        Ok(Self {
            source,
            agent,
            master,
            variant: 0,
            playlist,
            next: 0,
            init: None,
        })
    }

    /// The variants of a master playlist; empty for a lone media playlist.
    pub fn variants(&self) -> &[Variant] {
        self.master.as_ref().map_or(&[], |master| &master.variants)
    }

    pub fn renditions(&self) -> &[Rendition] {
        self.master
            .as_ref()
            .map_or(&[], |master| &master.renditions)
    }

    /// The variant playing, as a position in [`Self::variants`].
    pub fn variant(&self) -> usize {
        self.variant
    }

    pub fn playlist(&self) -> &MediaPlaylist {
        &self.playlist
    }

    pub fn duration(&self) -> Duration {
        self.playlist.duration()
    }

    /// A source for rendition `index`'s own media playlist, with this
    /// stream's headers, to open as a stream of its own.
    pub fn rendition_source(&self, index: usize) -> Option<StreamSource> {
        let uri = self.renditions().get(index)?.uri.clone()?;
        Some(StreamSource {
            url: uri,
            mirrors: Vec::new(),
            ..self.source.clone()
        })
    }

    /// Makes the segment holding `position` the next one fetched, returning
    /// where that segment starts.
    pub fn seek(&mut self, position: Duration) -> Duration {
        self.next = self.playlist.segment_at(position).unwrap_or(0);
        self.playlist.segments[self.next].start
    }

    /// Switches to variant `index`, going on from the position the next
    /// segment would have started at; returns where the variant resumes.
    ///
    /// # Errors
    /// When there is no such variant or its playlist cannot be fetched.
    pub fn select_variant(&mut self, index: usize) -> Result<Duration, HlsError> {
        let uri = self
            .variants()
            .get(index)
            .ok_or(HlsError::NoVariant(index))?
            .uri
            .clone();
        let playlist = fetch_media(&self.source, &self.agent, &uri)?;
        if playlist.segments.is_empty() {
            return Err(HlsError::Empty);
        }
        let position = self
            .playlist
            .segments
            .get(self.next)
            .map_or(self.playlist.duration(), |segment| segment.start);
        self.playlist = playlist;
        self.variant = index;
        Ok(match self.playlist.segment_at(position) {
            Some(next) if position < self.playlist.duration() => {
                self.next = next;
                self.playlist.segments[next].start
            }
            _ => {
                self.next = self.playlist.segments.len();
                self.playlist.duration()
            }
        })
    }

    /// Fetches the next segment, with its initialization segment when it
    /// has one; `None` past the last.
    ///
    /// # Errors
    /// When fetching fails.
    pub fn next_segment(&mut self) -> Result<Option<HlsSegment>, HlsError> {
        let Some(segment) = self.playlist.segments.get(self.next).cloned() else {
            return Ok(None);
        };
        let init = match &segment.init {
            Some(section) => Some(self.init_bytes(section)?),
            None => None,
        };
        let range = segment.range.map(|range| (range.offset, range.length));
        let (bytes, _) = self
            .source
            .fetch(&self.agent, &segment.uri, range, MAX_SEGMENT_BYTES)?;
        self.next += 1;
        Ok(Some(HlsSegment {
            sequence: segment.sequence,
            start: segment.start,
            duration: segment.duration,
            discontinuity: segment.discontinuity,
            bytes,
            init,
        }))
    }

    fn init_bytes(&mut self, section: &InitSection) -> Result<Arc<[u8]>, HlsError> {
        if let Some((cached, bytes)) = &self.init
            && cached == section
        {
            return Ok(Arc::clone(bytes));
        }
        let range = section.range.map(|range| (range.offset, range.length));
        let (bytes, _) = self
            .source
            .fetch(&self.agent, &section.uri, range, MAX_INIT_BYTES)?;
        let bytes: Arc<[u8]> = bytes.into();
        self.init = Some((section.clone(), Arc::clone(&bytes)));
        Ok(bytes)
    }
}

fn fetch_playlist(source: &StreamSource, agent: &Agent, url: &str) -> Result<Playlist, HlsError> {
    let (bytes, landed) = source.fetch(agent, url, None, MAX_PLAYLIST_BYTES)?;
    parse_playlist(&String::from_utf8_lossy(&bytes), &landed)
}

fn fetch_media(source: &StreamSource, agent: &Agent, url: &str) -> Result<MediaPlaylist, HlsError> {
    match fetch_playlist(source, agent, url)? {
        Playlist::Media(media) => Ok(media),
        Playlist::Master(_) => Err(HlsError::Malformed {
            line: 1,
            reason: "a variant refers to another master playlist",
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use super::*;
    use crate::{
        mp4::{
            AudioCodec,
            tests::{build_fragmented_mp4, split_at_moof},
        },
        stream::{
            loopback::{Loopback, Reply},
            ts::tests::{IDR_UNIT, P_UNIT, segment as ts_segment},
        },
    };

    const BASE: &str = "https://media.example/show/master.m3u8";

    fn media(text: &str) -> MediaPlaylist {
        match parse_playlist(text, BASE).expect("parses") {
            Playlist::Media(media) => media,
            Playlist::Master(_) => panic!("a media playlist expected"),
        }
    }

    #[test]
    fn master_playlists_list_variants_and_renditions_with_resolved_addresses() {
        let text = "\u{feff}#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English, stereo\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,URI=\"audio/en.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"Deutsch\",LANGUAGE=\"de\",URI=\"https://cdn.example/de.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1280000,AVERAGE-BANDWIDTH=1000000,RESOLUTION=640x360,CODECS=\"avc1.4d401e,mp4a.40.2\",FRAME-RATE=29.970,AUDIO=\"aud\",SUBTITLES=\"subs\",NAME=\"360p\"\n\
            low/index.m3u8\n\
            \n\
            #EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080\n\
            /abs/high.m3u8\n";
        let Playlist::Master(master) = parse_playlist(text, BASE).expect("parses") else {
            panic!("a master playlist expected");
        };
        assert_eq!(master.variants.len(), 2);
        let low = &master.variants[0];
        assert_eq!(low.uri, "https://media.example/show/low/index.m3u8");
        assert_eq!(
            (low.bandwidth, low.average_bandwidth),
            (1_280_000, Some(1_000_000))
        );
        assert_eq!(low.resolution, Some((640, 360)));
        assert_eq!(low.codecs.as_deref(), Some("avc1.4d401e,mp4a.40.2"));
        assert_eq!(low.name.as_deref(), Some("360p"));
        assert_eq!(low.audio.as_deref(), Some("aud"));
        assert_eq!(
            master.variants[1].uri,
            "https://media.example/abs/high.m3u8"
        );

        let audio = &master.renditions[0];
        assert_eq!(audio.kind, RenditionKind::Audio);
        assert_eq!(audio.name, "English, stereo");
        assert_eq!(audio.language.as_deref(), Some("en"));
        assert!(audio.default && audio.autoselect);
        assert_eq!(
            audio.uri.as_deref(),
            Some("https://media.example/show/audio/en.m3u8")
        );
        assert_eq!(master.renditions[1].kind, RenditionKind::Subtitles);
        assert_eq!(
            master.renditions[1].uri.as_deref(),
            Some("https://cdn.example/de.m3u8")
        );
    }

    #[test]
    fn media_playlists_place_segments_with_maps_and_byte_ranges() {
        let playlist = media(
            "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:10\n\
             #EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"720@0\"\n\
             #EXTINF:4.000,\n#EXT-X-BYTERANGE:1000@720\nmedia.mp4\n\
             #EXTINF:3.5,title\n#EXT-X-BYTERANGE:2000\nmedia.mp4\n\
             #EXT-X-DISCONTINUITY\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:2,\nnext.ts\n#EXT-X-ENDLIST\n",
        );
        assert!(playlist.ended);
        assert_eq!(playlist.target_duration, Duration::from_secs(4));
        let summary: Vec<_> = playlist
            .segments
            .iter()
            .map(|segment| {
                (
                    segment.sequence,
                    segment.start,
                    segment.range,
                    segment.discontinuity,
                )
            })
            .collect();
        let range = |offset, length| Some(ByteRange { offset, length });
        assert_eq!(
            summary,
            [
                (10, Duration::ZERO, range(720, 1000), false),
                (11, Duration::from_secs(4), range(1720, 2000), false),
                (12, Duration::from_millis(7500), None, true),
            ]
        );
        let init = playlist.segments[0].init.as_ref().expect("a map");
        assert_eq!(init.uri, "https://media.example/show/init.mp4");
        assert_eq!(init.range, range(0, 720));
        assert_eq!(playlist.duration(), Duration::from_millis(9500));
        assert_eq!(playlist.segment_at(Duration::from_secs(5)), Some(1));
        assert_eq!(playlist.segment_at(Duration::from_secs(100)), Some(2));
    }

    #[test]
    fn encrypted_and_malformed_playlists_are_rejected() {
        let parse = |text: &str| parse_playlist(text, BASE);
        assert!(matches!(
            parse("#EXTINF:4,\na.ts\n"),
            Err(HlsError::NotPlaylist)
        ));
        assert!(matches!(
            parse("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n#EXTINF:4,\na.ts\n"),
            Err(HlsError::Encrypted { method }) if method == "AES-128"
        ));
        assert!(matches!(
            parse(
                "#EXTM3U\n#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES,URI=\"k\"\n#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n"
            ),
            Err(HlsError::Encrypted { .. })
        ));
        assert!(matches!(
            parse("#EXTM3U\n#EXTINF:soon,\na.ts\n"),
            Err(HlsError::Malformed { line: 2, .. })
        ));
        assert!(matches!(
            parse("#EXTM3U\n#EXTINF:4,\n#EXT-X-BYTERANGE:100\na.ts\n"),
            Err(HlsError::Malformed { line: 4, .. })
        ));
        assert!(matches!(
            parse("#EXTM3U\na.ts\n"),
            Err(HlsError::Malformed { line: 2, .. })
        ));
        assert!(matches!(
            parse("#EXTM3U\n#EXT-X-STREAM-INF:RESOLUTION=1x1\nv.m3u8\n"),
            Err(HlsError::Malformed { .. })
        ));
        assert!(matches!(
            parse("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1,CODECS=\"avc1\nv.m3u8\n"),
            Err(HlsError::Malformed { .. })
        ));
    }

    fn ts_media_playlist(prefix: &str) -> String {
        let mut text = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:4\n");
        for index in 0..3 {
            writeln!(text, "#EXTINF:4,\n{prefix}seg{index}.ts").expect("writes to a String");
        }
        text + "#EXT-X-ENDLIST\n"
    }

    fn ts_server() -> Loopback {
        Loopback::serve(|seen| {
            let text = |text: String| Reply::Bytes {
                body: text.into_bytes().into(),
                ranges: false,
            };
            match seen.path.as_str() {
                "/master.m3u8" => text(
                    "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000\nlow/index.m3u8\n\
                     #EXT-X-STREAM-INF:BANDWIDTH=3000000\nhigh/index.m3u8\n"
                        .to_owned(),
                ),
                "/low/index.m3u8" => text(ts_media_playlist("")),
                "/high/index.m3u8" => text(ts_media_playlist("/high/")),
                "/live.m3u8" => text("#EXTM3U\n#EXTINF:4,\nseg0.ts\n".to_owned()),
                "/locked.m3u8" => text("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n".to_owned()),
                path => {
                    let index: u64 = path
                        .trim_end_matches(".ts")
                        .rsplit("seg")
                        .next()
                        .and_then(|index| index.parse().ok())
                        .unwrap_or(0);
                    Reply::Bytes {
                        body: ts_segment(index * 4 * PTS_HZ).into(),
                        ranges: false,
                    }
                }
            }
        })
    }

    #[test]
    fn ts_segments_demux_onto_the_timeline_and_survive_seeks_and_switches() {
        let server = ts_server();
        let mut stream =
            HlsStream::open(StreamSource::new(server.url("/master.m3u8"))).expect("opens");
        assert_eq!(stream.variants().len(), 2);
        assert_eq!(stream.variant(), 0);
        assert_eq!(stream.duration(), Duration::from_secs(12));

        let first = stream.next_segment().expect("fetches").expect("a segment");
        assert_eq!((first.sequence, first.start), (0, Duration::ZERO));
        let demuxed = first.demux().expect("demuxes");
        let video = demuxed.video.expect("video");
        assert_eq!(video.codec, VideoCodec::H264);
        let frame = ticks_to_duration(3000);
        let timing: Vec<_> = video
            .packets
            .iter()
            .map(|packet| (packet.pts, packet.dts, packet.keyframe))
            .collect();
        assert_eq!(
            timing,
            [(frame, Duration::ZERO, true), (frame * 2, frame, false)]
        );
        assert_eq!(video.packets[0].data, IDR_UNIT);
        assert_eq!(video.packets[1].data, P_UNIT);
        let audio = demuxed.audio.expect("audio");
        assert_eq!(
            audio.track.codec,
            AudioCodec::Aac {
                config: vec![0x12, 0x08]
            }
        );
        assert_eq!(audio.track.language.as_deref(), Some("eng"));
        assert_eq!(audio.packets.len(), 2);

        assert_eq!(stream.seek(Duration::from_secs(5)), Duration::from_secs(4));
        let second = stream.next_segment().expect("fetches").expect("a segment");
        assert_eq!(second.sequence, 1);
        let video = second.demux().expect("demuxes").video.expect("video");
        assert_eq!(video.packets[0].dts, Duration::from_secs(4));

        assert_eq!(
            stream.select_variant(1).expect("switches"),
            Duration::from_secs(8)
        );
        assert_eq!(stream.variant(), 1);
        let third = stream.next_segment().expect("fetches").expect("a segment");
        assert_eq!(third.start, Duration::from_secs(8));
        assert!(stream.next_segment().expect("fetches").is_none());
        assert!(
            server
                .seen()
                .iter()
                .any(|seen| seen.path == "/high/seg2.ts")
        );
        assert!(matches!(
            stream.select_variant(2),
            Err(HlsError::NoVariant(2))
        ));
    }

    #[test]
    fn live_and_encrypted_streams_fail_to_open() {
        let server = ts_server();
        assert!(matches!(
            HlsStream::open(StreamSource::new(server.url("/live.m3u8"))),
            Err(HlsError::Live)
        ));
        assert!(matches!(
            HlsStream::open(StreamSource::new(server.url("/locked.m3u8"))),
            Err(HlsError::Encrypted { .. })
        ));
    }

    #[test]
    fn fragmented_mp4_segments_demux_against_their_byte_ranged_init() {
        let v_sample = [0, 0, 0, 3, 0x26, 0x01, 0xaf];
        let a_sample = [0xf8, 0xff, 0xfe];
        let file = build_fragmented_mp4(&v_sample, &a_sample);
        let (init, segment) = split_at_moof(&file);
        let playlist = format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MAP:URI=\"all.mp4\",BYTERANGE=\"{}@0\"\n\
             #EXTINF:0.04,\n#EXT-X-BYTERANGE:{}@{}\nall.mp4\n#EXT-X-ENDLIST\n",
            init.len(),
            segment.len(),
            init.len()
        );
        let body: Arc<[u8]> = file.clone().into();
        let server = Loopback::serve(move |seen| match seen.path.as_str() {
            "/index.m3u8" => Reply::Bytes {
                body: playlist.clone().into_bytes().into(),
                ranges: false,
            },
            _ => Reply::Bytes {
                body: Arc::clone(&body),
                ranges: true,
            },
        });
        let mut stream =
            HlsStream::open(StreamSource::new(server.url("/index.m3u8"))).expect("opens");
        let fetched = stream.next_segment().expect("fetches").expect("a segment");
        assert_eq!(fetched.bytes, segment);
        let demuxed = fetched.demux().expect("demuxes");
        let video = demuxed.video.expect("video");
        assert_eq!(video.codec, VideoCodec::H265);
        assert!(video.packets[0].keyframe);
        assert!(
            video.packets[0]
                .data
                .ends_with(&[0, 0, 0, 1, 0x26, 0x01, 0xaf])
        );
        let audio = demuxed.audio.expect("audio");
        assert_eq!(audio.track.codec, AudioCodec::Opus);
        assert_eq!(audio.packets[0].data, a_sample);
        assert_eq!(audio.packets[0].pts, Duration::ZERO);
    }
}
