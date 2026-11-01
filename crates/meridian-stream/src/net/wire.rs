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

/// What this end speaks.
pub const VERSION: u16 = 2;
pub const CODEC_H265: u32 = 1;

/// The part of a shard before its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShardHeader {
    pub number: u32,
    /// The picture it is predicted from: none for one on its own.
    pub refers_to: Option<u32>,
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
        out.push(u8::from(self.refers_to.is_some()));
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
        let refers = reader.u8()? != 0;
        let refers_to = reader.u32()?;
        Some((
            Self {
                number,
                refers_to: refers.then_some(refers_to),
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

/// What a client says of each picture, as soon as it has it or has given up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Report {
    /// The newest picture it has, with all it needs: none yet at the start.
    pub good: Option<u32>,
    /// The newest picture lost on the way, until it hears one that does not
    /// need it.
    pub lost: Option<u32>,
    /// Shards it got and missed so far.
    pub shards_got: u64,
    pub shards_missed: u64,
    /// The newest shard's times: when it was sent on the sender's clock, when
    /// it came on this one's.
    pub sent_us: u64,
    pub came_us: u64,
}

impl Report {
    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(REPORT);
        out.push(u8::from(self.good.is_some()) | u8::from(self.lost.is_some()) << 1);
        out.extend_from_slice(&self.good.unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&self.lost.unwrap_or(0).to_le_bytes());
        out.extend_from_slice(&self.shards_got.to_le_bytes());
        out.extend_from_slice(&self.shards_missed.to_le_bytes());
        out.extend_from_slice(&self.sent_us.to_le_bytes());
        out.extend_from_slice(&self.came_us.to_le_bytes());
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
            shards_missed: reader.u64()?,
            sent_us: reader.u64()?,
            came_us: reader.u64()?,
        })
    }
}

/// What must arrive, in order.
#[derive(Clone, PartialEq, Eq)]
pub enum Message {
    /// From the client, first.
    Hello {
        version: u16,
        codecs: u32,
        /// How its panel is turned, in degrees.
        turn: u16,
    },
    /// From the PC: the password is what it wants next.
    AskPassword,
    Password(Zeroizing<Vec<u8>>),
    /// From the PC: wrong, and how many tries are left.
    WrongPassword {
        left: u8,
    },
    /// From the PC: pictures follow, of this codec, this large, so many a second.
    Accepted {
        codec: u32,
        width: u32,
        height: u32,
        rate: u32,
    },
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
}

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Hello {
                version,
                codecs,
                turn,
            } => write!(f, "Hello {version} {codecs} {turn}"),
            Self::AskPassword => f.write_str("AskPassword"),
            Self::Password(_) => f.write_str("Password"),
            Self::WrongPassword { left } => write!(f, "WrongPassword {left}"),
            Self::Accepted {
                codec,
                width,
                height,
                rate,
            } => write!(f, "Accepted {codec} {width}x{height}@{rate}"),
            Self::Bye(why) => write!(f, "Bye {why}"),
            Self::Shape {
                look, bytes, last, ..
            } => write!(f, "Shape {look:x} {} {last}", bytes.len()),
            Self::ShowShape(look) => write!(f, "ShowShape {look:x}"),
            Self::HideShape => f.write_str("HideShape"),
            Self::PointerHeld(held) => write!(f, "PointerHeld {held}"),
        }
    }
}

impl Message {
    pub fn to_bytes(&self) -> Zeroizing<Vec<u8>> {
        let mut out = Zeroizing::new(Vec::with_capacity(64));
        match self {
            Self::Hello {
                version,
                codecs,
                turn,
            } => {
                out.push(0);
                out.extend_from_slice(&version.to_le_bytes());
                out.extend_from_slice(&codecs.to_le_bytes());
                out.extend_from_slice(&turn.to_le_bytes());
            }
            Self::AskPassword => out.push(1),
            Self::Password(password) => {
                out.push(2);
                out.extend_from_slice(password);
            }
            Self::WrongPassword { left } => {
                out.push(3);
                out.push(*left);
            }
            Self::Accepted {
                codec,
                width,
                height,
                rate,
            } => {
                out.push(4);
                out.extend_from_slice(&codec.to_le_bytes());
                out.extend_from_slice(&width.to_le_bytes());
                out.extend_from_slice(&height.to_le_bytes());
                out.extend_from_slice(&rate.to_le_bytes());
            }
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
            },
            1 => Self::AskPassword,
            2 => Self::Password(Zeroizing::new(reader.0.to_vec())),
            3 => Self::WrongPassword { left: reader.u8()? },
            4 => Self::Accepted {
                codec: reader.u32()?,
                width: reader.u32()?,
                height: reader.u32()?,
                rate: reader.u32()?,
            },
            5 => Self::Bye(String::from_utf8_lossy(reader.0).into_owned()),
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
    fn a_shard_reads_as_it_was_written() {
        let header = ShardHeader {
            number: 7,
            refers_to: Some(5),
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
            },
            Message::AskPassword,
            Message::Password(Zeroizing::new(b"secret".to_vec())),
            Message::WrongPassword { left: 2 },
            Message::Accepted {
                codec: CODEC_H265,
                width: 1800,
                height: 2880,
                rate: 90,
            },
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
