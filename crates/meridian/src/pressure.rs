//! Memory running short, as the kernel tells of it: what is kept only to be
//! drawn with again is released immediately without waiting for its TTL.

use std::{fs::OpenOptions, io::Write};

use calloop::{Interest, Mode, PostAction, generic::Generic};
use tracing::debug;

use crate::state::State;

/// Told when tasks wait on memory for 150 ms of 2 s: the kernel's own
/// example of a stall worth acting on, over the shortest window a watch
/// without privileges may ask for. The kernel takes the last byte written
/// for the end of it.
const STALLED: &[u8] = b"some 150000 2000000\0";

impl State {
    pub(crate) fn watch_memory_pressure(&mut self) {
        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/proc/pressure/memory")
            .and_then(|mut file| file.write_all(STALLED).map(|()| file));
        let file = match opened {
            Ok(file) => file,
            Err(error) => {
                debug!("memory pressure is not watched: {error}");
                return;
            }
        };
        // The file always reads as ready, and each stall wakes whoever waits
        // on it: only edges tell of one.
        let watched = self.loop_handle.insert_source(
            Generic::new(file, Interest::READ, Mode::Edge),
            |_, _, state| {
                state.backend.let_go_of_all_kept();
                Ok(PostAction::Continue)
            },
        );
        if let Err(error) = watched {
            debug!("memory pressure is not watched: {}", error.error);
        }
    }
}
