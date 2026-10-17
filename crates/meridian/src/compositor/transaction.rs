//! Content updates applied together: a surface's commit with the
//! synchronized updates of the subsurfaces under it, held back until what
//! blocks them is through, in the order each surface committed them.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use smithay::reexports::wayland_server::{
    Resource, Weak, backend::ObjectId, protocol::wl_surface::WlSurface,
};

/// Something a content update waits for before it is applied.
pub trait Blocker {
    fn state(&self) -> BlockerState;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockerState {
    Pending,
    Released,
    /// The update is never applied by itself; a later one of the same
    /// surface takes its state in.
    Cancelled,
}

/// A blocker released once signaled.
#[derive(Debug, Clone)]
pub struct Barrier(Arc<AtomicBool>);

impl Barrier {
    pub fn new(signalled: bool) -> Self {
        Self(Arc::new(AtomicBool::new(signalled)))
    }

    pub fn signal(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_signaled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl PartialEq for Barrier {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Blocker for Barrier {
    fn state(&self) -> BlockerState {
        if self.is_signaled() {
            BlockerState::Released
        } else {
            BlockerState::Pending
        }
    }
}

#[derive(Default)]
pub(super) struct Transaction {
    pub(super) updates: Vec<(Weak<WlSurface>, u64)>,
    blockers: Vec<Box<dyn Blocker + Send>>,
}

impl std::fmt::Debug for Transaction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transaction")
            .field("updates", &self.updates)
            .field("blockers", &self.blockers.len())
            .finish()
    }
}

impl Transaction {
    pub(super) fn is_empty(&self) -> bool {
        self.updates.is_empty() && self.blockers.is_empty()
    }

    pub(super) fn add(&mut self, surface: &WlSurface, id: u64) {
        self.updates.retain(|(held, _)| held.id() != surface.id());
        self.updates.push((surface.downgrade(), id));
    }

    pub(super) fn block(&mut self, blocker: Box<dyn Blocker + Send>) {
        self.blockers.push(blocker);
    }

    pub(super) fn absorb(&mut self, other: Self) {
        for (surface, id) in other.updates {
            self.updates.retain(|(held, _)| held.id() != surface.id());
            self.updates.push((surface, id));
        }
        self.blockers.extend(other.blockers);
    }

    fn state(&self) -> BlockerState {
        if !self.updates.iter().any(|(surface, _)| surface.is_alive()) {
            return BlockerState::Cancelled;
        }
        self.blockers
            .iter()
            .fold(BlockerState::Released, |state, blocker| {
                match (state, blocker.state()) {
                    (BlockerState::Cancelled, _) | (_, BlockerState::Cancelled) => {
                        BlockerState::Cancelled
                    }
                    (BlockerState::Pending, _) | (_, BlockerState::Pending) => {
                        BlockerState::Pending
                    }
                    (BlockerState::Released, BlockerState::Released) => BlockerState::Released,
                }
            })
    }
}

#[derive(Debug, Default)]
pub(super) struct Queue(Vec<Transaction>);

impl Queue {
    pub(super) fn push(&mut self, transaction: Transaction) {
        self.0.push(transaction);
    }

    pub(super) fn take_ready(&mut self) -> Vec<Transaction> {
        let mut ready = Vec::new();
        let mut held: Vec<ObjectId> = Vec::new();
        let mut waiting = Vec::new();
        for transaction in self.0.drain(..) {
            let state = transaction.state();
            if state == BlockerState::Cancelled {
                continue;
            }
            let after_held = transaction
                .updates
                .iter()
                .any(|(surface, _)| held.contains(&surface.id()));
            if state == BlockerState::Released && !after_held {
                ready.push(transaction);
            } else {
                held.extend(transaction.updates.iter().map(|(surface, _)| surface.id()));
                waiting.push(transaction);
            }
        }
        self.0 = waiting;
        ready
    }
}
