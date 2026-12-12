//! `WebVTT` and `SubRip` subtitles: cues with their times and plain-text
//! lines, and the cues showing at a position.

use std::time::Duration;

#[cfg(feature = "streaming")]
use crate::stream::http::{HttpError, StreamSource};

/// Largest subtitle file fetched: hours of dense captions with markup.
pub const MAX_SUBTITLE_BYTES: u64 = 8 << 20;
/// Most cues one file holds: a cue a second for over a day.
const MAX_CUES: usize = 100_000;
/// Most lines one cue keeps, more than a screen shows at once.
const MAX_CUE_LINES: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum SubtitleError {
    #[error("not a WebVTT file: it does not start with WEBVTT")]
    NotWebVtt,
    #[error("subtitles exceed parser bound: {0}")]
    Limit(&'static str),
    #[cfg(feature = "streaming")]
    #[error(transparent)]
    Http(#[from] HttpError),
}

/// One subtitle cue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cue {
    pub id: Option<String>,
    pub start: Duration,
    /// Exclusive: the cue shows before this time, not at it.
    pub end: Duration,
    /// The `WebVTT` cue settings (`line:0 align:start`), as written.
    pub settings: Option<String>,
    /// Text lines with markup removed and character references decoded.
    pub lines: Vec<String>,
}

/// The cues of a subtitle file, ordered by start time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Subtitles {
    cues: Vec<Cue>,
    /// The latest end among `cues[..=index]`, to stop a lookup early.
    latest_end: Vec<Duration>,
}

impl Subtitles {
    /// Parses `WebVTT` when the text starts with its `WEBVTT` header, `SubRip`
    /// otherwise.
    ///
    /// # Errors
    /// When the text holds more cues than the parser keeps.
    pub fn parse(text: &str) -> Result<Self, SubtitleError> {
        let body = text.strip_prefix('\u{feff}').unwrap_or(text);
        if body.starts_with("WEBVTT") {
            Self::parse_vtt(text)
        } else {
            Self::parse_srt(text)
        }
    }

    /// Parses `WebVTT`. Blocks with malformed timings are left out, as the
    /// format asks of readers.
    ///
    /// # Errors
    /// When the header is missing or the text holds too many cues.
    pub fn parse_vtt(text: &str) -> Result<Self, SubtitleError> {
        let text = normalize(text);
        let mut blocks = blocks(&text);
        let header = blocks.next().ok_or(SubtitleError::NotWebVtt)?;
        let signature = header.first().copied().unwrap_or_default();
        let after = signature
            .strip_prefix("WEBVTT")
            .ok_or(SubtitleError::NotWebVtt)?;
        if !(after.is_empty() || after.starts_with([' ', '\t'])) {
            return Err(SubtitleError::NotWebVtt);
        }
        let cues = blocks.filter_map(|block| vtt_cue(&block));
        Self::from_cues(cues)
    }

    /// Parses `SubRip`. Blocks with malformed timings are left out.
    ///
    /// # Errors
    /// When the text holds too many cues.
    pub fn parse_srt(text: &str) -> Result<Self, SubtitleError> {
        let text = normalize(text);
        Self::from_cues(blocks(&text).filter_map(|block| srt_cue(&block)))
    }

    fn from_cues(cues: impl Iterator<Item = Cue>) -> Result<Self, SubtitleError> {
        let mut collected = Vec::new();
        for cue in cues {
            if collected.len() >= MAX_CUES {
                return Err(SubtitleError::Limit("cue count"));
            }
            collected.push(cue);
        }
        collected.sort_by_key(|cue| cue.start);
        let latest_end = collected
            .iter()
            .scan(Duration::ZERO, |latest, cue| {
                *latest = (*latest).max(cue.end);
                Some(*latest)
            })
            .collect();
        Ok(Self {
            cues: collected,
            latest_end,
        })
    }

    pub fn cues(&self) -> &[Cue] {
        &self.cues
    }

    /// The cues showing at `position`, earliest start first.
    pub fn cues_at(&self, position: Duration) -> Vec<&Cue> {
        let started = self.cues.partition_point(|cue| cue.start <= position);
        let mut showing: Vec<&Cue> = (0..started)
            .rev()
            .take_while(|&index| self.latest_end[index] > position)
            .map(|index| &self.cues[index])
            .filter(|cue| cue.end > position)
            .collect();
        showing.reverse();
        showing
    }
}

/// Fetches and parses the subtitle file `source` names, at most
/// [`MAX_SUBTITLE_BYTES`]. It blocks, so it is run off the main loop.
///
/// # Errors
/// When fetching fails or the file is too large or holds too many cues.
#[cfg(feature = "streaming")]
pub fn fetch(source: &StreamSource) -> Result<Subtitles, SubtitleError> {
    source.validate()?;
    let agent = source.agent();
    let (bytes, _) = source.fetch(&agent, &source.url, None, MAX_SUBTITLE_BYTES)?;
    Subtitles::parse(&String::from_utf8_lossy(&bytes))
}

fn normalize(text: &str) -> String {
    text.strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

/// Runs of non-blank lines.
fn blocks(text: &str) -> impl Iterator<Item = Vec<&str>> {
    text.split("\n\n")
        .map(|block| block.lines().collect::<Vec<_>>())
        .filter(|lines| lines.iter().any(|line| !line.trim().is_empty()))
}

fn vtt_cue(block: &[&str]) -> Option<Cue> {
    let first = block.first()?.trim_start();
    if ["NOTE", "STYLE", "REGION"].iter().any(|keyword| {
        first
            .strip_prefix(keyword)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
    }) {
        return None;
    }
    let (id, rest) = split_id(block);
    let (timing, payload) = rest.split_first()?;
    let (start, after) = timing.split_once("-->")?;
    let after = after.trim_start();
    let (end, settings) = after.split_once([' ', '\t']).unwrap_or((after, ""));
    let settings = settings.trim();
    cue(
        id,
        parse_vtt_time(start.trim())?,
        parse_vtt_time(end)?,
        (!settings.is_empty()).then(|| settings.to_owned()),
        payload,
    )
}

fn srt_cue(block: &[&str]) -> Option<Cue> {
    let (id, rest) = split_id(block);
    let (timing, payload) = rest.split_first()?;
    let (start, end) = timing.split_once("-->")?;
    let end = end.split_whitespace().next()?;
    cue(
        id,
        parse_srt_time(start.trim())?,
        parse_srt_time(end)?,
        None,
        payload,
    )
}

/// The block's identifier line, when its first line is not the timing.
fn split_id<'a>(block: &'a [&'a str]) -> (Option<String>, &'a [&'a str]) {
    match block.split_first() {
        Some((first, rest)) if !first.contains("-->") => (Some(first.trim().to_owned()), rest),
        _ => (None, block),
    }
}

fn cue(
    id: Option<String>,
    start: Duration,
    end: Duration,
    settings: Option<String>,
    payload: &[&str],
) -> Option<Cue> {
    if end <= start {
        return None;
    }
    let lines = payload
        .iter()
        .take(MAX_CUE_LINES)
        .map(|line| plain_text(line))
        .filter(|line| !line.is_empty())
        .collect();
    Some(Cue {
        id,
        start,
        end,
        settings,
        lines,
    })
}

/// `[hh:]mm:ss.ttt`.
fn parse_vtt_time(text: &str) -> Option<Duration> {
    let (clock, millis) = text.split_once('.')?;
    let parts: Vec<&str> = clock.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [minutes, seconds] => ("0", *minutes, *seconds),
        [hours, minutes, seconds] => (*hours, *minutes, *seconds),
        _ => return None,
    };
    timestamp(hours, minutes, seconds, millis)
}

/// `hh:mm:ss,mmm`, accepting a period for the comma as some files have.
fn parse_srt_time(text: &str) -> Option<Duration> {
    let (clock, millis) = text.split_once([',', '.'])?;
    let mut parts = clock.split(':');
    let (hours, minutes, seconds) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    timestamp(hours, minutes, seconds, millis)
}

fn timestamp(hours: &str, minutes: &str, seconds: &str, millis: &str) -> Option<Duration> {
    let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit()) && !text.is_empty();
    if !(digits(hours) && digits(minutes) && digits(seconds) && digits(millis)) || millis.len() != 3
    {
        return None;
    }
    let (hours, minutes, seconds, millis): (u64, u64, u64, u64) = (
        hours.parse().ok()?,
        minutes.parse().ok()?,
        seconds.parse().ok()?,
        millis.parse().ok()?,
    );
    if minutes > 59 || seconds > 59 {
        return None;
    }
    let total = hours
        .checked_mul(3600)?
        .checked_add(minutes * 60 + seconds)?;
    Some(Duration::from_secs(total) + Duration::from_millis(millis))
}

/// `line` without `WebVTT` or HTML tags and `{\...}` override blocks, with
/// character references decoded.
fn plain_text(line: &str) -> String {
    let mut text = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find(['<', '{', '&']) {
        text.push_str(&rest[..at]);
        let tail = &rest[at..];
        let skipped = match tail.as_bytes()[0] {
            b'<' => tail.find('>').map(|end| end + 1),
            b'{' if tail.starts_with("{\\") => tail.find('}').map(|end| end + 1),
            b'&' => character_reference(tail).map(|(decoded, len)| {
                text.push(decoded);
                len
            }),
            _ => None,
        };
        let consumed = skipped.unwrap_or_else(|| {
            text.push_str(&tail[..1]);
            1
        });
        rest = &tail[consumed..];
    }
    text.push_str(rest);
    text.trim().to_owned()
}

/// The character `&name;` or `&#number;` stands for and its length.
fn character_reference(text: &str) -> Option<(char, usize)> {
    // The longest reference decoded, `&#x10FFFF;`, is ten bytes.
    let end = text.bytes().take(12).position(|byte| byte == b';')?;
    let name = &text[1..end];
    let decoded = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "lrm" => '\u{200e}',
        "rlm" => '\u{200f}',
        _ => {
            let number = name.strip_prefix('#')?;
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => number.parse().ok()?,
            };
            char::from_u32(code).filter(|&decoded| decoded != '\0')?
        }
    };
    Some((decoded, end + 1))
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use super::*;

    fn at(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    fn lines_at(subtitles: &Subtitles, millis: u64) -> Vec<&str> {
        subtitles
            .cues_at(at(millis))
            .into_iter()
            .flat_map(|cue| cue.lines.iter().map(String::as_str))
            .collect()
    }

    const VTT: &str = "\u{feff}WEBVTT - a test\r\nKind: captions\r\n\r\n\
        NOTE this block is a comment\r\n\r\n\
        STYLE\r\n::cue { color: yellow }\r\n\r\n\
        intro\r\n00:01.000 --> 00:04.000 line:0 align:start\r\n<v Bob>Hello <i>there</i>,</v>\r\n<c.yellow>Tom &amp; Jerry</c> &lt;3\r\n\r\n\
        00:00:03.500 --> 00:00:06.000\r\nOverlapping <00:00:04.000>karaoke\r\n\r\n\
        00:07.000 -> 00:08.000\r\nmalformed arrow\r\n\r\n\
        01:00:00.000 --> 01:00:01.250\r\nAn hour in&#x21;\r\n";

    #[test]
    fn webvtt_cues_keep_times_settings_and_plain_lines() {
        let subtitles = Subtitles::parse(VTT).expect("parses");
        let cues = subtitles.cues();
        assert_eq!(cues.len(), 3);
        assert_eq!(cues[0].id.as_deref(), Some("intro"));
        assert_eq!((cues[0].start, cues[0].end), (at(1000), at(4000)));
        assert_eq!(cues[0].settings.as_deref(), Some("line:0 align:start"));
        assert_eq!(cues[0].lines, ["Hello there,", "Tom & Jerry <3"]);
        assert_eq!(cues[1].lines, ["Overlapping karaoke"]);
        assert_eq!(cues[2].start, Duration::from_hours(1));
        assert_eq!(cues[2].lines, ["An hour in!"]);

        assert_eq!(lines_at(&subtitles, 500), [] as [&str; 0]);
        assert_eq!(
            lines_at(&subtitles, 1000),
            ["Hello there,", "Tom & Jerry <3"]
        );
        assert_eq!(
            lines_at(&subtitles, 3700),
            ["Hello there,", "Tom & Jerry <3", "Overlapping karaoke"]
        );
        assert_eq!(lines_at(&subtitles, 4000), ["Overlapping karaoke"]);
        assert_eq!(lines_at(&subtitles, 6000), [] as [&str; 0]);
    }

    #[test]
    fn webvtt_needs_its_header() {
        assert!(matches!(
            Subtitles::parse_vtt("00:01.000 --> 00:02.000\nhi\n"),
            Err(SubtitleError::NotWebVtt)
        ));
        assert!(matches!(
            Subtitles::parse_vtt("WEBVTTX\n\n00:01.000 --> 00:02.000\nhi\n"),
            Err(SubtitleError::NotWebVtt)
        ));
        assert_eq!(Subtitles::parse_vtt("WEBVTT").expect("empty").cues(), []);
    }

    #[test]
    fn subrip_cues_parse_with_markup_and_skip_malformed_blocks() {
        let srt = "1\r\n00:00:01,000 --> 00:00:02,500\r\n{\\an8}<i>Top</i> line\r\n<font color=\"red\">second</font>\r\n\r\n\
            2\r\n00:00:02,000 --> 00:00:01,000\r\nends before it starts\r\n\r\n\
            3\r\n00:00:03,000 --> 00:00:04.000 X1:10\r\nperiod separator\r\n\r\n\
            4\r\n00:61:00,000 --> 00:62:00,000\r\nno such minute\r\n\r\n\
            00:00:05,000 --> 00:00:06,000\r\nno index\r\n";
        let subtitles = Subtitles::parse(srt).expect("parses");
        let summary: Vec<_> = subtitles
            .cues()
            .iter()
            .map(|cue| (cue.id.as_deref(), cue.start, cue.lines.clone()))
            .collect();
        assert_eq!(
            summary,
            [
                (
                    Some("1"),
                    at(1000),
                    vec!["Top line".to_owned(), "second".to_owned()]
                ),
                (Some("3"), at(3000), vec!["period separator".to_owned()]),
                (None, at(5000), vec!["no index".to_owned()]),
            ]
        );
        assert_eq!(lines_at(&subtitles, 2499), ["Top line", "second"]);
        assert_eq!(lines_at(&subtitles, 2500), [] as [&str; 0]);
    }

    #[test]
    fn long_cues_stay_found_behind_many_short_ones() {
        let mut text = String::from("WEBVTT\n\n00:00.000 --> 10:00.000\nlong\n");
        for second in 1..100 {
            let (minutes, seconds) = (second / 60, second % 60);
            write!(
                text,
                "\n{minutes:02}:{seconds:02}.000 --> {minutes:02}:{seconds:02}.500\nshort {second}\n"
            )
            .expect("writes to a String");
        }
        let subtitles = Subtitles::parse(&text).expect("parses");
        assert_eq!(lines_at(&subtitles, 98_200), ["long", "short 98"]);
        assert_eq!(lines_at(&subtitles, 98_700), ["long"]);
    }

    #[test]
    fn stray_ampersands_and_brackets_stay_text() {
        assert_eq!(
            plain_text("A & B {not an override} &bogus; 1 &#0; 2"),
            "A & B {not an override} &bogus; 1 &#0; 2"
        );
        assert_eq!(plain_text("unclosed <tag"), "unclosed <tag");
    }

    #[cfg(feature = "streaming")]
    #[test]
    fn fetch_reads_subtitles_over_http() {
        use crate::stream::loopback::{Loopback, Reply};

        let server = Loopback::serve(|_| Reply::Bytes {
            body: VTT.as_bytes().into(),
            ranges: false,
        });
        let subtitles = fetch(&StreamSource::new(server.url("/subs.vtt"))).expect("fetches");
        assert_eq!(subtitles.cues().len(), 3);
        let missing = Loopback::serve(|_| Reply::Status(404));
        assert!(matches!(
            fetch(&StreamSource::new(missing.url("/subs.vtt"))),
            Err(SubtitleError::Http(HttpError::Status { status: 404, .. }))
        ));
    }
}
