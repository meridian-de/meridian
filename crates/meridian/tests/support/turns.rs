//! Turns at reading a connection that more than one thread reads.
//!
//! A queue dispatched with wayland-client looks for its events before it
//! takes its turn to read the socket. Another thread reading in between can
//! take those events, leaving it waiting on the socket for what already
//! came. So the threads sharing a client's connection take turns, and a
//! client never waits long before looking at its queue again.

use std::{
    io::ErrorKind,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
};
use wayland_client::{
    DispatchError, EventQueue, Proxy, backend::WaylandError, protocol::wl_surface::WlSurface,
};

/// How long a turn waits for the socket before handing it over.
const TURN: Timespec = Timespec {
    tv_sec: 0,
    tv_nsec: 20_000_000,
};

#[derive(Debug, Clone, Default)]
pub struct Turns(Arc<Shared>);

#[derive(Debug, Default)]
struct Shared {
    turn: Mutex<()>,
    waiting: AtomicUsize,
}

impl Turns {
    /// The turns of the connection a client's surface was made on.
    pub fn of(surface: &WlSurface) -> &Self {
        surface
            .data::<Self>()
            .expect("a surface made by a client that takes turns")
    }

    /// Keeps other threads from reading until dropped, so this one can
    /// dispatch and roundtrip on the connection as it likes.
    pub fn hold(&self) -> MutexGuard<'_, ()> {
        self.0.waiting.fetch_add(1, Ordering::SeqCst);
        let turn = self.0.turn.lock().unwrap_or_else(PoisonError::into_inner);
        self.0.waiting.fetch_sub(1, Ordering::SeqCst);
        turn
    }

    /// Dispatches what the queue has, or what comes for it within a turn.
    pub fn dispatch<D>(
        &self,
        queue: &mut EventQueue<D>,
        data: &mut D,
    ) -> Result<usize, DispatchError> {
        while self.0.waiting.load(Ordering::SeqCst) > 0 {
            thread::yield_now();
        }
        let _turn = self.hold();
        let dispatched = queue.dispatch_pending(data)?;
        if dispatched > 0 {
            return Ok(dispatched);
        }
        queue.flush()?;
        if let Some(guard) = queue.prepare_read() {
            let fd = guard.connection_fd();
            let mut fds = [PollFd::new(&fd, PollFlags::IN | PollFlags::ERR)];
            match poll(&mut fds, Some(&TURN)) {
                Ok(0) | Err(Errno::INTR) => return Ok(0),
                Ok(_) => {}
                Err(error) => return Err(WaylandError::Io(error.into()).into()),
            }
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(error)) if error.kind() == ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
            }
        }
        queue.dispatch_pending(data)
    }
}
