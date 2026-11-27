//! Input on its way to the PC: numbered, sent at once, and said again with
//! whatever has not been heard of yet, since a key lost would stay held.

use std::collections::VecDeque;

use super::wire::{INPUT, INPUT_HEARD, Reader};
use crate::serve::clock_us;

/// What a client's hands did. Positions are parts of the display, from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input {
    Key {
        code: u32,
        pressed: bool,
    },
    Button {
        code: u32,
        pressed: bool,
    },
    PointerTo {
        x: f32,
        y: f32,
    },
    PointerBy {
        x: f32,
        y: f32,
    },
    Scroll {
        x: f32,
        y: f32,
    },
    /// In 120ths of a wheel's click.
    ScrollSteps {
        x: i32,
        y: i32,
    },
    ScrollStop {
        x: bool,
        y: bool,
    },
    TouchDown {
        finger: u32,
        x: f32,
        y: f32,
    },
    TouchMove {
        finger: u32,
        x: f32,
        y: f32,
    },
    TouchUp {
        finger: u32,
    },
    /// Everything held on the PC is let go of.
    LetGo,
    /// What a gamepad said, as the kernel has it.
    Pad {
        pad: u8,
        kind: u16,
        code: u16,
        value: i32,
    },
}

const EVENT: usize = 13;
const HEADER: usize = 1 + 4 + 1 + 8;
/// As many as fit a datagram within the 1280-byte minimum MTU once sealed.
const MOST_IN_A_DATAGRAM: usize = 85;
const MOVES_KEPT_UNHEARD: usize = 32;

impl Input {
    fn parts(self) -> (u8, u32, u32, u32) {
        match self {
            Self::Key { code, pressed } => (0, code, u32::from(pressed), 0),
            Self::Button { code, pressed } => (1, code, u32::from(pressed), 0),
            Self::PointerTo { x, y } => (2, x.to_bits(), y.to_bits(), 0),
            Self::PointerBy { x, y } => (3, x.to_bits(), y.to_bits(), 0),
            Self::Scroll { x, y } => (4, x.to_bits(), y.to_bits(), 0),
            Self::ScrollSteps { x, y } => (5, x.cast_unsigned(), y.cast_unsigned(), 0),
            Self::ScrollStop { x, y } => (6, u32::from(x), u32::from(y), 0),
            Self::TouchDown { finger, x, y } => (7, finger, x.to_bits(), y.to_bits()),
            Self::TouchMove { finger, x, y } => (8, finger, x.to_bits(), y.to_bits()),
            Self::TouchUp { finger } => (9, finger, 0, 0),
            Self::LetGo => (10, 0, 0, 0),
            Self::Pad {
                pad,
                kind,
                code,
                value,
            } => (
                11,
                u32::from(pad) << 16 | u32::from(kind),
                u32::from(code),
                value.cast_unsigned(),
            ),
        }
    }

    fn from_parts(kind: u8, first: u32, second: u32, third: u32) -> Option<Self> {
        let across = f32::from_bits(first);
        let down = f32::from_bits(second);
        let finger = first;
        let (finger_x, finger_y) = (f32::from_bits(second), f32::from_bits(third));
        Some(match kind {
            0 => Self::Key {
                code: first,
                pressed: second != 0,
            },
            1 => Self::Button {
                code: first,
                pressed: second != 0,
            },
            2 => Self::PointerTo { x: across, y: down },
            3 => Self::PointerBy { x: across, y: down },
            4 => Self::Scroll { x: across, y: down },
            5 => Self::ScrollSteps {
                x: first.cast_signed(),
                y: second.cast_signed(),
            },
            6 => Self::ScrollStop {
                x: first != 0,
                y: second != 0,
            },
            7 => Self::TouchDown {
                finger,
                x: finger_x,
                y: finger_y,
            },
            8 => Self::TouchMove {
                finger,
                x: finger_x,
                y: finger_y,
            },
            9 => Self::TouchUp { finger },
            10 => Self::LetGo,
            11 => Self::Pad {
                pad: (first >> 16) as u8,
                kind: first as u16,
                code: second as u16,
                value: third.cast_signed(),
            },
            _ => return None,
        })
    }

    fn replaces(self, other: Self) -> bool {
        match (self, other) {
            (Self::PointerTo { .. }, Self::PointerTo { .. }) => true,
            (Self::TouchMove { finger, .. }, Self::TouchMove { finger: was, .. }) => finger == was,
            _ => false,
        }
    }
}

/// The client's side.
#[derive(Debug, Default)]
pub struct Sending {
    first: u32,
    unheard: VecDeque<(Input, u64)>,
}

impl Sending {
    /// Whether any input sent is not known to have been heard.
    pub fn has_unheard(&self) -> bool {
        !self.unheard.is_empty()
    }

    pub fn push(&mut self, input: Input) {
        if self.unheard.len() >= MOVES_KEPT_UNHEARD
            && self
                .unheard
                .back()
                .is_some_and(|&(last, _)| input.replaces(last))
        {
            self.unheard.pop_back();
        }
        self.unheard.push_back((input, clock_us()));
    }

    /// Everything through `number` arrived: when that one came, if this is the
    /// first that was heard of it.
    pub fn heard(&mut self, number: u32) -> Option<u64> {
        let mut came = None;
        while self.first <= number {
            let Some((_, at)) = self.unheard.pop_front() else {
                break;
            };
            self.first += 1;
            came = Some(at);
        }
        came
    }

    /// What has not been heard of, oldest first: none when that is nothing.
    pub fn datagram(&self, now_us: u64) -> Option<Vec<u8>> {
        if self.unheard.is_empty() {
            return None;
        }
        let count = self.unheard.len().min(MOST_IN_A_DATAGRAM);
        let mut out = Vec::with_capacity(HEADER + count * EVENT);
        out.push(INPUT);
        out.extend_from_slice(&self.first.to_le_bytes());
        out.push(count as u8);
        out.extend_from_slice(&now_us.to_le_bytes());
        for (input, _) in self.unheard.iter().take(count) {
            let (kind, a, b, c) = input.parts();
            out.push(kind);
            out.extend_from_slice(&a.to_le_bytes());
            out.extend_from_slice(&b.to_le_bytes());
            out.extend_from_slice(&c.to_le_bytes());
        }
        Some(out)
    }
}

/// What arrived that had not before, in order.
#[derive(Debug, Default)]
pub struct Receiving {
    next: u32,
}

impl Receiving {
    /// Takes in a datagram: what in it is new, and through which number all has
    /// arrived, if anything has.
    pub fn take(&mut self, plain: &[u8]) -> Option<(Vec<Input>, Option<u32>)> {
        let mut reader = Reader(plain);
        if reader.u8()? != INPUT {
            return None;
        }
        let first = reader.u32()?;
        let count = reader.u8()?;
        let _sent_us = reader.u64()?;
        let mut new = Vec::new();
        for offset in 0..u32::from(count) {
            let (kind, a, b, c) = (reader.u8()?, reader.u32()?, reader.u32()?, reader.u32()?);
            let number = first + offset;
            if number == self.next {
                new.push(Input::from_parts(kind, a, b, c)?);
                self.next += 1;
            }
        }
        Some((new, self.next.checked_sub(1)))
    }
}

/// Says everything through `number` arrived, when it was on the PC's clock.
pub fn heard_datagram(number: u32, applied_us: u64) -> Vec<u8> {
    let mut out = vec![INPUT_HEARD];
    out.extend_from_slice(&number.to_le_bytes());
    out.extend_from_slice(&applied_us.to_le_bytes());
    out
}

/// What [`heard_datagram`] said.
pub fn read_heard(plain: &[u8]) -> Option<(u32, u64)> {
    let mut reader = Reader(plain);
    if reader.u8()? != INPUT_HEARD {
        return None;
    }
    Some((reader.u32()?, reader.u64()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: Input = Input::Key {
        code: 30,
        pressed: true,
    };

    fn to(x: f32) -> Input {
        Input::PointerTo { x, y: 0.5 }
    }

    #[test]
    fn every_kind_comes_back_as_it_went() {
        let all = [
            KEY,
            Input::Button {
                code: 272,
                pressed: false,
            },
            to(0.25),
            Input::PointerBy { x: -3.5, y: 2.0 },
            Input::Scroll { x: 0.0, y: -1.5 },
            Input::ScrollSteps { x: -1, y: 2 },
            Input::ScrollStop { x: true, y: false },
            Input::TouchDown {
                finger: 3,
                x: 0.1,
                y: 0.9,
            },
            Input::TouchMove {
                finger: 3,
                x: 0.2,
                y: 0.8,
            },
            Input::TouchUp { finger: 3 },
            Input::LetGo,
            Input::Pad {
                pad: 2,
                kind: 3,
                code: 1,
                value: -1000,
            },
        ];
        let mut sending = Sending::default();
        for input in all {
            sending.push(input);
        }
        let datagram = sending.datagram(7).unwrap();
        let (got, through) = Receiving::default().take(&datagram).unwrap();
        assert_eq!(got, all);
        assert_eq!(through, Some(11));
    }

    #[test]
    fn what_was_not_heard_of_goes_again_and_arrives_once() {
        let mut sending = Sending::default();
        let mut receiving = Receiving::default();
        sending.push(KEY);
        let first = sending.datagram(0).unwrap();
        sending.push(to(0.5));
        let second = sending.datagram(0).unwrap();
        let (got, through) = receiving.take(&first).unwrap();
        assert_eq!((got.as_slice(), through), (&[KEY][..], Some(0)));
        let (got, through) = receiving.take(&second).unwrap();
        assert_eq!((got.as_slice(), through), (&[to(0.5)][..], Some(1)));
        sending.heard(1);
        assert_eq!(sending.datagram(0), None);
    }

    #[test]
    fn a_datagram_lost_is_made_up_for_by_the_next() {
        let mut sending = Sending::default();
        let mut receiving = Receiving::default();
        sending.push(KEY);
        let _lost = sending.datagram(0).unwrap();
        sending.push(to(0.5));
        let (got, _) = receiving.take(&sending.datagram(0).unwrap()).unwrap();
        assert_eq!(got, [KEY, to(0.5)]);
    }

    #[test]
    fn a_stale_datagram_arriving_late_changes_nothing() {
        let mut sending = Sending::default();
        let mut receiving = Receiving::default();
        sending.push(KEY);
        let stale = sending.datagram(0).unwrap();
        receiving.take(&stale).unwrap();
        sending.heard(0);
        sending.push(to(0.5));
        receiving.take(&sending.datagram(0).unwrap()).unwrap();
        let (got, through) = receiving.take(&stale).unwrap();
        assert!(got.is_empty());
        assert_eq!(through, Some(1));
    }

    #[test]
    fn nothing_arrived_says_nothing_arrived() {
        let mut sending = Sending::default();
        sending.push(KEY);
        sending.heard(0);
        sending.push(to(0.5));
        let (got, through) = Receiving::default()
            .take(&sending.datagram(0).unwrap())
            .unwrap();
        assert!(got.is_empty(), "the one before it never came");
        assert_eq!(through, None);
    }

    #[test]
    fn on_a_quiet_network_moves_replace_one_another_and_keys_do_not() {
        let mut sending = Sending::default();
        for _ in 0..MOVES_KEPT_UNHEARD {
            sending.push(KEY);
        }
        sending.push(to(0.1));
        sending.push(to(0.2));
        sending.push(to(0.3));
        assert_eq!(sending.unheard.len(), MOVES_KEPT_UNHEARD + 1);
        assert_eq!(
            sending.unheard.back().map(|&(input, _)| input),
            Some(to(0.3))
        );
        sending.push(KEY);
        sending.push(KEY);
        assert_eq!(sending.unheard.len(), MOVES_KEPT_UNHEARD + 3);
    }

    #[test]
    fn a_long_wait_goes_as_much_as_fits() {
        let mut sending = Sending::default();
        for _ in 0..(MOST_IN_A_DATAGRAM + 5) {
            sending.push(KEY);
        }
        let datagram = sending.datagram(0).unwrap();
        assert!(datagram.len() + 25 <= super::super::LEAST_DATAGRAM);
        assert_eq!(
            Receiving::default().take(&datagram).unwrap().0.len(),
            MOST_IN_A_DATAGRAM
        );
    }

    #[test]
    fn a_cut_datagram_is_refused() {
        let mut sending = Sending::default();
        sending.push(KEY);
        let datagram = sending.datagram(0).unwrap();
        assert_eq!(
            Receiving::default().take(&datagram[..datagram.len() - 1]),
            None
        );
    }
}
