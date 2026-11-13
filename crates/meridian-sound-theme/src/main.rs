//! Synthesizes Meridian's sound theme from the notes each sound plays.
//!
//! `meridian-sound-theme SOUNDS OUT` writes the theme to `OUT/Meridian`: its
//! index, and each sound of the table in `SOUNDS` as Ogg Vorbis, 48 kHz
//! stereo, under `stereo`, with links for the other names it goes by. The
//! same table gives the same files every time.

use std::{
    collections::BTreeMap,
    f64::consts::{PI, TAU},
    fs, io,
    num::{NonZeroU8, NonZeroU32},
    path::{Path, PathBuf},
    process::ExitCode,
};

use realfft::RealFftPlanner;
use serde::Deserialize;
use vorbis_rs::{VorbisBitrateManagementStrategy, VorbisEncoderBuilder};

const THEME: &str = "Meridian";
const INDEX: &str = "[Sound Theme]
Name=Meridian
Comment=Warm plucked notes and soft chimes, in D major
Inherits=freedesktop
Directories=stereo

[stereo]
OutputProfile=stereo
";

const RATE: u32 = 48_000;
const QUALITY: f32 = 0.5;
/// How many frames are handed to the encoder at once.
const BLOCK: usize = 1024;

/// The voices played: one sine bent by another (FM), which knocks at the
/// start and then rings clean. Each is the bending sine's frequency as a
/// multiple of the note's, how far it bends at the start, how fast the bend
/// dies away, the attack, and the decay unless the note gives one; times in
/// seconds.
const PLUCK: Voice = Voice::new(4.0, 1.5, 0.02, 0.002, 0.16);
const CHIME: Voice = Voice::new(3.0, 0.9, 0.15, 0.003, 0.3);
const BASS: Voice = Voice::new(1.0, 1.4, 0.05, 0.003, 0.14);
const WARMTH: f64 = 0.25;
/// Notes above this are bent less, so that high ones do not turn harsh.
const FULL_BEND_BELOW: f64 = 440.0;
const PAD_HARMONICS: [(f64, f64); 3] = [(1.0, 1.0), (2.0, 0.15), (3.0, 0.04)];
const PAD_ATTACK: f64 = 0.03;
const PAD_RELEASE: f64 = 0.15;

/// The room every sound is heard in: how long it rings (time constant), how
/// late it answers, and the band it keeps, all small so that sounds stay
/// short.
const ROOM_DECAY: f64 = 0.12;
const ROOM_DELAY: f64 = 0.012;
const ROOM_LOW: f64 = 200.0;
const ROOM_HIGH: f64 = 3000.0;

const DEFAULT_PEAK: f64 = -10.0;
const DEFAULT_ROOM: f64 = 0.2;
const SILENCE: f64 = -50.0;
/// How long the end is faded over, in seconds.
const FADE: f64 = 0.03;
/// Time constants it takes a decay to fall below -60 dB.
const RING: f64 = 7.0;

#[derive(Clone, Copy)]
struct Voice {
    ratio: f64,
    bend: f64,
    knock: f64,
    attack: f64,
    decay: f64,
}

impl Voice {
    const fn new(ratio: f64, bend: f64, knock: f64, attack: f64, decay: f64) -> Self {
        Self {
            ratio,
            bend,
            knock,
            attack,
            decay,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Sound {
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default = "once")]
    repeat: u32,
    #[serde(default)]
    every: f64,
    #[serde(default = "default_room")]
    room: f64,
    #[serde(default = "default_peak")]
    peak: f64,
    notes: Vec<Note>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    at: f64,
    voice: VoiceName,
    pitch: Pitch,
    decay: Option<f64>,
    #[serde(default)]
    hold: f64,
    attack: Option<f64>,
    #[serde(default = "full")]
    level: f64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum VoiceName {
    Pluck,
    Chime,
    Bass,
    Pad,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Pitch {
    Hertz(f64),
    Named(String),
}

fn once() -> u32 {
    1
}

fn default_room() -> f64 {
    DEFAULT_ROOM
}

fn default_peak() -> f64 {
    DEFAULT_PEAK
}

fn full() -> f64 {
    1.0
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error("{0}: {1}")]
    File(PathBuf, io::Error),
    #[error("{0}: {1}")]
    Table(PathBuf, toml::de::Error),
    #[error("sound {0}: no pitch {1:?}; a note name such as F#4, or hertz")]
    Pitch(String, String),
    #[error("sound {0} plays nothing")]
    Silent(String),
    #[error("sound {0}: {1}")]
    Encoding(String, vorbis_rs::VorbisError),
}

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    let (Some(sounds), Some(out), None) = (arguments.next(), arguments.next(), arguments.next())
    else {
        eprintln!("usage: meridian-sound-theme SOUNDS OUT");
        return ExitCode::from(2);
    };
    match build(Path::new(&sounds), Path::new(&out)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("meridian-sound-theme: {error}");
            ExitCode::FAILURE
        }
    }
}

fn build(sounds: &Path, out: &Path) -> Result<(), Error> {
    let table =
        fs::read_to_string(sounds).map_err(|error| Error::File(sounds.to_owned(), error))?;
    let table: BTreeMap<String, Sound> =
        toml::from_str(&table).map_err(|error| Error::Table(sounds.to_owned(), error))?;
    let folder = out.join(THEME);
    let stereo = folder.join("stereo");
    match fs::remove_dir_all(&stereo) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => {
            return Err(Error::File(stereo, error));
        }
        _ => {}
    }
    fs::create_dir_all(&stereo).map_err(|error| Error::File(stereo.clone(), error))?;
    let index = folder.join("index.theme");
    fs::write(&index, INDEX).map_err(|error| Error::File(index, error))?;
    std::thread::scope(|scope| {
        let written: Vec<_> = table
            .iter()
            .map(|(name, sound)| scope.spawn(|| write_sound(&stereo, name, sound)))
            .collect();
        written.into_iter().try_for_each(|thread| {
            thread
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        })
    })
}

fn write_sound(stereo: &Path, name: &str, sound: &Sound) -> Result<(), Error> {
    let file = stereo.join(format!("{name}.oga"));
    let encoded = encoded(name, &rendered(name, sound)?)?;
    fs::write(&file, encoded).map_err(|error| Error::File(file, error))?;
    for alias in &sound.aliases {
        let link = stereo.join(format!("{alias}.oga"));
        std::os::unix::fs::symlink(format!("{name}.oga"), &link)
            .map_err(|error| Error::File(link, error))?;
    }
    Ok(())
}

fn frequency(sound: &str, pitch: &Pitch) -> Result<f64, Error> {
    let name = match pitch {
        Pitch::Hertz(hertz) => return Ok(*hertz),
        Pitch::Named(name) => name,
    };
    let unknown = || Error::Pitch(sound.to_owned(), name.clone());
    let mut chars = name.chars();
    let letter = match chars.next() {
        Some('C') => 0,
        Some('D') => 2,
        Some('E') => 4,
        Some('F') => 5,
        Some('G') => 7,
        Some('A') => 9,
        Some('B') => 11,
        _ => return Err(unknown()),
    };
    let rest = chars.as_str();
    let (accidental, octave) = match rest.len() {
        1 => (0, rest),
        2 => match &rest[..1] {
            "#" => (1, &rest[1..]),
            "b" => (-1, &rest[1..]),
            _ => return Err(unknown()),
        },
        _ => return Err(unknown()),
    };
    let octave: i32 = octave.parse().map_err(|_| unknown())?;
    let semitone = letter + accidental;
    Ok(440.0 * 2f64.powf(f64::from(semitone - 9) / 12.0 + f64::from(octave - 4)))
}

fn seconds(duration: f64) -> impl Iterator<Item = f64> {
    (0..samples(duration)).map(|sample| sample as f64 / f64::from(RATE))
}

fn samples(duration: f64) -> usize {
    (f64::from(RATE) * duration) as usize
}

fn played(voice: Voice, note: &Note, hertz: f64) -> Vec<f64> {
    let decay = note.decay.unwrap_or(voice.decay);
    let depth = voice.bend * (FULL_BEND_BELOW / hertz).sqrt().min(1.0);
    seconds(decay * RING)
        .map(|time| {
            let turn = TAU * hertz * time;
            let bent = depth * (-time / voice.knock).exp() * (voice.ratio * turn).sin()
                + WARMTH * turn.sin();
            ((-time / decay).exp() - (-time / voice.attack).exp()) * (turn + bent).sin()
        })
        .collect()
}

fn pad(note: &Note, hertz: f64) -> Vec<f64> {
    let attack = note.attack.unwrap_or(PAD_ATTACK);
    let length = attack + note.hold + PAD_RELEASE;
    let last = samples(length).saturating_sub(1) as f64 / f64::from(RATE);
    seconds(length)
        .map(|time| {
            let ramp = (time / attack)
                .min((last - time) / PAD_RELEASE)
                .clamp(0.0, 1.0);
            let turn = TAU * hertz * time;
            let tone: f64 = PAD_HARMONICS
                .iter()
                .map(|(harmonic, level)| level * (harmonic * turn).sin())
                .sum();
            (ramp * PI / 2.0).sin().powi(2) * tone
        })
        .collect()
}

fn rendered(name: &str, sound: &Sound) -> Result<[Vec<f64>; 2], Error> {
    let mut tones = Vec::new();
    for turn in 0..sound.repeat {
        for note in &sound.notes {
            let hertz = frequency(name, &note.pitch)?;
            let tone = match note.voice {
                VoiceName::Pluck => played(PLUCK, note, hertz),
                VoiceName::Chime => played(CHIME, note, hertz),
                VoiceName::Bass => played(BASS, note, hertz),
                VoiceName::Pad => pad(note, hertz),
            };
            let start = samples(note.at + f64::from(turn) * sound.every);
            tones.push((start, note.level, tone));
        }
    }
    let length = tones
        .iter()
        .map(|(start, _, tone)| start + tone.len())
        .max()
        .unwrap_or(0);
    let mut dry = vec![0.0; length];
    for (start, level, tone) in tones {
        for (sample, value) in dry[start..].iter_mut().zip(tone) {
            *sample += level * value;
        }
    }
    let mut stereo = in_room(&dry, sound.room, &mut Noise::seeded(name));
    let loudest = |at: usize| stereo[0][at].abs().max(stereo[1][at].abs());
    let peak = (0..stereo[0].len()).map(loudest).fold(0.0, f64::max);
    if peak == 0.0 {
        return Err(Error::Silent(name.to_owned()));
    }
    let silence = peak * 10f64.powf(SILENCE / 20.0);
    let end = (0..stereo[0].len())
        .rev()
        .find(|&at| loudest(at) > silence)
        .map_or(0, |at| at + 1);
    let gain = 10f64.powf(sound.peak / 20.0) / peak;
    let fade = samples(FADE).min(end);
    for ear in &mut stereo {
        ear.truncate(end);
        for sample in ear.iter_mut() {
            *sample *= gain;
        }
        for (step, sample) in ear[end - fade..].iter_mut().enumerate() {
            *sample *= if fade > 1 {
                1.0 - step as f64 / (fade - 1) as f64
            } else {
                0.0
            };
        }
    }
    Ok(stereo)
}

fn in_room(dry: &[f64], wet: f64, noise: &mut Noise) -> [Vec<f64>; 2] {
    let tail_length = samples(ROOM_DECAY * RING);
    let delay = samples(ROOM_DELAY);
    let length = delay + dry.len() + tail_length;
    let mut planner = RealFftPlanner::<f64>::new();
    let forward = planner.plan_fft_forward(length);
    let inverse = planner.plan_fft_inverse(length);
    let mut input = forward.make_input_vec();
    input[..dry.len()].copy_from_slice(dry);
    let mut spectrum = forward.make_output_vec();
    forward
        .process(&mut input, &mut spectrum)
        .expect("buffers made by the plan fit it");
    for (bin, value) in spectrum.iter_mut().enumerate() {
        let hertz = bin as f64 * f64::from(RATE) / length as f64;
        *value *= hertz / (hertz + ROOM_LOW) / (1.0 + (hertz / ROOM_HIGH).powi(2));
    }
    [(); 2].map(|()| {
        let mut ear = vec![0.0; length];
        ear[..dry.len()].copy_from_slice(dry);
        let mut tail: Vec<f64> = seconds(ROOM_DECAY * RING)
            .map(|time| noise.normal() * (-time / ROOM_DECAY).exp())
            .collect();
        let energy = tail
            .iter()
            .map(|sample| sample * sample)
            .sum::<f64>()
            .sqrt();
        let mut input = forward.make_input_vec();
        for (sample, value) in input.iter_mut().zip(tail.drain(..)) {
            *sample = value / energy;
        }
        let mut answer = forward.make_output_vec();
        forward
            .process(&mut input, &mut answer)
            .expect("buffers made by the plan fit it");
        for (value, coloured) in answer.iter_mut().zip(&spectrum) {
            *value *= coloured;
        }
        // The inverse of a real signal's spectrum has no imaginary part at
        // either end, which rounding leaves a trace of.
        answer[0].im = 0.0;
        if length.is_multiple_of(2)
            && let Some(last) = answer.last_mut()
        {
            last.im = 0.0;
        }
        let mut heard = inverse.make_output_vec();
        inverse
            .process(&mut answer, &mut heard)
            .expect("buffers made by the plan fit it");
        let scale = wet / length as f64;
        for (sample, value) in ear[delay..].iter_mut().zip(heard) {
            *sample += scale * value;
        }
        ear
    })
}

/// Normally distributed noise from a generator seeded by a sound's name, so
/// that its room answers the same way every time.
struct Noise(u64);

impl Noise {
    fn seeded(name: &str) -> Self {
        // FNV-1a: stable across Rust releases, unlike the standard hasher.
        let seed = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        Self(seed)
    }

    fn uniform(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^= mixed >> 31;
        ((mixed >> 11) + 1) as f64 / (1u64 << 53) as f64
    }

    fn normal(&mut self) -> f64 {
        (-2.0 * self.uniform().ln()).sqrt() * (TAU * self.uniform()).cos()
    }
}

fn encoded(name: &str, stereo: &[Vec<f64>; 2]) -> Result<Vec<u8>, Error> {
    let failed = |error| Error::Encoding(name.to_owned(), error);
    let serial = Noise::seeded(name).0 as i32;
    let mut encoder = VorbisEncoderBuilder::new_with_serial(
        NonZeroU32::new(RATE).expect("the rate is not zero"),
        NonZeroU8::new(2).expect("two channels"),
        Vec::new(),
        serial,
    )
    .bitrate_management_strategy(VorbisBitrateManagementStrategy::QualityVbr {
        target_quality: QUALITY,
    })
    .build()
    .map_err(failed)?;
    let samples: [Vec<f32>; 2] = stereo
        .each_ref()
        .map(|ear| ear.iter().map(|&sample| sample as f32).collect());
    for start in (0..samples[0].len()).step_by(BLOCK) {
        let end = (start + BLOCK).min(samples[0].len());
        encoder
            .encode_audio_block([&samples[0][start..end], &samples[1][start..end]])
            .map_err(failed)?;
    }
    encoder.finish().map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOUNDS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/sounds/sounds.toml");

    fn note(voice: VoiceName, pitch: &str) -> Note {
        Note {
            at: 0.0,
            voice,
            pitch: Pitch::Named(pitch.to_owned()),
            decay: None,
            hold: 0.2,
            attack: None,
            level: 1.0,
        }
    }

    #[test]
    fn pitches_are_named_as_notes_or_given_in_hertz() {
        let named = |name: &str| frequency("bell", &Pitch::Named(name.to_owned()));
        assert!((named("A4").unwrap() - 440.0).abs() < 1e-9);
        assert!((named("D5").unwrap() - 587.329_5).abs() < 1e-3);
        assert!((named("F#4").unwrap() - 369.994_4).abs() < 1e-3);
        assert!((named("Bb3").unwrap() - 233.081_9).abs() < 1e-3);
        assert!((frequency("bell", &Pitch::Hertz(100.0)).unwrap() - 100.0).abs() < 1e-9);
        for wrong in ["H4", "A", "A#", "Ax4", "A44"] {
            assert!(matches!(named(wrong), Err(Error::Pitch(..))), "{wrong}");
        }
    }

    #[test]
    fn a_sound_peaks_where_it_says_and_fades_to_nothing() {
        let sound = Sound {
            aliases: Vec::new(),
            repeat: 2,
            every: 0.2,
            room: DEFAULT_ROOM,
            peak: -12.0,
            notes: vec![note(VoiceName::Pluck, "D5"), note(VoiceName::Pad, "A3")],
        };
        let [left, right] = rendered("bell", &sound).unwrap();
        assert_eq!(left.len(), right.len());
        let peak = left
            .iter()
            .chain(&right)
            .fold(0.0, |peak: f64, sample| peak.max(sample.abs()));
        assert!((20.0 * peak.log10() + 12.0).abs() < 1e-6, "{peak}");
        assert!(left.last().unwrap().abs() < 1e-12 && right.last().unwrap().abs() < 1e-12);
        assert_ne!(left, right, "the room answers each ear its own way");
    }

    #[test]
    fn every_sound_is_written_with_its_other_names() {
        let out = std::env::temp_dir().join(format!("meridian-sound-theme-{}", std::process::id()));
        build(Path::new(SOUNDS), &out).unwrap();
        let table: BTreeMap<String, Sound> =
            toml::from_str(&fs::read_to_string(SOUNDS).unwrap()).unwrap();
        let stereo = out.join("Meridian/stereo");
        assert!(out.join("Meridian/index.theme").is_file());
        for (name, sound) in &table {
            let file = format!("{name}.oga");
            let written = fs::read(stereo.join(&file)).unwrap();
            let decoded = lewton::inside_ogg::OggStreamReader::new(io::Cursor::new(&written));
            let header = decoded.unwrap().ident_hdr;
            assert_eq!(
                (header.audio_channels, header.audio_sample_rate),
                (2, RATE),
                "{name}"
            );
            for alias in &sound.aliases {
                let link = fs::read_link(stereo.join(format!("{alias}.oga"))).unwrap();
                assert_eq!(link, Path::new(&file));
            }
        }
        fs::remove_dir_all(out).unwrap();
    }

    #[test]
    fn a_sound_is_encoded_whole_and_the_same_each_time() {
        let table: BTreeMap<String, Sound> =
            toml::from_str(&fs::read_to_string(SOUNDS).unwrap()).unwrap();
        let stereo = rendered("bell", &table["bell"]).unwrap();
        let written = encoded("bell", &stereo).unwrap();
        assert_eq!(written, encoded("bell", &stereo).unwrap());
        let mut decoded =
            lewton::inside_ogg::OggStreamReader::new(io::Cursor::new(&written)).unwrap();
        let mut frames = 0;
        while let Some(packet) = decoded.read_dec_packet_itl().unwrap() {
            frames += packet.len() / 2;
        }
        assert_eq!(frames, stereo[0].len());
    }
}
