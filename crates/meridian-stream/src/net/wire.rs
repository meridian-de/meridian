//! What datagrams and messages hold. All little-endian.

use zeroize::Zeroizing;

/// The first byte of a datagram.
pub const KNOCK: u8 = 0;
pub const PAIR: u8 = 1;
pub const HANDSHAKE: u8 = 2;
pub const SEALED: u8 = 3;

/// The first byte inside a sealed datagram.
pub const SHARD: u8 = 1;
pub const CONTROL: u8 = 2;
pub const REPORT: u8 = 3;
pub const PING: u8 = 4;
pub const PONG: u8 = 5;
pub const INPUT: u8 = 6;
pub const INPUT_HEARD: u8 = 7;
pub const STEER: u8 = 8;
pub const AUDIO: u8 = 9;
pub const RUMBLE: u8 = 10;
pub const REPAIR: u8 = 11;

/// What this end speaks.
pub const VERSION: u16 = 8;
pub const CODEC_H265: u32 = 1;
pub const CODEC_H264: u32 = 2;

/// The part of a shard before its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShardHeader {
    pub number: u32,
    /// The picture it is predicted from: none for one on its own.
    pub refers_to: Option<u32>,
    /// Whether it is a frame already sent coded again finer, which no
    /// refresh of the display drew and none waits for.
    pub refines: bool,
    /// Whether it is sent again, asked for by the client.
    pub again: bool,
    /// How long the picture is.
    pub bytes: u32,
    pub index: u16,
    pub originals: u16,
    pub recovery: u16,
    /// When the frame was told and this was sent, on the sender's clock, in
    /// microseconds.
    pub told_us: u64,
    pub sent_us: u64,
    /// Through which input the PC had taken in when the frame was told, as one
    /// past its number: 0 for none yet.
    pub after_input: u32,
}

impl ShardHeader {
    pub const SIZE: usize = 1 + 4 + 1 + 4 + 4 + 2 + 2 + 2 + 8 + 8 + 4;

    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(SHARD);
        out.extend_from_slice(&self.number.to_le_bytes());
        out.push(
            u8::from(self.refers_to.is_some())
                | u8::from(self.refines) << 1
                | u8::from(self.again) << 2,
        );
        out.extend_from_slice(&self.refers_to.unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&self.bytes.to_le_bytes());
        out.extend_from_slice(&self.index.to_le_bytes());
        out.extend_from_slice(&self.originals.to_le_bytes());
        out.extend_from_slice(&self.recovery.to_le_bytes());
        out.extend_from_slice(&self.told_us.to_le_bytes());
        out.extend_from_slice(&self.sent_us.to_le_bytes());
        out.extend_from_slice(&self.after_input.to_le_bytes());
    }

    /// A shard's header and its bytes.
    pub fn read(plain: &[u8]) -> Option<(Self, &[u8])> {
        let mut reader = Reader(plain);
        if reader.u8()? != SHARD {
            return None;
        }
        let number = reader.u32()?;
        let kind = reader.u8()?;
        let refers_to = reader.u32()?;
        Some((
            Self {
                number,
                refers_to: (kind & 1 != 0).then_some(refers_to),
                refines: kind & 2 != 0,
                again: kind & 4 != 0,
                bytes: reader.u32()?,
                index: reader.u16()?,
                originals: reader.u16()?,
                recovery: reader.u16()?,
                told_us: reader.u64()?,
                sent_us: reader.u64()?,
                after_input: reader.u32()?,
            },
            reader.0,
        ))
    }
}

/// Shards of a picture a client asks for again, short of them while there
/// is still time for them to come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repair {
    pub number: u32,
    pub indices: Vec<u16>,
}

impl Repair {
    /// The most shards asked for at once: one datagram's worth.
    pub const MOST: usize = 256;

    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(REPAIR);
        out.extend_from_slice(&self.number.to_le_bytes());
        let indices = &self.indices[..self.indices.len().min(Self::MOST)];
        out.extend_from_slice(&(indices.len() as u16).to_le_bytes());
        for index in indices {
            out.extend_from_slice(&index.to_le_bytes());
        }
    }

    pub fn read(plain: &[u8]) -> Option<Self> {
        let mut reader = Reader(plain);
        if reader.u8()? != REPAIR {
            return None;
        }
        let number = reader.u32()?;
        let count = usize::from(reader.u16()?);
        if count > Self::MOST {
            return None;
        }
        let indices = (0..count).map(|_| reader.u16()).collect::<Option<_>>()?;
        Some(Self { number, indices })
    }
}

/// What a client says of each picture, as soon as it has it or has given up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Report {
    /// The newest picture it has, with all it needs: none yet at the start.
    pub good: Option<u32>,
    /// The newest picture lost on the way, until it hears one that does not
    /// need it.
    pub lost: Option<u32>,
    /// Shards so far: those that came, those lost on the way, those of a
    /// picture's own lost and made up for by its recovery shards, and those
    /// a picture given up on was short of.
    pub shards_got: u64,
    pub shards_lost: u64,
    pub shards_repaired: u64,
    pub shards_given_up: u64,
    /// The newest shard's times: when it was sent on the sender's clock, when
    /// it came on this one's.
    pub sent_us: u64,
    pub came_us: u64,
    /// How the picture last passed on arrived.
    pub arrival: Option<Arrival>,
}

/// How a picture's shards arrived, whether it was passed on or given up:
/// when the first to come was sent, on the sender's clock, when it and the
/// last came, on the receiver's, how many bytes the picture is and how many
/// of its shards came.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Arrival {
    pub number: u32,
    pub first_sent_us: u64,
    pub first_came_us: u64,
    pub last_came_us: u64,
    pub bytes: u32,
    pub shards: u16,
}

impl Report {
    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(REPORT);
        out.push(
            u8::from(self.good.is_some())
                | u8::from(self.lost.is_some()) << 1
                | u8::from(self.arrival.is_some()) << 2,
        );
        out.extend_from_slice(&self.good.unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&self.lost.unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&self.shards_got.to_le_bytes());
        out.extend_from_slice(&self.shards_lost.to_le_bytes());
        out.extend_from_slice(&self.shards_repaired.to_le_bytes());
        out.extend_from_slice(&self.shards_given_up.to_le_bytes());
        out.extend_from_slice(&self.sent_us.to_le_bytes());
        out.extend_from_slice(&self.came_us.to_le_bytes());
        let arrival = self.arrival.unwrap_or_default();
        out.extend_from_slice(&arrival.number.to_le_bytes());
        out.extend_from_slice(&arrival.first_sent_us.to_le_bytes());
        out.extend_from_slice(&arrival.first_came_us.to_le_bytes());
        out.extend_from_slice(&arrival.last_came_us.to_le_bytes());
        out.extend_from_slice(&arrival.bytes.to_le_bytes());
        out.extend_from_slice(&arrival.shards.to_le_bytes());
    }

    pub fn read(plain: &[u8]) -> Option<Self> {
        let mut reader = Reader(plain);
        if reader.u8()? != REPORT {
            return None;
        }
        let flags = reader.u8()?;
        let good = reader.u32()?;
        let lost = reader.u32()?;
        Some(Self {
            good: (flags & 1 != 0).then_some(good),
            lost: (flags & 2 != 0).then_some(lost),
            shards_got: reader.u64()?,
            shards_lost: reader.u64()?,
            shards_repaired: reader.u64()?,
            shards_given_up: reader.u64()?,
            sent_us: reader.u64()?,
            came_us: reader.u64()?,
            arrival: {
                let arrival = Arrival {
                    number: reader.u32()?,
                    first_sent_us: reader.u64()?,
                    first_came_us: reader.u64()?,
                    last_came_us: reader.u64()?,
                    bytes: reader.u32()?,
                    shards: reader.u16()?,
                };
                (flags & 4 != 0).then_some(arrival)
            },
        })
    }
}

/// The display a client asks of the PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WantedDisplay {
    /// Upright, in pixels.
    pub width: u32,
    pub height: u32,
    pub millihertz: u32,
    /// Pixels to a unit of layout, in 120ths.
    pub scale: u16,
}

impl WantedDisplay {
    fn write(self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&self.millihertz.to_le_bytes());
        out.extend_from_slice(&self.scale.to_le_bytes());
    }

    fn read(reader: &mut Reader<'_>) -> Option<Self> {
        Some(Self {
            width: reader.u32()?,
            height: reader.u32()?,
            millihertz: reader.u32()?,
            scale: reader.u16()?,
        })
    }
}

pub use meridian_paired::Quality;

fn quality_byte(quality: Quality) -> u8 {
    match quality {
        Quality::Automatic => 0,
        Quality::Sharper => 1,
        Quality::Faster => 2,
    }
}

fn quality_of(byte: u8) -> Option<Quality> {
    match byte {
        0 => Some(Quality::Automatic),
        1 => Some(Quality::Sharper),
        2 => Some(Quality::Faster),
        _ => None,
    }
}

/// Pictures of this codec, this large, so many a second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accepted {
    pub codec: u32,
    pub width: u32,
    pub height: u32,
    pub rate: u32,
    /// In degrees, how the pictures are turned for the client's panel: as it
    /// asked, or 0 where they are coded in the display's own rows.
    pub turn: u16,
    /// Whether the encoder's sharper and faster pictures differ; where they do
    /// not, it has one quality.
    pub qualities: bool,
}

/// What must arrive, in order.
#[derive(Clone, PartialEq)]
pub enum Message {
    /// From the client, first.
    Hello {
        version: u16,
        codecs: u32,
        /// How its panel is turned, in degrees.
        turn: u16,
        wanted: WantedDisplay,
        quality: Quality,
    },
    /// From the client: the display is to be this now.
    Fit(WantedDisplay),
    /// From the client: a few pictures, each on its own, and how long they take
    /// to encode, to see if the two machines keep up at this size.
    TryPictures,
    /// From the PC: how long a picture tried took to encode, in microseconds.
    EncodeTook(u32),
    /// From the PC: the password is what it wants next.
    AskPassword,
    /// From the PC: the password was right, and someone there is asked to allow
    /// this.
    AskingAtPc,
    Password(Zeroizing<Vec<u8>>),
    /// From the PC: wrong, and how many tries are left.
    WrongPassword {
        left: u8,
    },
    /// From the PC: pictures follow, as these.
    Accepted(Accepted),
    /// From the client: pictures from now on coded so, Sharper or Faster.
    Quality(Quality),
    /// From the client: its stream is not shown, and needs pictures only so
    /// many times a second, in thousandths, for a preview; none at all while
    /// that is 0. The sound is not heard meanwhile.
    Hidden(u32),
    /// From the client: its stream is shown again.
    Shown,
    /// Either way: this is the end, and why.
    Bye(String),
    /// From the PC: part of what the pointer looks like, packed. Told once for
    /// each look.
    Shape {
        look: u64,
        width: u16,
        height: u16,
        hotspot: (u16, u16),
        last: bool,
        bytes: Vec<u8>,
    },
    /// From the PC: the pointer looks like this.
    ShowShape(u64),
    /// From the PC: no pointer is shown.
    HideShape,
    /// From the PC: a window holds the pointer in place, and wants to hear of
    /// relative motion deltas instead of absolute position.
    PointerHeld(bool),
    /// From the client: a gamepad to make the same of.
    PadAdded(PadDescription),
    /// From the client: that gamepad is gone.
    PadGone(u8),
    /// Either way: how loud the client plays the PC's sound, set at this end.
    Volume(Level),
    /// Either way: how bright the client's screen is, from 0 to 1, set at this
    /// end.
    Brightness(f32),
}

/// A volume on the scale volume controls show, the cube root of a linear one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Level {
    pub volume: f32,
    pub muted: bool,
}

const MOST_VOLUME: f32 = 2.0;

/// As much of a gamepad's name as a device made on the PC can have, in bytes.
pub const MOST_PAD_NAME: usize = 78;

/// A gamepad, as the kernel tells of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PadDescription {
    pub pad: u8,
    pub name: String,
    pub ids: (u16, u16, u16, u16),
    pub keys: Vec<u16>,
    pub axes: Vec<PadAxis>,
    /// Whether it can rumble.
    pub rumble: bool,
}

/// How hard a gamepad is to rumble now, from the PC: nothing for not at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rumble {
    pub pad: u8,
    pub strong: u16,
    pub weak: u16,
}

impl Rumble {
    pub fn to_bytes(self) -> [u8; 6] {
        let (strong, weak) = (self.strong.to_le_bytes(), self.weak.to_le_bytes());
        [RUMBLE, self.pad, strong[0], strong[1], weak[0], weak[1]]
    }

    pub fn read(plain: &[u8]) -> Option<Self> {
        let mut reader = Reader(plain);
        if reader.u8()? != RUMBLE {
            return None;
        }
        Some(Self {
            pad: reader.u8()?,
            strong: reader.u16()?,
            weak: reader.u16()?,
        })
    }
}

/// One of its axes, and where it rests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PadAxis {
    pub code: u16,
    pub value: i32,
    pub minimum: i32,
    pub maximum: i32,
    pub fuzz: i32,
    pub flat: i32,
    pub resolution: i32,
}

fn readable(said: &[u8]) -> String {
    String::from_utf8_lossy(said)
        .chars()
        .filter(|character| !character.is_control())
        .collect()
}

impl PadDescription {
    fn write(&self, out: &mut Vec<u8>) {
        out.push(self.pad);
        let name = &self.name.as_bytes()[..self.name.len().min(MOST_PAD_NAME)];
        out.push(name.len() as u8);
        out.extend_from_slice(name);
        for id in [self.ids.0, self.ids.1, self.ids.2, self.ids.3] {
            out.extend_from_slice(&id.to_le_bytes());
        }
        out.extend_from_slice(&(self.keys.len() as u16).to_le_bytes());
        for key in &self.keys {
            out.extend_from_slice(&key.to_le_bytes());
        }
        out.push(self.axes.len() as u8);
        for axis in &self.axes {
            out.extend_from_slice(&axis.code.to_le_bytes());
            for value in [
                axis.value,
                axis.minimum,
                axis.maximum,
                axis.fuzz,
                axis.flat,
                axis.resolution,
            ] {
                out.extend_from_slice(&value.to_le_bytes());
            }
        }
        out.push(u8::from(self.rumble));
    }

    fn read(reader: &mut Reader<'_>) -> Option<Self> {
        let pad = reader.u8()?;
        let name_length = usize::from(reader.u8()?);
        if reader.0.len() < name_length {
            return None;
        }
        let (name, rest) = reader.0.split_at(name_length);
        reader.0 = rest;
        let name = readable(name);
        let ids = (reader.u16()?, reader.u16()?, reader.u16()?, reader.u16()?);
        let keys = (0..reader.u16()?)
            .map(|_| reader.u16())
            .collect::<Option<Vec<_>>>()?;
        let axes = (0..reader.u8()?)
            .map(|_| {
                Some(PadAxis {
                    code: reader.u16()?,
                    value: reader.u32()?.cast_signed(),
                    minimum: reader.u32()?.cast_signed(),
                    maximum: reader.u32()?.cast_signed(),
                    fuzz: reader.u32()?.cast_signed(),
                    flat: reader.u32()?.cast_signed(),
                    resolution: reader.u32()?.cast_signed(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            pad,
            name,
            ids,
            keys,
            axes,
            rumble: reader.u8()? != 0,
        })
    }
}

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Hello {
                version,
                codecs,
                turn,
                wanted,
                quality,
            } => write!(f, "Hello {version} {codecs} {turn} {wanted:?} {quality:?}"),
            Self::Fit(wanted) => write!(f, "Fit {wanted:?}"),
            Self::TryPictures => f.write_str("TryPictures"),
            Self::EncodeTook(took) => write!(f, "EncodeTook {took}"),
            Self::AskPassword => f.write_str("AskPassword"),
            Self::AskingAtPc => f.write_str("AskingAtPc"),
            Self::Password(_) => f.write_str("Password"),
            Self::WrongPassword { left } => write!(f, "WrongPassword {left}"),
            Self::Accepted(accepted) => write!(f, "{accepted:?}"),
            Self::Quality(quality) => write!(f, "Quality {quality:?}"),
            Self::Hidden(millihertz) => write!(f, "Hidden {millihertz}"),
            Self::Shown => f.write_str("Shown"),
            Self::Bye(why) => write!(f, "Bye {why}"),
            Self::Shape {
                look, bytes, last, ..
            } => write!(f, "Shape {look:x} {} {last}", bytes.len()),
            Self::ShowShape(look) => write!(f, "ShowShape {look:x}"),
            Self::HideShape => f.write_str("HideShape"),
            Self::PointerHeld(held) => write!(f, "PointerHeld {held}"),
            Self::PadAdded(pad) => write!(f, "PadAdded {} {}", pad.pad, pad.name),
            Self::PadGone(pad) => write!(f, "PadGone {pad}"),
            Self::Volume(level) => write!(f, "Volume {level:?}"),
            Self::Brightness(level) => write!(f, "Brightness {level}"),
        }
    }
}

impl Message {
    #[expect(clippy::too_many_lines, reason = "a branch for each kind of message")]
    pub fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let mut out = Zeroizing::new(Vec::with_capacity(64));
        match self {
            Self::Fit(wanted) => {
                out.push(20);
                wanted.write(&mut out);
            }
            Self::TryPictures => out.push(22),
            Self::EncodeTook(took) => {
                out.push(21);
                out.extend_from_slice(&took.to_le_bytes());
            }
            Self::Hello {
                version,
                codecs,
                turn,
                wanted,
                quality,
            } => {
                out.push(0);
                out.extend_from_slice(&version.to_le_bytes());
                out.extend_from_slice(&codecs.to_le_bytes());
                out.extend_from_slice(&turn.to_le_bytes());
                wanted.write(&mut out);
                out.push(quality_byte(*quality));
            }
            Self::AskPassword => out.push(1),
            Self::AskingAtPc => out.push(23),
            Self::Password(password) => {
                out.push(2);
                out.extend_from_slice(password);
            }
            Self::WrongPassword { left } => {
                out.push(3);
                out.push(*left);
            }
            Self::Accepted(accepted) => {
                out.push(4);
                out.extend_from_slice(&accepted.codec.to_le_bytes());
                out.extend_from_slice(&accepted.width.to_le_bytes());
                out.extend_from_slice(&accepted.height.to_le_bytes());
                out.extend_from_slice(&accepted.rate.to_le_bytes());
                out.extend_from_slice(&accepted.turn.to_le_bytes());
                out.push(u8::from(accepted.qualities));
            }
            Self::Quality(quality) => {
                out.push(24);
                out.push(quality_byte(*quality));
            }
            Self::Hidden(millihertz) => {
                out.push(25);
                out.extend_from_slice(&millihertz.to_le_bytes());
            }
            Self::Shown => out.push(26),
            Self::Bye(why) => {
                out.push(5);
                out.extend_from_slice(why.as_bytes());
            }
            Self::Shape {
                look,
                width,
                height,
                hotspot,
                last,
                bytes,
            } => {
                out.push(6);
                out.extend_from_slice(&look.to_le_bytes());
                out.extend_from_slice(&width.to_le_bytes());
                out.extend_from_slice(&height.to_le_bytes());
                out.extend_from_slice(&hotspot.0.to_le_bytes());
                out.extend_from_slice(&hotspot.1.to_le_bytes());
                out.push(u8::from(*last));
                out.extend_from_slice(bytes);
            }
            Self::ShowShape(look) => {
                out.push(7);
                out.extend_from_slice(&look.to_le_bytes());
            }
            Self::HideShape => out.push(8),
            Self::PointerHeld(held) => {
                out.push(9);
                out.push(u8::from(*held));
            }
            Self::PadAdded(pad) => {
                out.push(10);
                pad.write(&mut out);
            }
            Self::PadGone(pad) => {
                out.push(11);
                out.push(*pad);
            }
            Self::Volume(level) => {
                out.push(12);
                out.extend_from_slice(&level.volume.to_bits().to_le_bytes());
                out.push(u8::from(level.muted));
            }
            Self::Brightness(level) => {
                out.push(13);
                out.extend_from_slice(&level.to_bits().to_le_bytes());
            }
        }
        out
    }

    pub fn read(bytes: &[u8]) -> Option<Self> {
        let mut reader = Reader(bytes);
        Some(match reader.u8()? {
            0 => Self::Hello {
                version: reader.u16()?,
                codecs: reader.u32()?,
                turn: reader.u16()?,
                wanted: WantedDisplay::read(&mut reader)?,
                quality: quality_of(reader.u8()?)?,
            },
            20 => Self::Fit(WantedDisplay::read(&mut reader)?),
            21 => Self::EncodeTook(reader.u32()?),
            22 => Self::TryPictures,
            23 => Self::AskingAtPc,
            24 => Self::Quality(quality_of(reader.u8()?)?),
            25 => Self::Hidden(reader.u32()?),
            26 => Self::Shown,
            1 => Self::AskPassword,
            2 => Self::Password(Zeroizing::new(reader.0.to_vec())),
            3 => Self::WrongPassword { left: reader.u8()? },
            4 => Self::Accepted(Accepted {
                codec: reader.u32()?,
                width: reader.u32()?,
                height: reader.u32()?,
                rate: reader.u32()?,
                turn: reader.u16()?,
                qualities: reader.u8()? != 0,
            }),
            5 => Self::Bye(readable(reader.0)),
            6 => Self::Shape {
                look: reader.u64()?,
                width: reader.u16()?,
                height: reader.u16()?,
                hotspot: (reader.u16()?, reader.u16()?),
                last: reader.u8()? != 0,
                bytes: reader.0.to_vec(),
            },
            7 => Self::ShowShape(reader.u64()?),
            8 => Self::HideShape,
            9 => Self::PointerHeld(reader.u8()? != 0),
            10 => Self::PadAdded(PadDescription::read(&mut reader)?),
            11 => Self::PadGone(reader.u8()?),
            12 => Self::Volume(Level {
                volume: Some(f32::from_bits(reader.u32()?))
                    .filter(|volume| (0.0..=MOST_VOLUME).contains(volume))?,
                muted: reader.u8()? != 0,
            }),
            13 => Self::Brightness(
                Some(f32::from_bits(reader.u32()?)).filter(|level| (0.0..=1.0).contains(level))?,
            ),
            _ => return None,
        })
    }
}

/// Reads fields off the front of some bytes.
pub struct Reader<'a>(pub &'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*head)
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.take::<1>().map(|[byte]| byte)
    }

    pub fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_le_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_brightness_past_either_end_is_not_read() {
        for level in [f32::NAN, -0.1, 1.5] {
            let bytes = Message::Brightness(level).to_bytes();
            assert_eq!(Message::read(&bytes), None, "{level}");
        }
    }

    #[test]
    fn a_volume_no_control_has_is_not_read() {
        for volume in [f32::NAN, -0.5, 3.0] {
            let bytes = Message::Volume(Level {
                volume,
                muted: false,
            })
            .to_bytes();
            assert_eq!(Message::read(&bytes), None, "{volume}");
        }
    }

    #[test]
    fn a_repair_reads_as_it_was_written_and_asks_for_so_many_at_most() {
        let repair = Repair {
            number: 41,
            indices: vec![3, 9, 200],
        };
        let mut out = Vec::new();
        repair.write(&mut out);
        assert_eq!(Repair::read(&out), Some(repair));
        let mut out = vec![REPAIR, 0, 0, 0, 0];
        out.extend_from_slice(&(Repair::MOST as u16 + 1).to_le_bytes());
        out.resize(out.len() + 2 * (Repair::MOST + 1), 0);
        assert_eq!(Repair::read(&out), None);
    }

    #[test]
    fn a_shard_reads_as_it_was_written() {
        let header = ShardHeader {
            number: 7,
            refers_to: Some(5),
            refines: true,
            again: true,
            bytes: 1234,
            index: 3,
            originals: 4,
            recovery: 2,
            told_us: 99,
            sent_us: 100,
            after_input: 12,
        };
        let mut out = Vec::new();
        header.write(&mut out);
        assert_eq!(out.len(), ShardHeader::SIZE);
        out.extend_from_slice(b"bytes");
        assert_eq!(ShardHeader::read(&out), Some((header, &b"bytes"[..])));
    }

    #[test]
    fn a_report_says_nothing_it_does_not_know() {
        let report = Report {
            good: None,
            lost: Some(9),
            shards_got: 10,
            shards_lost: 3,
            shards_repaired: 2,
            shards_given_up: 1,
            arrival: Some(Arrival {
                number: 8,
                first_sent_us: 1000,
                first_came_us: 3000,
                last_came_us: 4500,
                bytes: 20_000,
                shards: 13,
            }),
            ..Report::default()
        };
        let mut out = Vec::new();
        report.write(&mut out);
        assert_eq!(Report::read(&out), Some(report));
    }

    #[test]
    fn a_message_of_any_kind_comes_back() {
        for message in [
            Message::Hello {
                version: VERSION,
                codecs: CODEC_H265,
                turn: 270,
                wanted: WantedDisplay {
                    width: 2880,
                    height: 1800,
                    millihertz: 90_050,
                    scale: 240,
                },
                quality: Quality::Faster,
            },
            Message::Fit(WantedDisplay {
                width: 1440,
                height: 900,
                millihertz: 60_000,
                scale: 120,
            }),
            Message::TryPictures,
            Message::EncodeTook(7000),
            Message::AskPassword,
            Message::AskingAtPc,
            Message::Password(Zeroizing::new(b"secret".to_vec())),
            Message::WrongPassword { left: 2 },
            Message::Accepted(Accepted {
                codec: CODEC_H265,
                width: 1800,
                height: 2880,
                rate: 90,
                turn: 270,
                qualities: true,
            }),
            Message::Quality(Quality::Sharper),
            Message::Hidden(4000),
            Message::Shown,
            Message::Bye("over".to_owned()),
            Message::Shape {
                look: 9,
                width: 24,
                height: 32,
                hotspot: (1, 2),
                last: true,
                bytes: vec![1, 2, 3],
            },
            Message::ShowShape(9),
            Message::HideShape,
            Message::PointerHeld(true),
            Message::PadAdded(PadDescription {
                pad: 3,
                name: "Pad".to_owned(),
                ids: (3, 0x45e, 0x28e, 1),
                keys: vec![304, 305],
                axes: vec![PadAxis {
                    code: 0,
                    value: -1,
                    minimum: -32768,
                    maximum: 32767,
                    fuzz: 16,
                    flat: 128,
                    resolution: 2,
                }],
                rumble: true,
            }),
            Message::PadGone(3),
            Message::Volume(Level {
                volume: 0.25,
                muted: true,
            }),
            Message::Brightness(0.5),
        ] {
            assert_eq!(Message::read(&message.to_bytes()), Some(message));
        }
    }

    #[test]
    fn a_debug_print_hides_the_password() {
        let said = format!(
            "{:?}",
            Message::Password(Zeroizing::new(b"secret".to_vec()))
        );
        assert!(!said.contains("secret"));
    }

    #[test]
    fn a_cut_message_is_refused() {
        assert_eq!(Message::read(&[0, 1]), None);
        assert_eq!(Report::read(&[REPORT, 0, 1]), None);
    }
}
