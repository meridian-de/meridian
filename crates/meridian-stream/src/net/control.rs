//! Messages that must arrive, in order, one at a time: there are few of them
//! and each is short, so one waits for the last to be heard.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use zeroize::Zeroizing;

use super::wire::{self, Message, Reader};

const AGAIN_AFTER: Duration = Duration::from_millis(100);

#[derive(Default)]
pub struct Control {
    sent: u32,
    heard: u32,
    waiting: VecDeque<Zeroizing<Vec<u8>>>,
    out: Option<(Zeroizing<Vec<u8>>, Option<Instant>)>,
    owe_answer: bool,
}

impl Control {
    pub fn send(&mut self, message: &Message) {
        self.waiting.push_back(message.to_bytes());
    }

    /// Takes in what came in a sealed datagram: a message new to it, if any.
    pub fn heard(&mut self, plain: &[u8]) -> Option<Message> {
        let mut reader = Reader(plain);
        if reader.u8()? != wire::CONTROL {
            return None;
        }
        let sequence = reader.u32()?;
        let answered = reader.u32()?;
        if answered == self.sent && self.out.is_some() {
            self.out = None;
        }
        if sequence == 0 {
            return None;
        }
        self.owe_answer = true;
        if sequence != self.heard + 1 {
            return None;
        }
        self.heard = sequence;
        Message::read(reader.0)
    }

    /// What to send now, if anything is due: a message going or going again,
    /// or word of what was heard.
    pub fn due(&mut self, now: Instant) -> Option<Zeroizing<Vec<u8>>> {
        if self.out.is_none()
            && let Some(next) = self.waiting.pop_front()
        {
            self.sent += 1;
            self.out = Some((next, None));
        }
        let mut out = Zeroizing::new(Vec::with_capacity(64));
        out.push(wire::CONTROL);
        match &mut self.out {
            Some((bytes, went)) if went.is_none_or(|went| now - went >= AGAIN_AFTER) => {
                *went = Some(now);
                out.extend_from_slice(&self.sent.to_le_bytes());
                out.extend_from_slice(&self.heard.to_le_bytes());
                out.extend_from_slice(bytes);
            }
            _ if self.owe_answer => {
                out.extend_from_slice(&0_u32.to_le_bytes());
                out.extend_from_slice(&self.heard.to_le_bytes());
            }
            _ => return None,
        }
        self.owe_answer = false;
        Some(out)
    }

    /// When [`Self::due`] has something to send next, if it will have.
    pub fn due_at(&self, now: Instant) -> Option<Instant> {
        match &self.out {
            Some((_, Some(went))) => Some(*went + AGAIN_AFTER),
            Some((_, None)) => Some(now),
            None if self.owe_answer || !self.waiting.is_empty() => Some(now),
            None => None,
        }
    }

    /// Whether everything said has been heard.
    pub fn is_settled(&self) -> bool {
        self.out.is_none() && self.waiting.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(left: u8) -> Message {
        Message::WrongPassword { left }
    }

    #[test]
    fn something_is_due_until_heard_and_again_after_a_while() {
        let (mut a, mut b) = (Control::default(), Control::default());
        let now = Instant::now();
        assert_eq!(a.due_at(now), None);
        a.send(&word(1));
        assert_eq!(a.due_at(now), Some(now));
        let sent = a.due(now).unwrap();
        assert_eq!(a.due_at(now), Some(now + AGAIN_AFTER));
        b.heard(&sent);
        assert_eq!(b.due_at(now), Some(now), "word of it is owed");
        a.heard(&b.due(now).unwrap());
        assert_eq!(a.due_at(now), None);
    }

    #[test]
    fn messages_arrive_once_in_order_through_loss() {
        let (mut a, mut b) = (Control::default(), Control::default());
        a.send(&word(1));
        a.send(&word(2));
        let mut now = Instant::now();
        let first = a.due(now).unwrap();
        assert!(a.due(now).is_none(), "waits for an answer");
        now += AGAIN_AFTER;
        let again = a.due(now).unwrap();
        assert_eq!(first, again);
        assert_eq!(b.heard(&first), Some(word(1)));
        assert_eq!(b.heard(&again), None, "heard once");
        let answer = b.due(now).unwrap();
        assert_eq!(a.heard(&answer), None);
        let second = a.due(now).unwrap();
        assert_eq!(b.heard(&second), Some(word(2)));
        assert_eq!(a.heard(&b.due(now).unwrap()), None);
        assert!(a.is_settled());
    }

    #[test]
    fn a_message_out_of_turn_is_not_taken() {
        let (mut a, mut b) = (Control::default(), Control::default());
        a.send(&word(1));
        a.send(&word(2));
        let now = Instant::now();
        let first = a.due(now).unwrap();
        a.heard(&{
            let mut answer = vec![wire::CONTROL];
            answer.extend_from_slice(&0_u32.to_le_bytes());
            answer.extend_from_slice(&1_u32.to_le_bytes());
            answer
        });
        let second = a.due(now).unwrap();
        assert_eq!(b.heard(&second), None);
        assert_eq!(b.heard(&first), Some(word(1)));
        assert_eq!(b.heard(&second), Some(word(2)));
    }
}
