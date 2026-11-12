//! The device's vibration motor: an input device that does nothing but
//! force feedback, as a phone's motor is, set apart from a gamepad that
//! rumbles too. Its effects are uploaded once as it is opened, one for
//! each pulse the feels need, and played as asked.

use std::{
    fs,
    os::fd::{AsRawFd, OwnedFd},
    path::{Path, PathBuf},
};

use tracing::warn;

use crate::haptics::Feel;

const EV_SYN: usize = 0x00;
const EV_FF: u16 = 0x15;
const FF_RUMBLE: u16 = 0x50;
const FF_PERIODIC: u16 = 0x51;
const FF_CONSTANT: u16 = 0x52;
const FF_SINE: u16 = 0x5a;
const FF_GAIN: u16 = 0x60;
/// `EVIOCSFF`: `_IOW('E', 0x80, struct ff_effect)`, uploading an effect;
/// the struct is 48 bytes beside 64-bit pointers and 44 beside 32-bit ones.
#[cfg(target_pointer_width = "64")]
const EVIOCSFF: libc::Ioctl = 0x4030_4580;
#[cfg(target_pointer_width = "32")]
const EVIOCSFF: libc::Ioctl = 0x402c_4580;

/// How a driver makes its motor go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wave {
    Rumble,
    Periodic,
    Constant,
}

/// How strong a feel's pulse is, of the most, and how long, in
/// milliseconds. A phone's linear motor rings at about 170 Hz and barely
/// moves for less than two periods of it driven hard, so a tick is no
/// shorter than 12 ms and at full strength.
fn pulse(feel: Feel) -> (u16, u16) {
    match feel {
        Feel::Key => (0xffff, 12),
        Feel::Press | Feel::Edge | Feel::Control => (0xffff, 15),
        Feel::Notification => (0xffff, 150),
        Feel::Urgent => (0xffff, 400),
    }
}

pub struct Motor {
    fd: OwnedFd,
    path: PathBuf,
    wave: Wave,
    gain: bool,
    effects: Vec<(Feel, i16)>,
}

impl Motor {
    /// The motor at `path`, opened as `fd` and driven as `wave` says,
    /// scaling by a gain of its own if `gain`, with its effects uploaded
    /// and as strong as `strength` of the most; its descriptor back where
    /// it takes none.
    pub fn open(
        fd: OwnedFd,
        path: PathBuf,
        wave: Wave,
        gain: bool,
        strength: f64,
    ) -> Result<Self, OwnedFd> {
        let mut motor = Self {
            fd,
            path,
            wave,
            gain,
            effects: Vec::new(),
        };
        let mut refused = Vec::new();
        for feel in Feel::ALL {
            let shared = motor
                .effects
                .iter()
                .find(|&&(kind, _)| pulse(kind) == pulse(feel))
                .map(|&(_, id)| id);
            if let Some(id) = shared {
                motor.effects.push((feel, id));
            } else if !refused.contains(&pulse(feel)) {
                match motor.upload(feel, -1, 1.0) {
                    Ok(id) => motor.effects.push((feel, id)),
                    Err(error) => {
                        warn!(
                            "the motor at {} takes no effect for {}: {error}",
                            motor.path.display(),
                            feel.name()
                        );
                        refused.push(pulse(feel));
                    }
                }
            }
        }
        if motor.effects.is_empty() {
            return Err(motor.fd);
        }
        motor.set_strength(strength);
        Ok(motor)
    }

    /// Plays `feel`.
    pub fn play(&self, feel: Feel) {
        self.write(feel, 1, "start");
    }

    /// Stops `feel` playing.
    pub fn stop(&self, feel: Feel) {
        self.write(feel, 0, "stop");
    }

    /// Has every feel as strong as `strength` of the most: by the driver's
    /// gain where it has one, else by its effects uploaded again weaker.
    pub fn set_strength(&mut self, strength: f64) {
        let strength = strength.clamp(0.0, 1.0);
        if self.gain {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "a share of the most, clamped"
            )]
            let gain = (strength * f64::from(u16::MAX)).round() as i32;
            if let Err(error) = write_event(&self.fd, FF_GAIN, gain) {
                warn!(
                    "the motor at {} keeps its gain: {error}",
                    self.path.display()
                );
            }
            return;
        }
        let mut uploaded = Vec::new();
        for &(feel, id) in &self.effects {
            if uploaded.contains(&id) {
                continue;
            }
            uploaded.push(id);
            if let Err(error) = self.upload(feel, id, strength) {
                warn!(
                    "the motor at {} keeps the strength of {}: {error}",
                    self.path.display(),
                    feel.name()
                );
            }
        }
    }

    /// Its device, to be given back to the seat.
    pub fn into_fd(self) -> OwnedFd {
        self.fd
    }

    fn upload(&self, feel: Feel, id: i16, strength: f64) -> std::io::Result<i16> {
        let (most, length) = pulse(feel);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a share of a strength"
        )]
        let strong = (f64::from(most) * strength).round() as u16;
        let mut effect = effect(self.wave, strong, length);
        effect.id = id;
        upload(&self.fd, &mut effect)?;
        Ok(effect.id)
    }

    fn write(&self, feel: Feel, value: i32, doing: &str) {
        let Some(code) = self
            .effects
            .iter()
            .find(|&&(kind, _)| kind == feel)
            .and_then(|&(_, id)| u16::try_from(id).ok())
        else {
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

/// The node of the input device under `class_input` that does force
/// feedback alone, how it is driven and whether it has a gain of its own;
/// the first by name where there are several.
pub fn found(class_input: &Path) -> Option<(PathBuf, Wave, bool)> {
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
        let capability = |kind: &str| {
            fs::read_to_string(node.join("device/capabilities").join(kind)).unwrap_or_default()
        };
        let events = capability("ev");
        let only_feedback =
            (0..64).all(|bit| has(&events, bit) == (bit == EV_SYN || bit == usize::from(EV_FF)));
        if !only_feedback {
            return None;
        }
        let feedback = capability("ff");
        let wave = wave(&feedback)?;
        let gain = has(&feedback, usize::from(FF_GAIN));
        Some((Path::new("/dev/input").join(node.file_name()?), wave, gain))
    })
}

fn wave(bitmap: &str) -> Option<Wave> {
    [
        (FF_RUMBLE, Wave::Rumble),
        (FF_PERIODIC, Wave::Periodic),
        (FF_CONSTANT, Wave::Constant),
    ]
    .into_iter()
    .find(|&(bit, _)| has(bitmap, usize::from(bit)))
    .map(|(_, wave)| wave)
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

fn effect(wave: Wave, strength: u16, length: u16) -> libc::ff_effect {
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
    libc::ff_effect {
        type_,
        id: -1,
        direction: 0,
        trigger: libc::ff_trigger {
            button: 0,
            interval: 0,
        },
        replay: libc::ff_replay { length, delay: 0 },
        u: words(&union),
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
    // `effect` is, on a descriptor open for an evdev device; its union
    // holds no pointer but a null one.
    if unsafe { libc::ioctl(fd.as_raw_fd(), EVIOCSFF, std::ptr::from_mut(effect)) } < 0 {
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
    use super::*;

    #[test]
    fn a_capability_bitmap_is_read_word_by_word() {
        // Rumble, periodic, constant and a few more, in the second word.
        let feedback = if usize::BITS == 64 {
            "107030000 0"
        } else {
            "7030000 0 0"
        };
        assert!(has(feedback, 0x50));
        assert!(has(feedback, 0x51));
        assert!(!has(feedback, 0x00));
        assert_eq!(wave(feedback), Some(Wave::Rumble));
        let periodic = if usize::BITS == 64 {
            "20000 0"
        } else {
            "20000 0 0"
        };
        assert_eq!(wave(periodic), Some(Wave::Periodic));
        assert_eq!(wave("0"), None);
        // Synchronization and force feedback, all in the first word.
        assert!(has("200001", 0x15));
        assert!(has("200001", 0));
        assert!(!has("200001", 1));
        assert!(!has("", 0));
    }

    #[test]
    fn the_motor_is_the_device_doing_force_feedback_alone() {
        let sysfs = tempfile::tempdir().unwrap();
        let class = sysfs.path().join("class/input");
        let device = |node: &str, ev: &str, ff: &str| {
            let capabilities = class.join(node).join("device/capabilities");
            fs::create_dir_all(&capabilities).unwrap();
            fs::write(capabilities.join("ev"), ev).unwrap();
            fs::write(capabilities.join("ff"), ff).unwrap();
        };
        let (rumble, with_gain) = if usize::BITS == 64 {
            ("10000 0", "100010000 0")
        } else {
            ("10000 0 0", "1 10000 0 0")
        };
        // A gamepad rumbles too, but has keys and axes.
        device("event3", "20000b", rumble);
        assert_eq!(found(&class), None);
        device("event7", "200001", rumble);
        assert_eq!(
            found(&class),
            Some((PathBuf::from("/dev/input/event7"), Wave::Rumble, false))
        );
        device("event7", "200001", with_gain);
        assert_eq!(
            found(&class),
            Some((PathBuf::from("/dev/input/event7"), Wave::Rumble, true))
        );
    }

    #[test]
    fn feels_of_one_pulse_share_an_effect() {
        let shapes: Vec<_> = Feel::ALL.into_iter().map(pulse).collect();
        let mut distinct = shapes.clone();
        distinct.sort_unstable();
        distinct.dedup();
        // Drivers have as few as eight effects for the whole device.
        assert!(distinct.len() <= 4, "{shapes:?}");
        for (strength, length) in shapes {
            assert!(length >= 12 && strength == u16::MAX);
        }
    }

    #[test]
    fn an_effect_is_laid_out_as_the_kernel_reads_it() {
        let effect = effect(Wave::Rumble, 0xc000, 400);
        assert_eq!(effect.type_, FF_RUMBLE);
        assert_eq!(effect.id, -1);
        assert_eq!((effect.replay.delay, effect.replay.length), (0, 400));
        let first = effect.u[0].to_ne_bytes();
        assert_eq!(first[0..2], 0xc000u16.to_ne_bytes());
        assert_eq!(first[2..4], 0xc000u16.to_ne_bytes());
        let size = libc::Ioctl::try_from(size_of::<libc::ff_effect>()).unwrap();
        assert_eq!((EVIOCSFF >> 16) & 0x3fff, size);
    }
}
