//! The device's vibration motor: an input device doing force feedback with
//! neither keys nor axes, which a gamepad that rumbles has. What it plays
//! follows what its driver can do: a driver with a profile here plays
//! clicks of samples worked out for its board, every other one pulses of
//! the effect its kind of driver takes best. Effects are uploaded once as
//! it is opened and played by the id the driver gave; one it had no room
//! for is uploaded as it is played.

use std::{
    f64::consts::{PI, TAU},
    fs,
    ops::RangeInclusive,
    os::fd::{AsRawFd, OwnedFd},
    path::{Path, PathBuf},
};

use tracing::warn;

use crate::haptics::Feel;

const EV_KEY: usize = 0x01;
const EV_ABS: usize = 0x03;
const EV_FF: u16 = 0x15;
const FF_RUMBLE: u16 = 0x50;
const FF_PERIODIC: u16 = 0x51;
const FF_CONSTANT: u16 = 0x52;
const FF_SINE: u16 = 0x5a;
const FF_CUSTOM: u16 = 0x5d;
const FF_GAIN: u16 = 0x60;
/// `EVIOCSFF`: `_IOW('E', 0x80, struct ff_effect)`, uploading an effect;
/// the struct is 48 bytes beside 64-bit pointers and 44 beside 32-bit ones.
#[cfg(target_pointer_width = "64")]
const EVIOCSFF: libc::Ioctl = 0x4030_4580;
#[cfg(target_pointer_width = "32")]
const EVIOCSFF: libc::Ioctl = 0x402c_4580;
const EVIOCRMFF: libc::Ioctl = 0x4004_4581;

/// A motor that only rumbles is most often one that spins, which takes
/// 20-40 ms to get going: no pulse on it is shorter.
const RUMBLE_SHORTEST: u16 = 30;
const RESONANCES: RangeInclusive<f64> = 50.0..=500.0;

/// The effect a driver plays a pulse with, the first it has of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wave {
    Periodic,
    Constant,
    Rumble,
}

/// What the motor plays: pulses of one wave, or, through a profile, its
/// own clicks for ticks beside buzzes of a wave.
#[derive(Debug, Clone, PartialEq)]
pub enum Drive {
    Pulses(Wave),
    Clicks { buzz: Wave, clicks: Clicks },
}

/// A board's clicks, as a profiled driver takes them in `custom_data`:
/// the code of the rate its samples are played at, the peak voltage of the
/// soft, the firm and the strong click in millivolts, and the samples.
#[derive(Debug, Clone, PartialEq)]
pub struct Clicks {
    rate: i16,
    millivolts: [i16; 3],
    samples: Vec<i16>,
}

struct Profile {
    name: &'static str,
    needs: &'static [u16],
    rate: (i16, f64),
    period: &'static str,
    tuning: Tuning,
}

const PROFILES: &[Profile] = &[Profile {
    name: "qcom-spmi-haptics",
    needs: &[FF_PERIODIC, FF_CUSTOM],
    // Pulse-code samples at 16 kHz, each the level at its moment.
    rate: (9, 16_000.0),
    period: "qcom,lra-period-us",
    tuning: Tuning {
        resonance: 165.0,
        millivolts: [3600, 5000, 6000],
        brake: 0.6,
    },
}];

#[derive(Debug, Clone, Copy, PartialEq)]
struct Tuning {
    resonance: f64,
    millivolts: [i16; 3],
    brake: f64,
}

impl Tuning {
    fn told(self, period: Option<u32>, property: impl Fn(&str) -> Option<String>) -> Self {
        let told = |key: &str| {
            let value = property(key)?;
            let parsed = value.trim().parse::<f64>().ok();
            if parsed.is_none() {
                warn!("the motor's {key} is not a number: {value:?}");
            }
            parsed
        };
        let within = |key: &str, value: Option<f64>, range: RangeInclusive<f64>| {
            value.filter(|value| {
                let fits = range.contains(value);
                if !fits {
                    warn!("the motor's {key} of {value} is past {range:?}");
                }
                fits
            })
        };
        let from_period = period
            .filter(|&period| period > 0)
            .map(|period| 1e6 / f64::from(period));
        let resonance = within("lra-period-us", from_period, RESONANCES)
            .or_else(|| {
                let key = "MERIDIAN_HAPTICS_RESONANCE_HZ";
                within(key, told(key), RESONANCES)
            })
            .unwrap_or(self.resonance);
        let keys = [
            "MERIDIAN_HAPTICS_SOFT_MV",
            "MERIDIAN_HAPTICS_FIRM_MV",
            "MERIDIAN_HAPTICS_STRONG_MV",
        ];
        let millivolts = std::array::from_fn(|at| {
            #[expect(clippy::cast_possible_truncation, reason = "within an i16")]
            within(keys[at], told(keys[at]), 0.0..=f64::from(i16::MAX))
                .map_or(self.millivolts[at], |millivolts| millivolts.round() as i16)
        });
        let key = "MERIDIAN_HAPTICS_BRAKE";
        let brake = within(key, told(key), 0.0..=1.0).unwrap_or(self.brake);
        Self {
            resonance,
            millivolts,
            brake,
        }
    }
}

impl Profile {
    fn clicks(&self, period: Option<u32>, property: impl Fn(&str) -> Option<String>) -> Clicks {
        let tuning = self.tuning.told(period, property);
        Clicks {
            rate: self.rate.0,
            millivolts: tuning.millivolts,
            samples: click(tuning.resonance, self.rate.1, tuning.brake),
        }
    }
}

/// A click for a motor ringing at `resonance` Hz, sampled at `rate` Hz:
/// two and a half cycles driven, rising from 0.7 of the most to all of it
/// over the first half-cycle, then a half-cycle at `brake` of the most
/// pushing against the motion, so it stops cleanly without ringing
/// on. Each sample from -127 to 127.
fn click(resonance: f64, rate: f64, brake: f64) -> Vec<i16> {
    let half = (0.5 * rate / resonance).round();
    let driven = (2.5 * rate / resonance).round();
    #[expect(clippy::cast_possible_truncation, reason = "clamped to a byte")]
    let level = |value: f64| value.round().clamp(-127.0, 127.0) as i16;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a few hundred samples"
    )]
    let (half_count, driven_count) = (half as u32, driven as u32);
    let drive = (0..driven_count).map(|n| {
        let n = f64::from(n);
        let rising = 0.7 + 0.3 * (n / half).min(1.0);
        level(127.0 * rising * (TAU * resonance * n / rate).sin())
    });
    // The way the last half-cycle driven went: the motor swings on the
    // other way, which the brake pushes against.
    let sign = if (TAU * resonance * driven / rate).cos() <= 0.0 {
        1.0
    } else {
        -1.0
    };
    let stop =
        (0..half_count).map(|m| level(sign * 127.0 * brake * (PI * f64::from(m) / half).sin()));
    drive.chain(stop).collect()
}

#[derive(Debug, Clone, PartialEq)]
enum Spec {
    Pulse(Wave, u16),
    Click {
        rate: i16,
        millivolts: i16,
        samples: Vec<i16>,
    },
}

/// What `drive` plays for `feel`. Clicks for ticks: soft for a key, so
/// fast typing stays within the driver's heat budget, firm for a control
/// or a gesture, strong for a long press. A pulse's length: a phone's
/// linear motor rings at about 170 Hz and barely moves for less than two
/// periods of it driven hard, so a tick is no shorter than 12 ms.
fn spec(drive: &Drive, feel: Feel) -> Spec {
    let wave = match drive {
        Drive::Clicks { buzz, clicks } => match feel {
            Feel::Key => return clicks.spec(0),
            Feel::Edge | Feel::Control => return clicks.spec(1),
            Feel::Press => return clicks.spec(2),
            Feel::Notification | Feel::Urgent => *buzz,
        },
        Drive::Pulses(wave) => *wave,
    };
    let length = match feel {
        Feel::Key => 12,
        Feel::Press | Feel::Edge | Feel::Control => 15,
        Feel::Notification => 150,
        Feel::Urgent => 400,
    };
    if wave == Wave::Rumble {
        Spec::Pulse(wave, length.max(RUMBLE_SHORTEST))
    } else {
        Spec::Pulse(wave, length)
    }
}

impl Clicks {
    fn spec(&self, kind: usize) -> Spec {
        Spec::Click {
            rate: self.rate,
            millivolts: self.millivolts[kind],
            samples: self.samples.clone(),
        }
    }
}

struct Effect {
    spec: Spec,
    id: Option<i16>,
    played: u64,
}

pub struct Motor {
    fd: OwnedFd,
    path: PathBuf,
    gain: bool,
    strength: f64,
    effects: Vec<Effect>,
    feels: Vec<(Feel, usize)>,
    plays: u64,
}

impl Motor {
    /// The motor at `path`, opened as `fd` and played as `drive` says,
    /// scaling by a gain of its own if `gain`, as strong as `strength` of
    /// the most; its descriptor back where it takes none of its effects.
    pub fn open(
        fd: OwnedFd,
        path: PathBuf,
        drive: &Drive,
        gain: bool,
        strength: f64,
    ) -> Result<Self, OwnedFd> {
        let mut motor = Self {
            fd,
            path,
            gain,
            strength: strength.clamp(0.0, 1.0),
            effects: Vec::new(),
            feels: Vec::new(),
            plays: 0,
        };
        for feel in Feel::ALL {
            let spec = spec(drive, feel);
            let at = if let Some(at) = motor.effects.iter().position(|effect| effect.spec == spec) {
                at
            } else {
                motor.effects.push(Effect {
                    spec,
                    id: None,
                    played: 0,
                });
                motor.effects.len() - 1
            };
            motor.feels.push((feel, at));
        }
        for at in 0..motor.effects.len() {
            match motor.upload(at, -1) {
                Ok(id) => motor.effects[at].id = Some(id),
                Err(error) => warn!(
                    "the motor at {} has no room for an effect until it plays: {error}",
                    motor.path.display()
                ),
            }
        }
        if motor.effects.iter().all(|effect| effect.id.is_none()) {
            return Err(motor.fd);
        }
        if gain {
            motor.set_strength(strength);
        }
        Ok(motor)
    }

    /// Plays `feel`, uploading its effect first where the driver has not
    /// got it.
    pub fn play(&mut self, feel: Feel) {
        let Some(at) = self.effect_of(feel) else {
            return;
        };
        let Some(id) = self.held(at) else {
            return;
        };
        self.plays += 1;
        self.effects[at].played = self.plays;
        self.write(id, 1, "start");
    }

    /// Stops `feel` playing.
    pub fn stop(&self, feel: Feel) {
        if let Some(id) = self.effect_of(feel).and_then(|at| self.effects[at].id) {
            self.write(id, 0, "stop");
        }
    }

    /// Has every feel as strong as `strength` of the most: by the driver's
    /// gain where it has one, else by its effects uploaded again weaker.
    pub fn set_strength(&mut self, strength: f64) {
        self.strength = strength.clamp(0.0, 1.0);
        if self.gain {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a share of the most, clamped"
            )]
            let gain = (self.strength * f64::from(u16::MAX)).round() as i32;
            if let Err(error) = write_event(&self.fd, FF_GAIN, gain) {
                warn!(
                    "the motor at {} keeps its gain: {error}",
                    self.path.display()
                );
            }
            return;
        }
        for at in 0..self.effects.len() {
            let Some(id) = self.effects[at].id else {
                continue;
            };
            if let Err(error) = self.upload(at, id) {
                warn!(
                    "the motor at {} keeps the strength of an effect: {error}",
                    self.path.display()
                );
            }
        }
    }

    /// Its device, to be given back to the seat.
    pub fn into_fd(self) -> OwnedFd {
        self.fd
    }

    fn effect_of(&self, feel: Feel) -> Option<usize> {
        self.feels
            .iter()
            .find(|&&(kind, _)| kind == feel)
            .map(|&(_, at)| at)
    }

    fn held(&mut self, at: usize) -> Option<i16> {
        if let Some(id) = self.effects[at].id {
            return Some(id);
        }
        let mut uploaded = self.upload(at, -1);
        let no_room = uploaded
            .as_ref()
            .err()
            .and_then(std::io::Error::raw_os_error)
            == Some(libc::ENOSPC);
        if no_room
            && let Some(oldest) = (0..self.effects.len())
                .filter(|&other| self.effects[other].id.is_some())
                .min_by_key(|&other| self.effects[other].played)
            && let Some(id) = self.effects[oldest].id
        {
            uploaded = erase(&self.fd, id).and_then(|()| {
                self.effects[oldest].id = None;
                self.upload(at, -1)
            });
        }
        match uploaded {
            Ok(id) => {
                self.effects[at].id = Some(id);
                Some(id)
            }
            Err(error) => {
                warn!(
                    "the motor at {} took no effect to play: {error}",
                    self.path.display()
                );
                None
            }
        }
    }

    fn upload(&self, at: usize, id: i16) -> std::io::Result<i16> {
        let strength = if self.gain { 1.0 } else { self.strength };
        // What a click's effect points at, kept until it is uploaded.
        let mut data = Vec::new();
        let mut effect = match &self.effects[at].spec {
            Spec::Pulse(wave, length) => {
                #[expect(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "a share of the most"
                )]
                let strong = (f64::from(u16::MAX) * strength).round() as u16;
                pulse(*wave, strong, *length)
            }
            Spec::Click {
                rate,
                millivolts,
                samples,
            } => {
                data.extend([*rate, *millivolts]);
                #[expect(clippy::cast_possible_truncation, reason = "a share of a byte")]
                data.extend(
                    samples
                        .iter()
                        .map(|&sample| (f64::from(sample) * strength).round() as i16),
                );
                custom(&data)
            }
        };
        effect.id = id;
        upload(&self.fd, &mut effect)?;
        Ok(effect.id)
    }

    fn write(&self, id: i16, value: i32, doing: &str) {
        let Ok(code) = u16::try_from(id) else {
            return;
        };
        if let Err(error) = write_event(&self.fd, code, value) {
            warn!(
                "the motor at {} did not {doing}: {error}",
                self.path.display()
            );
        }
    }
}

/// The node of the motor among the input devices under `class_input`, what
/// it plays and whether it has a gain of its own; the first by name where
/// there are several. `property` reads a udev property of a device by its
/// path under `class_input`, where a board tunes its clicks.
pub fn found(
    class_input: &Path,
    property: impl Fn(&Path, &str) -> Option<String>,
) -> Option<(PathBuf, Drive, bool)> {
    let mut nodes: Vec<PathBuf> = fs::read_dir(class_input)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("event"))
        })
        .collect();
    nodes.sort();
    nodes.into_iter().find_map(|node| {
        let read = |file: &str| fs::read_to_string(node.join("device").join(file));
        let capability = |kind: &str| read(&format!("capabilities/{kind}")).unwrap_or_default();
        let events = capability("ev");
        if !has(&events, usize::from(EV_FF)) || has(&events, EV_KEY) || has(&events, EV_ABS) {
            return None;
        }
        let feedback = capability("ff");
        let name = read("name").unwrap_or_default();
        let profile = PROFILES.iter().find(|profile| {
            profile.name == name.trim()
                && (profile.needs.iter()).all(|&bit| has(&feedback, usize::from(bit)))
        });
        let drive = match profile {
            Some(profile) => {
                let period = big_endian(&node.join("device/device/of_node").join(profile.period));
                let buzz = if has(&feedback, usize::from(FF_CONSTANT)) {
                    Wave::Constant
                } else {
                    wave(&feedback)?
                };
                Drive::Clicks {
                    buzz,
                    clicks: profile.clicks(period, |key| property(&node, key)),
                }
            }
            None => Drive::Pulses(wave(&feedback)?),
        };
        let gain = has(&feedback, usize::from(FF_GAIN));
        Some((Path::new("/dev/input").join(node.file_name()?), drive, gain))
    })
}

fn big_endian(path: &Path) -> Option<u32> {
    let bytes = fs::read(path).ok()?;
    Some(u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?))
}

fn wave(bitmap: &str) -> Option<Wave> {
    let has = |bit: u16| has(bitmap, usize::from(bit));
    if has(FF_PERIODIC) && has(FF_SINE) {
        Some(Wave::Periodic)
    } else if has(FF_CONSTANT) {
        Some(Wave::Constant)
    } else if has(FF_RUMBLE) {
        Some(Wave::Rumble)
    } else {
        None
    }
}

fn has(bitmap: &str, bit: usize) -> bool {
    let width = usize::BITS as usize;
    let words: Vec<&str> = bitmap.split_whitespace().collect();
    words
        .len()
        .checked_sub(1 + bit / width)
        .and_then(|at| u64::from_str_radix(words[at], 16).ok())
        .is_some_and(|word| word & (1 << (bit % width)) != 0)
}

fn pulse(wave: Wave, strength: u16, length: u16) -> libc::ff_effect {
    // The union after the effect's header, as `struct ff_effect` has it.
    let mut union = [0u8; 32];
    let signed = (strength / 2).to_ne_bytes();
    let type_ = match wave {
        Wave::Rumble => {
            union[0..2].copy_from_slice(&strength.to_ne_bytes());
            union[2..4].copy_from_slice(&strength.to_ne_bytes());
            FF_RUMBLE
        }
        Wave::Periodic => {
            union[0..2].copy_from_slice(&FF_SINE.to_ne_bytes());
            union[2..4].copy_from_slice(&10u16.to_ne_bytes());
            union[4..6].copy_from_slice(&signed);
            FF_PERIODIC
        }
        Wave::Constant => {
            union[0..2].copy_from_slice(&signed);
            FF_CONSTANT
        }
    };
    effect(type_, length, &union)
}

fn custom(data: &[i16]) -> libc::ff_effect {
    let mut union = [0u8; 32];
    union[0..2].copy_from_slice(&FF_CUSTOM.to_ne_bytes());
    union[4..6].copy_from_slice(&i16::MAX.to_ne_bytes());
    let length = u32::try_from(data.len()).unwrap_or(u32::MAX);
    union[20..24].copy_from_slice(&length.to_ne_bytes());
    let pointer = data.as_ptr().expose_provenance();
    union[24..24 + size_of::<usize>()].copy_from_slice(&pointer.to_ne_bytes());
    effect(FF_PERIODIC, 0, &union)
}

fn effect(type_: u16, length: u16, union: &[u8; 32]) -> libc::ff_effect {
    libc::ff_effect {
        type_,
        id: -1,
        direction: 0,
        trigger: libc::ff_trigger {
            button: 0,
            interval: 0,
        },
        replay: libc::ff_replay { length, delay: 0 },
        u: words(union),
    }
}

#[cfg(target_pointer_width = "64")]
fn words(bytes: &[u8; 32]) -> [u64; 4] {
    std::array::from_fn(|at| {
        let mut word = [0; 8];
        word.copy_from_slice(&bytes[at * 8..at * 8 + 8]);
        u64::from_ne_bytes(word)
    })
}

#[cfg(target_pointer_width = "32")]
fn words(bytes: &[u8; 32]) -> [u32; 7] {
    std::array::from_fn(|at| {
        let mut word = [0; 4];
        word.copy_from_slice(&bytes[at * 4..at * 4 + 4]);
        u32::from_ne_bytes(word)
    })
}

#[expect(unsafe_code, reason = "effects are uploaded by ioctl")]
fn upload(fd: &OwnedFd, effect: &mut libc::ff_effect) -> std::io::Result<()> {
    // SAFETY: EVIOCSFF reads and writes back a `struct ff_effect`, which
    // `effect` is, on a descriptor open for an evdev device. Its union holds
    // no pointer but a null one or, for custom data, one to samples the
    // caller keeps alive through the call, in which the driver copies them.
    if unsafe { libc::ioctl(fd.as_raw_fd(), EVIOCSFF, std::ptr::from_mut(effect)) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[expect(unsafe_code, reason = "effects are erased by ioctl")]
fn erase(fd: &OwnedFd, id: i16) -> std::io::Result<()> {
    // SAFETY: EVIOCRMFF takes the effect's id as its argument, by value.
    if unsafe { libc::ioctl(fd.as_raw_fd(), EVIOCRMFF, libc::c_long::from(id)) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn write_event(fd: &OwnedFd, code: u16, value: i32) -> std::io::Result<()> {
    let mut event = vec![0u8; size_of::<libc::input_event>()];
    let tail = event.len() - 8;
    event[tail..tail + 2].copy_from_slice(&EV_FF.to_ne_bytes());
    event[tail + 2..tail + 4].copy_from_slice(&code.to_ne_bytes());
    event[tail + 4..].copy_from_slice(&value.to_ne_bytes());
    rustix::io::write(fd, &event)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn bitmap(bits: &[u16]) -> String {
        let width = usize::BITS as usize;
        let mut words = vec![0u64; 2 + 0x7f / width];
        for &bit in bits {
            let bit = usize::from(bit);
            words[bit / width] |= 1 << (bit % width);
        }
        while words.len() > 1 && words.last() == Some(&0) {
            words.pop();
        }
        let written: Vec<String> = words.iter().rev().map(|word| format!("{word:x}")).collect();
        written.join(" ")
    }

    struct Sysfs {
        _root: tempfile::TempDir,
        class: PathBuf,
    }

    impl Sysfs {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let class = root.path().join("class/input");
            fs::create_dir_all(&class).unwrap();
            Self { _root: root, class }
        }

        fn device(&self, node: &str, name: &str, events: &[u16], feedback: &[u16]) -> PathBuf {
            let device = self.class.join(node).join("device");
            fs::create_dir_all(device.join("capabilities")).unwrap();
            fs::write(device.join("name"), format!("{name}\n")).unwrap();
            fs::write(device.join("capabilities/ev"), bitmap(events)).unwrap();
            fs::write(device.join("capabilities/ff"), bitmap(feedback)).unwrap();
            device
        }

        fn found(&self, properties: &[(&str, &str)]) -> Option<(PathBuf, Drive, bool)> {
            let properties: HashMap<&str, &str> = properties.iter().copied().collect();
            found(&self.class, |_, key| {
                properties.get(key).map(|value| (*value).to_owned())
            })
        }
    }

    #[test]
    fn a_capability_bitmap_is_read_word_by_word() {
        let feedback = bitmap(&[FF_RUMBLE, FF_PERIODIC, FF_SINE, FF_GAIN]);
        assert!(has(&feedback, 0x50));
        assert!(has(&feedback, 0x51));
        assert!(!has(&feedback, 0x52));
        assert!(!has(&feedback, 0x00));
        assert!(has("200001", 0x15));
        assert!(has("200001", 0));
        assert!(!has("200001", 1));
        assert!(!has("", 0));
    }

    #[test]
    fn the_motor_does_force_feedback_and_is_no_gamepad() {
        let sysfs = Sysfs::new();
        let rumble = [FF_RUMBLE];
        sysfs.device("event3", "Gamepad", &[0, 1, 3, EV_FF], &rumble);
        assert_eq!(sysfs.found(&[]), None);
        // Synchronization and force feedback, and another kind beside them.
        sysfs.device("event7", "pm8xxx-vibrator", &[0, 4, EV_FF], &rumble);
        assert_eq!(
            sysfs.found(&[]),
            Some((
                PathBuf::from("/dev/input/event7"),
                Drive::Pulses(Wave::Rumble),
                false
            ))
        );
        sysfs.device(
            "event7",
            "pm8xxx-vibrator",
            &[0, EV_FF],
            &[FF_RUMBLE, FF_GAIN],
        );
        assert_eq!(sysfs.found(&[]).map(|(_, _, gain)| gain), Some(true));
    }

    #[test]
    fn a_pulse_is_a_sine_else_a_constant_force_else_a_rumble() {
        let all = bitmap(&[FF_RUMBLE, FF_PERIODIC, FF_SINE, FF_CONSTANT]);
        assert_eq!(wave(&all), Some(Wave::Periodic));
        // A periodic effect is taken only in the waveforms the driver has.
        let no_sine = bitmap(&[FF_RUMBLE, FF_PERIODIC, FF_CONSTANT]);
        assert_eq!(wave(&no_sine), Some(Wave::Constant));
        assert_eq!(wave(&bitmap(&[FF_RUMBLE])), Some(Wave::Rumble));
        assert_eq!(wave(&bitmap(&[FF_GAIN])), None);
    }

    #[test]
    fn a_motor_that_only_rumbles_gets_ticks_long_enough_to_spin_up() {
        let rumble = Drive::Pulses(Wave::Rumble);
        let constant = Drive::Pulses(Wave::Constant);
        for feel in [Feel::Key, Feel::Press, Feel::Edge, Feel::Control] {
            assert_eq!(
                spec(&rumble, feel),
                Spec::Pulse(Wave::Rumble, RUMBLE_SHORTEST)
            );
            let Spec::Pulse(_, length) = spec(&constant, feel) else {
                panic!("no pulse for {feel:?}");
            };
            assert!((12..RUMBLE_SHORTEST).contains(&length), "{feel:?}");
        }
        assert_eq!(spec(&rumble, Feel::Urgent), Spec::Pulse(Wave::Rumble, 400));
    }

    const QCOM: &[u16] = &[FF_RUMBLE, FF_PERIODIC, FF_CONSTANT, FF_CUSTOM, FF_GAIN];

    #[test]
    fn a_profiled_driver_clicks_for_ticks_and_buzzes_for_the_rest() {
        let sysfs = Sysfs::new();
        sysfs.device("event2", "qcom-spmi-haptics", &[0, EV_FF], QCOM);
        let (_, drive, gain) = sysfs.found(&[]).expect("the motor");
        assert!(gain);
        let Drive::Clicks { buzz, clicks } = &drive else {
            panic!("no clicks: {drive:?}");
        };
        assert_eq!(*buzz, Wave::Constant);
        assert_eq!(clicks.rate, 9);
        assert_eq!(clicks.millivolts, [3600, 5000, 6000]);
        let millivolts = |feel| match spec(&drive, feel) {
            Spec::Click { millivolts, .. } => millivolts,
            Spec::Pulse(..) => panic!("{feel:?} buzzes"),
        };
        assert_eq!(millivolts(Feel::Key), 3600);
        assert_eq!(millivolts(Feel::Control), 5000);
        assert_eq!(millivolts(Feel::Edge), 5000);
        assert_eq!(millivolts(Feel::Press), 6000);
        assert_eq!(
            spec(&drive, Feel::Notification),
            Spec::Pulse(Wave::Constant, 150)
        );
        // Without custom effects, the driver plays what any driver does.
        sysfs.device(
            "event2",
            "qcom-spmi-haptics",
            &[0, EV_FF],
            &[FF_RUMBLE, FF_PERIODIC, FF_CONSTANT, FF_GAIN],
        );
        let (_, drive, _) = sysfs.found(&[]).expect("the motor");
        assert_eq!(drive, Drive::Pulses(Wave::Constant));
    }

    #[test]
    fn custom_effects_go_only_to_a_driver_with_a_profile() {
        let sysfs = Sysfs::new();
        sysfs.device("event2", "cs40l50", &[0, EV_FF], QCOM);
        let (_, drive, _) = sysfs.found(&[]).expect("the motor");
        assert_eq!(drive, Drive::Pulses(Wave::Constant));
        for feel in Feel::ALL {
            assert!(matches!(spec(&drive, feel), Spec::Pulse(..)), "{feel:?}");
        }
    }

    #[test]
    fn a_board_tunes_its_clicks_the_device_tree_first() {
        let sysfs = Sysfs::new();
        let device = sysfs.device("event2", "qcom-spmi-haptics", &[0, EV_FF], QCOM);
        let clicks = |properties: &[(&str, &str)]| match sysfs.found(properties) {
            Some((_, Drive::Clicks { clicks, .. }, _)) => clicks,
            other => panic!("no clicks: {other:?}"),
        };
        // 165 Hz by the profile, 290 samples at 16 kHz.
        assert_eq!(clicks(&[]).samples.len(), 290);
        let tuned = [
            ("MERIDIAN_HAPTICS_RESONANCE_HZ", "200"),
            ("MERIDIAN_HAPTICS_SOFT_MV", "4000"),
            ("MERIDIAN_HAPTICS_STRONG_MV", "nine"),
            ("MERIDIAN_HAPTICS_BRAKE", "0.5"),
        ];
        let by_udev = clicks(&tuned);
        assert_eq!(by_udev.samples, click(200.0, 16_000.0, 0.5));
        assert_eq!(by_udev.millivolts, [4000, 5000, 6000]);
        // The board's own period, 5880 us, over the property.
        let of_node = device.join("device/of_node");
        fs::create_dir_all(&of_node).unwrap();
        fs::write(of_node.join("qcom,lra-period-us"), 5880u32.to_be_bytes()).unwrap();
        let by_tree = clicks(&tuned);
        assert_eq!(by_tree.samples, click(1e6 / 5880.0, 16_000.0, 0.5));
        // One past what a motor rings at is left for the next.
        fs::write(of_node.join("qcom,lra-period-us"), 100u32.to_be_bytes()).unwrap();
        assert_eq!(clicks(&tuned).samples, by_udev.samples);
    }

    #[test]
    fn a_click_drives_two_and_a_half_cycles_and_brakes_against_the_swing() {
        let samples = click(165.0, 16_000.0, 0.6);
        assert_eq!(samples.len(), 290);
        let (driven, brake) = samples.split_at(242);
        assert_eq!(driven[0], 0);
        // Rising from 0.7 to all of the most over the first half-cycle.
        let first_peak = driven[..48].iter().copied().max().unwrap();
        assert!((100..=112).contains(&first_peak), "{first_peak}");
        assert_eq!(driven.iter().copied().max(), Some(127));
        assert_eq!(driven.iter().copied().min(), Some(-127));
        // The last half-cycle driven went up, so the brake pushes up too
        // against the swing down that follows, at 0.6 of the most.
        assert!(driven[242 - 24] > 100, "{}", driven[242 - 24]);
        assert!(brake.iter().all(|&sample| sample >= 0));
        assert_eq!(brake.iter().copied().max(), Some(76));
        assert!(samples.iter().all(|sample| (-127..=127).contains(sample)));
    }

    #[test]
    fn effects_are_laid_out_as_the_kernel_reads_them() {
        let effect = pulse(Wave::Rumble, 0xc000, 400);
        assert_eq!(effect.type_, FF_RUMBLE);
        assert_eq!(effect.id, -1);
        assert_eq!((effect.replay.delay, effect.replay.length), (0, 400));
        let first = effect.u[0].to_ne_bytes();
        assert_eq!(first[0..2], 0xc000u16.to_ne_bytes());
        assert_eq!(first[2..4], 0xc000u16.to_ne_bytes());
        let size = libc::Ioctl::try_from(size_of::<libc::ff_effect>()).unwrap();
        assert_eq!((EVIOCSFF >> 16) & 0x3fff, size);

        let data = [9i16, 3600, 0, 40, -40];
        let effect = custom(&data);
        assert_eq!((effect.type_, effect.replay.length), (FF_PERIODIC, 0));
        let bytes: Vec<u8> = effect
            .u
            .iter()
            .flat_map(|word| word.to_ne_bytes())
            .collect();
        assert_eq!(bytes[0..2], FF_CUSTOM.to_ne_bytes());
        assert_eq!(bytes[20..24], 5u32.to_ne_bytes());
        let pointer = usize::from_ne_bytes(bytes[24..24 + size_of::<usize>()].try_into().unwrap());
        assert_eq!(pointer, data.as_ptr().addr());
    }

    #[test]
    fn feels_share_effects_within_a_driver_s_room() {
        let sysfs = Sysfs::new();
        sysfs.device("event2", "qcom-spmi-haptics", &[0, EV_FF], QCOM);
        let (_, clicks, _) = sysfs.found(&[]).expect("the motor");
        for drive in [
            clicks,
            Drive::Pulses(Wave::Rumble),
            Drive::Pulses(Wave::Periodic),
        ] {
            let mut specs: Vec<Spec> = Vec::new();
            for feel in Feel::ALL {
                let spec = spec(&drive, feel);
                if !specs.contains(&spec) {
                    specs.push(spec);
                }
            }
            // Drivers have as few as eight effects for the whole device.
            assert!(specs.len() <= 5, "{drive:?}: {specs:?}");
        }
    }
}
