//! What a test client hears of the keyboard, handed to the test as it comes.

use std::{
    cell::RefCell,
    sync::mpsc::{Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    /// An evdev key code.
    Key {
        code: u32,
        pressed: bool,
    },
    /// What a key press typed, by the client's own reading of the keymap.
    Text(String),
    Modifiers {
        depressed: u32,
        group: u32,
    },
    Repeat {
        rate: i32,
        delay: i32,
    },
    Focus(bool),
    /// Whether the client has the shortcuts to itself.
    ShortcutsInhibited(bool),
}

/// Everything a client has heard, and what it hears next.
pub struct Listener {
    receiver: Receiver<Heard>,
    heard: RefCell<Vec<Heard>>,
}

impl Listener {
    pub fn new(receiver: Receiver<Heard>) -> Self {
        Self {
            receiver,
            heard: RefCell::new(Vec::new()),
        }
    }

    /// Where what is heard next starts, for [`Listener::wait_since`].
    pub fn mark(&self) -> usize {
        self.heard().len()
    }

    /// Waits for something heard, since it started listening.
    #[track_caller]
    pub fn wait_for(&self, what: &str, wanted: impl FnMut(&Heard) -> bool) -> Heard {
        self.wait_since(0, what, wanted)
    }

    /// Waits for something heard since a mark.
    #[track_caller]
    pub fn wait_since(
        &self,
        mark: usize,
        what: &str,
        mut wanted: impl FnMut(&Heard) -> bool,
    ) -> Heard {
        if let Some(heard) = self
            .heard()
            .into_iter()
            .skip(mark)
            .find(|heard| wanted(heard))
        {
            return heard;
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.receiver.recv_timeout(left) {
                Ok(heard) => {
                    self.heard.borrow_mut().push(heard.clone());
                    if wanted(&heard) {
                        return heard;
                    }
                }
                Err(RecvTimeoutError::Timeout) => panic!("never heard {what}: {:?}", self.heard()),
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("the client stopped before {what}: {:?}", self.heard());
                }
            }
        }
    }

    /// All heard so far, including what arrived without being waited for.
    pub fn heard(&self) -> Vec<Heard> {
        let mut heard = self.heard.borrow_mut();
        heard.extend(self.receiver.try_iter());
        heard.clone()
    }

    /// The text of every key press heard so far.
    pub fn typed(&self) -> String {
        self.heard()
            .into_iter()
            .filter_map(|heard| match heard {
                Heard::Text(text) => Some(text),
                _ => None,
            })
            .collect()
    }
}
