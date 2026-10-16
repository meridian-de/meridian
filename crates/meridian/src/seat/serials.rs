//! The serials of the input events each client was sent, by which it may
//! ask for what only input allows, as setting the clipboard.

use std::{collections::VecDeque, sync::Mutex};

use smithay::{reexports::wayland_server::Resource, utils::Serial};

use crate::state::ClientState;

const KEPT: usize = 128;

/// Runs of serials a client was sent one after another, first and last.
#[derive(Debug, Default)]
pub struct Serials(Mutex<VecDeque<(u32, u32)>>);

impl Serials {
    fn note(&self, serial: Serial) {
        let serial = u32::from(serial);
        let mut runs = self.0.lock().expect("a client's serials");
        if let Some((_, last)) = runs.back_mut()
            && last.wrapping_add(1) == serial
        {
            *last = serial;
            return;
        }
        if runs.len() == KEPT {
            runs.pop_front();
        }
        runs.push_back((serial, serial));
    }

    fn sent(&self, serial: Serial) -> bool {
        let serial = u32::from(serial);
        self.0
            .lock()
            .expect("a client's serials")
            .iter()
            .any(|&(first, last)| serial.wrapping_sub(first) <= last.wrapping_sub(first))
    }
}

pub(crate) fn note(object: &impl Resource, serial: Serial) {
    if let Some(client) = object.client()
        && let Some(data) = client.get_data::<ClientState>()
    {
        data.serials.note(serial);
    }
}

pub(crate) fn sent(object: &impl Resource, serial: Serial) -> bool {
    object
        .client()
        .and_then(|client| {
            client
                .get_data::<ClientState>()
                .map(|data| data.serials.sent(serial))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serials_in_a_run_are_all_known() {
        let serials = Serials::default();
        for serial in 10..=14 {
            serials.note(Serial::from(serial));
        }
        serials.note(Serial::from(20));
        assert!((10..=14).all(|serial| serials.sent(Serial::from(serial))));
        assert!(serials.sent(Serial::from(20)));
        assert!(!serials.sent(Serial::from(15)));
        assert!(!serials.sent(Serial::from(9)));
    }

    #[test]
    fn a_run_carries_on_past_the_wrap() {
        let serials = Serials::default();
        serials.note(Serial::from(u32::MAX));
        serials.note(Serial::from(0));
        assert!(serials.sent(Serial::from(u32::MAX)));
        assert!(serials.sent(Serial::from(0)));
        assert!(!serials.sent(Serial::from(1)));
    }

    #[test]
    fn the_oldest_runs_are_forgotten() {
        let serials = Serials::default();
        for run in 0..=KEPT as u32 {
            serials.note(Serial::from(run * 2));
        }
        assert!(!serials.sent(Serial::from(0)));
        assert!(serials.sent(Serial::from(2)));
    }
}
