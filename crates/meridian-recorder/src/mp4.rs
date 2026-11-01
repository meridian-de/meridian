//! A fragmented MP4 file written as the recording goes: the tracks first,
//! then the samples a fragment at a time, each starting where the video
//! can be decoded from. A recorder that dies leaves a file that plays up to
//! its last fragment.

use std::{
    io::{self, Write},
    time::Duration,
};

use meridian_video::nal::Codec;

const VIDEO_TRACK: u32 = 1;
const AUDIO_TRACK: u32 = 2;
const VIDEO_TIMESCALE: u32 = 90_000;
/// Opus is always decoded at 48 kHz.
pub const AUDIO_TIMESCALE: u32 = 48_000;
/// A fragment ends at the next picture decoded on its own, or after this
/// long when the screen stays still.
const LONGEST_FRAGMENT: u64 = 2;

const SYNC_SAMPLE: u32 = 0x0200_0000;
const DEPENDENT_SAMPLE: u32 = 0x0101_0000;

pub struct Video {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    /// The body of `avcC` or `hvcC`.
    pub config: Vec<u8>,
}

pub struct Audio {
    pub channels: u8,
    /// Samples the decoder drops at the start.
    pub pre_skip: u16,
}

struct Sample {
    data: Vec<u8>,
    duration: u32,
    flags: u32,
}

#[derive(Default)]
struct Run {
    samples: Vec<Sample>,
    start: u64,
}

impl Run {
    fn length(&self) -> u64 {
        self.samples
            .iter()
            .map(|sample| u64::from(sample.duration))
            .sum()
    }
}

struct Held {
    data: Vec<u8>,
    at: u64,
    key: bool,
}

pub struct Mp4<W: Write> {
    out: W,
    video: Option<Video>,
    audio: Option<Audio>,
    header_written: bool,
    sequence: u32,
    held: Option<Held>,
    video_run: Run,
    audio_run: Run,
    audio_next: Option<u64>,
}

impl<W: Write> Mp4<W> {
    pub fn new(out: W, audio: Option<Audio>) -> Self {
        Self {
            out,
            video: None,
            audio,
            header_written: false,
            sequence: 0,
            held: None,
            video_run: Run::default(),
            audio_run: Run::default(),
            audio_next: None,
        }
    }

    /// Says what the video is, which must be known before the first
    /// fragment is written.
    pub fn describe_video(&mut self, video: Video) {
        self.video = Some(video);
    }

    pub fn has_video(&self) -> bool {
        self.video.is_some()
    }

    /// A picture shown `at` the time since the recording started, after
    /// those before it.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub fn add_video(&mut self, at: Duration, data: Vec<u8>, key: bool) -> io::Result<()> {
        let at = ticks(at, VIDEO_TIMESCALE);
        if let Some(held) = self.held.take() {
            let at = at.max(held.at + 1);
            self.push_video(held, at);
            if key {
                self.flush()?;
            }
        }
        self.held = Some(Held { data, at, key });
        self.flush_if_long()
    }

    /// An Opus packet of `samples` at 48 kHz; the first starts `at` the
    /// time since the recording started, the others right after the one
    /// before.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub fn add_audio(&mut self, at: Duration, data: Vec<u8>, samples: u32) -> io::Result<()> {
        let next = *self
            .audio_next
            .get_or_insert_with(|| ticks(at, AUDIO_TIMESCALE));
        if self.audio_run.samples.is_empty() {
            self.audio_run.start = next;
        }
        self.audio_run.samples.push(Sample {
            data,
            duration: samples,
            flags: SYNC_SAMPLE,
        });
        self.audio_next = Some(next + u64::from(samples));
        self.flush_if_long()
    }

    /// Writes what is left, the last picture lasting until `at`.
    ///
    /// # Errors
    /// When the file cannot be written.
    pub fn finish(mut self, at: Duration) -> io::Result<W> {
        if let Some(held) = self.held.take() {
            let end = ticks(at, VIDEO_TIMESCALE).max(held.at + 1);
            self.push_video(held, end);
        }
        self.flush()?;
        self.out.flush()?;
        Ok(self.out)
    }

    fn push_video(&mut self, held: Held, until: u64) {
        if self.video_run.samples.is_empty() {
            self.video_run.start = held.at;
        }
        self.video_run.samples.push(Sample {
            data: held.data,
            duration: u32::try_from(until - held.at).unwrap_or(u32::MAX),
            flags: if held.key {
                SYNC_SAMPLE
            } else {
                DEPENDENT_SAMPLE
            },
        });
    }

    fn flush_if_long(&mut self) -> io::Result<()> {
        let long = self.video_run.length() >= LONGEST_FRAGMENT * u64::from(VIDEO_TIMESCALE)
            || self.audio_run.length() >= LONGEST_FRAGMENT * u64::from(AUDIO_TIMESCALE);
        if long { self.flush() } else { Ok(()) }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.video_run.samples.is_empty() && self.audio_run.samples.is_empty() {
            return Ok(());
        }
        if !self.header_written {
            // Nothing is written before the video is described.
            let Some(video) = &self.video else {
                return Ok(());
            };
            let header = header(video, self.audio.as_ref());
            self.out.write_all(&header)?;
            self.header_written = true;
        }
        self.sequence += 1;
        let runs = [
            (VIDEO_TRACK, std::mem::take(&mut self.video_run)),
            (AUDIO_TRACK, std::mem::take(&mut self.audio_run)),
        ];
        let runs: Vec<_> = runs
            .into_iter()
            .filter(|(_, run)| !run.samples.is_empty())
            .collect();
        let (fragment, offsets) = fragment(self.sequence, &runs);
        let mut fragment = fragment;
        // Each run's data offset counts from the start of the fragment
        // box, past the media data box's header.
        let mut data_at = fragment.len() + 8;
        for ((_, run), offset) in runs.iter().zip(offsets) {
            let at = i32::try_from(data_at).unwrap_or(i32::MAX);
            fragment[offset..offset + 4].copy_from_slice(&at.to_be_bytes());
            data_at += run
                .samples
                .iter()
                .map(|sample| sample.data.len())
                .sum::<usize>();
        }
        let data_length = data_at - fragment.len();
        let mut data = Vec::with_capacity(data_length);
        open_box(&mut data, *b"mdat");
        for (_, run) in &runs {
            for sample in &run.samples {
                data.extend_from_slice(&sample.data);
            }
        }
        close_box(&mut data, 0);
        self.out.write_all(&fragment)?;
        self.out.write_all(&data)?;
        self.out.flush()
    }
}

fn ticks(at: Duration, timescale: u32) -> u64 {
    u64::try_from(at.as_nanos() * u128::from(timescale) / 1_000_000_000).unwrap_or(u64::MAX)
}

fn open_box(out: &mut Vec<u8>, kind: [u8; 4]) -> usize {
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&kind);
    start
}

fn open_full_box(out: &mut Vec<u8>, kind: [u8; 4], version: u8, flags: u32) -> usize {
    let start = open_box(out, kind);
    out.extend_from_slice(&((u32::from(version) << 24) | flags).to_be_bytes());
    start
}

fn close_box(out: &mut [u8], start: usize) {
    let size = u32::try_from(out.len() - start).unwrap_or(u32::MAX);
    out[start..start + 4].copy_from_slice(&size.to_be_bytes());
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_be_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_be_bytes());
}

const MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

fn header(video: &Video, audio: Option<&Audio>) -> Vec<u8> {
    let mut out = Vec::new();
    let ftyp = open_box(&mut out, *b"ftyp");
    out.extend_from_slice(b"iso5");
    push_u32(&mut out, 512);
    for brand in [b"iso5", b"iso6", b"mp41"] {
        out.extend_from_slice(brand);
    }
    close_box(&mut out, ftyp);

    let moov = open_box(&mut out, *b"moov");
    let mvhd = open_full_box(&mut out, *b"mvhd", 0, 0);
    // Created and modified at no time in particular, a millisecond
    // timescale and no length, as the fragments carry it.
    push_u32(&mut out, 0);
    push_u32(&mut out, 0);
    push_u32(&mut out, 1000);
    push_u32(&mut out, 0);
    push_u32(&mut out, 0x0001_0000);
    push_u16(&mut out, 0x0100);
    out.extend_from_slice(&[0; 10]);
    for value in MATRIX {
        push_u32(&mut out, value);
    }
    out.extend_from_slice(&[0; 24]);
    push_u32(&mut out, if audio.is_some() { 3 } else { 2 });
    close_box(&mut out, mvhd);

    track(&mut out, VIDEO_TRACK, &Media::Video(video));
    if let Some(audio) = audio {
        track(&mut out, AUDIO_TRACK, &Media::Audio(audio));
    }

    let mvex = open_box(&mut out, *b"mvex");
    let tracks: &[(u32, u32)] = if audio.is_some() {
        &[(VIDEO_TRACK, DEPENDENT_SAMPLE), (AUDIO_TRACK, SYNC_SAMPLE)]
    } else {
        &[(VIDEO_TRACK, DEPENDENT_SAMPLE)]
    };
    for &(id, flags) in tracks {
        let trex = open_full_box(&mut out, *b"trex", 0, 0);
        push_u32(&mut out, id);
        push_u32(&mut out, 1);
        push_u32(&mut out, 0);
        push_u32(&mut out, 0);
        push_u32(&mut out, flags);
        close_box(&mut out, trex);
    }
    close_box(&mut out, mvex);
    close_box(&mut out, moov);
    out
}

enum Media<'a> {
    Video(&'a Video),
    Audio(&'a Audio),
}

fn track(out: &mut Vec<u8>, id: u32, media: &Media<'_>) {
    let trak = open_box(out, *b"trak");
    // Enabled and in the presentation.
    let tkhd = open_full_box(out, *b"tkhd", 0, 3);
    push_u32(out, 0);
    push_u32(out, 0);
    push_u32(out, id);
    push_u32(out, 0);
    push_u32(out, 0);
    out.extend_from_slice(&[0; 8]);
    push_u16(out, 0);
    push_u16(out, 0);
    push_u16(
        out,
        if matches!(media, Media::Audio(_)) {
            0x0100
        } else {
            0
        },
    );
    push_u16(out, 0);
    for value in MATRIX {
        push_u32(out, value);
    }
    let (width, height) = match media {
        Media::Video(video) => (video.width, video.height),
        Media::Audio(_) => (0, 0),
    };
    push_u32(out, width << 16);
    push_u32(out, height << 16);
    close_box(out, tkhd);

    let media_box = open_box(out, *b"mdia");
    let mdhd = open_full_box(out, *b"mdhd", 0, 0);
    push_u32(out, 0);
    push_u32(out, 0);
    push_u32(
        out,
        match media {
            Media::Video(_) => VIDEO_TIMESCALE,
            Media::Audio(_) => AUDIO_TIMESCALE,
        },
    );
    push_u32(out, 0);
    // "und", five bits a letter.
    push_u16(out, 0x55c4);
    push_u16(out, 0);
    close_box(out, mdhd);

    let hdlr = open_full_box(out, *b"hdlr", 0, 0);
    push_u32(out, 0);
    let (handler, name): ([u8; 4], &[u8]) = match media {
        Media::Video(_) => (*b"vide", b"Video\0"),
        Media::Audio(_) => (*b"soun", b"Sound\0"),
    };
    out.extend_from_slice(&handler);
    out.extend_from_slice(&[0; 12]);
    out.extend_from_slice(name);
    close_box(out, hdlr);

    let minf = open_box(out, *b"minf");
    match media {
        Media::Video(_) => {
            let vmhd = open_full_box(out, *b"vmhd", 0, 1);
            out.extend_from_slice(&[0; 8]);
            close_box(out, vmhd);
        }
        Media::Audio(_) => {
            let smhd = open_full_box(out, *b"smhd", 0, 0);
            out.extend_from_slice(&[0; 4]);
            close_box(out, smhd);
        }
    }
    let dinf = open_box(out, *b"dinf");
    let dref = open_full_box(out, *b"dref", 0, 0);
    push_u32(out, 1);
    // The data is in this file.
    let url = open_full_box(out, *b"url ", 0, 1);
    close_box(out, url);
    close_box(out, dref);
    close_box(out, dinf);

    let stbl = open_box(out, *b"stbl");
    let stsd = open_full_box(out, *b"stsd", 0, 0);
    push_u32(out, 1);
    match media {
        Media::Video(video) => video_entry(out, video),
        Media::Audio(audio) => audio_entry(out, audio),
    }
    close_box(out, stsd);
    // The samples are all in the fragments.
    for kind in [*b"stts", *b"stsc", *b"stco"] {
        let empty = open_full_box(out, kind, 0, 0);
        push_u32(out, 0);
        close_box(out, empty);
    }
    let sizes = open_full_box(out, *b"stsz", 0, 0);
    push_u32(out, 0);
    push_u32(out, 0);
    close_box(out, sizes);
    close_box(out, stbl);
    close_box(out, minf);
    close_box(out, media_box);
    close_box(out, trak);
}

fn video_entry(out: &mut Vec<u8>, video: &Video) {
    let (entry, config) = match video.codec {
        Codec::H264 => (*b"avc1", *b"avcC"),
        Codec::H265 => (*b"hvc1", *b"hvcC"),
    };
    let start = open_box(out, entry);
    out.extend_from_slice(&[0; 6]);
    push_u16(out, 1);
    out.extend_from_slice(&[0; 16]);
    push_u16(out, u16::try_from(video.width).unwrap_or(u16::MAX));
    push_u16(out, u16::try_from(video.height).unwrap_or(u16::MAX));
    // 72 dots per inch both ways.
    push_u32(out, 0x0048_0000);
    push_u32(out, 0x0048_0000);
    push_u32(out, 0);
    push_u16(out, 1);
    out.extend_from_slice(&[0; 32]);
    push_u16(out, 0x0018);
    push_u16(out, 0xffff);
    let record = open_box(out, config);
    out.extend_from_slice(&video.config);
    close_box(out, record);
    // BT.709 throughout, in limited range, as the pictures are converted.
    let colr = open_box(out, *b"colr");
    out.extend_from_slice(b"nclx");
    push_u16(out, 1);
    push_u16(out, 1);
    push_u16(out, 1);
    out.push(0);
    close_box(out, colr);
    close_box(out, start);
}

fn audio_entry(out: &mut Vec<u8>, audio: &Audio) {
    let start = open_box(out, *b"Opus");
    out.extend_from_slice(&[0; 6]);
    push_u16(out, 1);
    out.extend_from_slice(&[0; 8]);
    push_u16(out, u16::from(audio.channels));
    push_u16(out, 16);
    push_u32(out, 0);
    push_u32(out, AUDIO_TIMESCALE << 16);
    let dops = open_box(out, *b"dOps");
    out.push(0);
    out.push(audio.channels);
    push_u16(out, audio.pre_skip);
    push_u32(out, AUDIO_TIMESCALE);
    push_u16(out, 0);
    out.push(0);
    close_box(out, dops);
    close_box(out, start);
}

fn fragment(sequence: u32, runs: &[(u32, Run)]) -> (Vec<u8>, Vec<usize>) {
    let mut out = Vec::new();
    let mut offsets = Vec::new();
    let moof = open_box(&mut out, *b"moof");
    let mfhd = open_full_box(&mut out, *b"mfhd", 0, 0);
    push_u32(&mut out, sequence);
    close_box(&mut out, mfhd);
    for (id, run) in runs {
        let traf = open_box(&mut out, *b"traf");
        // Data offsets count from this fragment.
        let tfhd = open_full_box(&mut out, *b"tfhd", 0, 0x02_0000);
        push_u32(&mut out, *id);
        close_box(&mut out, tfhd);
        let tfdt = open_full_box(&mut out, *b"tfdt", 1, 0);
        out.extend_from_slice(&run.start.to_be_bytes());
        close_box(&mut out, tfdt);
        // A data offset, and each sample's duration, size and flags.
        let trun = open_full_box(&mut out, *b"trun", 0, 0x701);
        push_u32(
            &mut out,
            u32::try_from(run.samples.len()).unwrap_or(u32::MAX),
        );
        offsets.push(out.len());
        push_u32(&mut out, 0);
        for sample in &run.samples {
            push_u32(&mut out, sample.duration);
            push_u32(
                &mut out,
                u32::try_from(sample.data.len()).unwrap_or(u32::MAX),
            );
            push_u32(&mut out, sample.flags);
        }
        close_box(&mut out, trun);
        close_box(&mut out, traf);
    }
    close_box(&mut out, moof);
    (out, offsets)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxes(bytes: &[u8]) -> Vec<([u8; 4], &[u8])> {
        let mut found = Vec::new();
        let mut at = 0;
        while at + 8 <= bytes.len() {
            let size = u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            let kind = bytes[at + 4..at + 8].try_into().unwrap();
            found.push((kind, &bytes[at + 8..at + size]));
            at += size;
        }
        assert_eq!(at, bytes.len(), "the boxes fill the file exactly");
        found
    }

    fn kinds(bytes: &[u8]) -> Vec<String> {
        boxes(bytes)
            .iter()
            .map(|(kind, _)| String::from_utf8_lossy(kind).into_owned())
            .collect()
    }

    fn video() -> Video {
        Video {
            codec: Codec::H264,
            width: 320,
            height: 240,
            config: vec![1, 66, 0, 30, 0xff, 0xe1, 0, 1, 0x67, 1, 0, 1, 0x68],
        }
    }

    fn picture(byte: u8) -> Vec<u8> {
        vec![0, 0, 0, 2, 0x65, byte]
    }

    fn at_ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    #[test]
    fn nothing_is_written_before_the_video_is_described() {
        let mut mp4 = Mp4::new(Vec::new(), None);
        mp4.add_video(at_ms(0), picture(1), true).unwrap();
        mp4.add_video(at_ms(3000), picture(2), true).unwrap();
        assert!(mp4.out.is_empty());
    }

    #[test]
    fn each_key_picture_starts_a_fragment() {
        let mut mp4 = Mp4::new(Vec::new(), None);
        mp4.describe_video(video());
        mp4.add_video(at_ms(0), picture(1), true).unwrap();
        mp4.add_video(at_ms(16), picture(2), false).unwrap();
        mp4.add_video(at_ms(500), picture(3), true).unwrap();
        let file = mp4.finish(at_ms(600)).unwrap();
        assert_eq!(
            kinds(&file),
            ["ftyp", "moov", "moof", "mdat", "moof", "mdat"]
        );
    }

    #[test]
    fn a_picture_lasts_until_the_next_and_the_last_until_the_end() {
        let mut mp4 = Mp4::new(Vec::new(), None);
        mp4.describe_video(video());
        mp4.add_video(at_ms(10), picture(1), true).unwrap();
        mp4.add_video(at_ms(110), picture(2), false).unwrap();
        let file = mp4.finish(at_ms(1010)).unwrap();
        let found = boxes(&file);
        let moof = boxes(found[2].1);
        let traf = boxes(moof[1].1);
        let tfdt = traf[1].1;
        assert_eq!(u64::from_be_bytes(tfdt[4..12].try_into().unwrap()), 900);
        let trun = traf[2].1;
        let duration = |index: usize| {
            let at = 12 + index * 12;
            u32::from_be_bytes(trun[at..at + 4].try_into().unwrap())
        };
        assert_eq!((duration(0), duration(1)), (9000, 81000));
    }

    #[test]
    fn data_offsets_point_at_each_tracks_samples() {
        let mut mp4 = Mp4::new(
            Vec::new(),
            Some(Audio {
                channels: 2,
                pre_skip: 312,
            }),
        );
        mp4.describe_video(video());
        mp4.add_video(at_ms(0), picture(7), true).unwrap();
        mp4.add_audio(at_ms(0), vec![0xa1, 0xa2, 0xa3], 960)
            .unwrap();
        let file = mp4.finish(at_ms(20)).unwrap();
        let header_length: usize = boxes(&file)[..2]
            .iter()
            .map(|(_, body)| body.len() + 8)
            .sum();
        let fragment = &file[header_length..];
        let moof = boxes(fragment)[0].1;
        let offset = |traf: usize| {
            let traf = boxes(boxes(moof)[traf].1);
            let trun = traf[2].1;
            u32::from_be_bytes(trun[8..12].try_into().unwrap()) as usize
        };
        assert_eq!(fragment[offset(1)..offset(1) + 6], picture(7));
        assert_eq!(fragment[offset(2)..offset(2) + 3], [0xa1, 0xa2, 0xa3]);
    }

    #[test]
    fn a_still_screen_still_gets_its_sound_written() {
        let mut mp4 = Mp4::new(
            Vec::new(),
            Some(Audio {
                channels: 2,
                pre_skip: 312,
            }),
        );
        mp4.describe_video(video());
        mp4.add_video(at_ms(0), picture(1), true).unwrap();
        for packet in 0..101 {
            mp4.add_audio(at_ms(packet * 20), vec![0], 960).unwrap();
        }
        assert_eq!(kinds(&mp4.out), ["ftyp", "moov", "moof", "mdat"]);
    }
}
