//! What the pointer looks like on its way to the client: told once for each
//! look, packed, since most of a pointer's picture is nothing at all.

use super::wire::Message;

/// What fits a datagram within the 1280-byte minimum MTU with headers and sealing.
const PART: usize = 1100;
const PIXEL: usize = 4;
const MAX_SIDE: u16 = 1024;

/// A picture of the pointer in 32-bit pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub width: u16,
    pub height: u16,
    pub hotspot: (u16, u16),
    pub pixels: Vec<u8>,
}

impl Look {
    /// What tells this look from another.
    pub fn id(&self) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let mut add = |bytes: &[u8]| {
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        };
        add(&self.width.to_le_bytes());
        add(&self.height.to_le_bytes());
        add(&self.hotspot.0.to_le_bytes());
        add(&self.hotspot.1.to_le_bytes());
        add(&self.pixels);
        hash
    }

    /// The messages that tell it.
    pub fn messages(&self) -> Vec<Message> {
        let packed = pack(&self.pixels);
        let look = self.id();
        let parts: Vec<&[u8]> = packed.chunks(PART).collect();
        parts
            .iter()
            .enumerate()
            .map(|(at, bytes)| Message::Shape {
                look,
                width: self.width,
                height: self.height,
                hotspot: self.hotspot,
                last: at + 1 == parts.len(),
                bytes: bytes.to_vec(),
            })
            .collect()
    }
}

fn pack(pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut chunks = pixels.as_chunks::<PIXEL>().0.iter().peekable();
    while let Some(pixel) = chunks.next() {
        let mut run: u16 = 1;
        while run < u16::MAX && chunks.peek() == Some(&pixel) {
            chunks.next();
            run += 1;
        }
        out.extend_from_slice(&run.to_le_bytes());
        out.extend_from_slice(pixel);
    }
    out
}

fn unpack(packed: &[u8], expected: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(expected);
    for run in packed.as_chunks::<{ 2 + PIXEL }>().0 {
        let count = usize::from(u16::from_le_bytes([run[0], run[1]]));
        if out.len() + count * PIXEL > expected {
            return None;
        }
        for _ in 0..count {
            out.extend_from_slice(&run[2..]);
        }
    }
    (out.len() == expected).then_some(out)
}

/// Puts a look together from its parts as they arrive.
#[derive(Debug, Default)]
pub struct Gathering {
    bytes: Vec<u8>,
}

impl Gathering {
    /// Takes in a part: the look and what tells it, with the last.
    pub fn take(
        &mut self,
        look: u64,
        (width, height): (u16, u16),
        hotspot: (u16, u16),
        last: bool,
        bytes: &[u8],
    ) -> Option<(u64, Look)> {
        if width > MAX_SIDE || height > MAX_SIDE {
            self.bytes.clear();
            return None;
        }
        let expected = usize::from(width) * usize::from(height) * PIXEL;
        // Packed, a picture comes to at most a run for each of its pixels.
        if self.bytes.len() + bytes.len() > expected / PIXEL * (2 + PIXEL) {
            self.bytes.clear();
            return None;
        }
        self.bytes.extend_from_slice(bytes);
        if !last {
            return None;
        }
        let packed = std::mem::take(&mut self.bytes);
        let pixels = unpack(&packed, expected)?;
        Some((
            look,
            Look {
                width,
                height,
                hotspot,
                pixels,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_too_large_is_not_made_room_for() {
        let mut gathering = Gathering::default();
        let run = [0xff, 0xff, 1, 2, 3, 4];
        assert_eq!(
            gathering.take(1, (u16::MAX, u16::MAX), (0, 0), true, &run),
            None
        );
        assert_eq!(gathering.take(1, (1, 1), (0, 0), false, &[0; 1200]), None);
        assert_eq!(gathering.bytes, [] as [u8; 0]);
    }

    fn gather(messages: Vec<Message>) -> Option<(u64, Look)> {
        let mut gathering = Gathering::default();
        let mut whole = None;
        for message in messages {
            let Message::Shape {
                look,
                width,
                height,
                hotspot,
                last,
                bytes,
            } = message
            else {
                panic!("not a part of a look");
            };
            whole = gathering.take(look, (width, height), hotspot, last, &bytes);
        }
        whole
    }

    #[test]
    fn a_look_arrives_as_it_was_across_its_parts() {
        let mut pixels = vec![0; 96 * 96 * PIXEL];
        for (at, byte) in pixels.iter_mut().enumerate().skip(9000) {
            *byte = (at * at % 251) as u8;
        }
        let look = Look {
            width: 96,
            height: 96,
            hotspot: (3, 4),
            pixels,
        };
        let messages = look.messages();
        assert!(messages.len() > 1);
        assert_eq!(gather(messages), Some((look.id(), look)));
    }

    #[test]
    fn nothing_much_packs_small() {
        let look = Look {
            width: 96,
            height: 96,
            hotspot: (0, 0),
            pixels: vec![0; 96 * 96 * PIXEL],
        };
        assert_eq!(look.messages().len(), 1);
        assert_eq!(gather(look.messages()), Some((look.id(), look)));
    }

    #[test]
    fn a_look_that_does_not_come_to_its_size_is_refused() {
        assert_eq!(unpack(&pack(&[1, 2, 3, 4]), 8), None);
        assert_eq!(unpack(&pack(&[1; 16]), 8), None);
    }

    #[test]
    fn looks_are_told_apart_by_their_hotspot_too() {
        let one = Look {
            width: 1,
            height: 1,
            hotspot: (0, 0),
            pixels: vec![1; 4],
        };
        let other = Look {
            hotspot: (1, 0),
            ..one.clone()
        };
        assert_ne!(one.id(), other.id());
    }
}
