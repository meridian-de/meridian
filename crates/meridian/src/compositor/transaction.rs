//! Content updates applied together: a surface's commit with the
//! synchronized updates of the subsurfaces under it, held back until what
//! blocks them is through, in the order each surface committed them.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use wayland_server::{Resource, Weak, backend::ObjectId, protocol::wl_surface::WlSurface};

/// Something a content update waits for before it is applied.
pub trait Blocker {
    fn state(&self) -> BlockerState;

    /// Lets the update through before this is, where what it waits for
    /// lately came within `within`: the GPU work reading its buffer waits
    /// for it in its place. Whether it does.
    fn hand_to_gpu(&self, _within: Duration) -> bool {
        false
    }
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

    fn state(&self, unfinished: Option<Duration>) -> BlockerState {
        if !self.updates.iter().any(|(surface, _)| surface.is_alive()) {
            return BlockerState::Cancelled;
        }
        state_of(&self.blockers, unfinished)
    }
}

fn state_of(blockers: &[Box<dyn Blocker + Send>], unfinished: Option<Duration>) -> BlockerState {
    blockers
        .iter()
        .fold(BlockerState::Released, |state, blocker| {
            match (state, blocker.state()) {
                (BlockerState::Cancelled, _) | (_, BlockerState::Cancelled) => {
                    BlockerState::Cancelled
                }
                (BlockerState::Released, BlockerState::Pending)
                    if unfinished.is_some_and(|within| blocker.hand_to_gpu(within)) =>
                {
                    BlockerState::Released
                }
                (BlockerState::Pending, _) | (_, BlockerState::Pending) => BlockerState::Pending,
                (BlockerState::Released, BlockerState::Released) => BlockerState::Released,
            }
        })
}

#[derive(Debug, Default)]
pub(super) struct Queue(Vec<Transaction>);

impl Queue {
    pub(super) fn push(&mut self, transaction: Transaction) {
        self.0.push(transaction);
    }

    pub(super) fn take_ready(&mut self) -> Vec<Transaction> {
        self.take(None)
    }

    pub(super) fn take_unfinished(&mut self, within: Duration) -> Vec<Transaction> {
        self.take(Some(within))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn take(&mut self, unfinished: Option<Duration>) -> Vec<Transaction> {
        let mut ready = Vec::new();
        let mut held: Vec<ObjectId> = Vec::new();
        let mut waiting = Vec::new();
        for transaction in self.0.drain(..) {
            let state = transaction.state(unfinished);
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    const REFRESH: Duration = Duration::from_millis(8);

    struct Unfinished {
        after: Duration,
        asked: Arc<AtomicUsize>,
    }

    impl Blocker for Unfinished {
        fn state(&self) -> BlockerState {
            BlockerState::Pending
        }

        fn hand_to_gpu(&self, within: Duration) -> bool {
            self.asked.fetch_add(1, Ordering::Relaxed);
            self.after <= within
        }
    }

    fn unfinished(after: Duration, asked: &Arc<AtomicUsize>) -> Box<dyn Blocker + Send> {
        Box::new(Unfinished {
            after,
            asked: Arc::clone(asked),
        })
    }

    #[test]
    fn an_update_waiting_only_for_gpu_work_goes_when_unfinished_buffers_are_taken() {
        let asked = Arc::default();
        let blockers = [unfinished(REFRESH / 2, &asked)];
        assert_eq!(state_of(&blockers, None), BlockerState::Pending);
        assert_eq!(state_of(&blockers, Some(REFRESH)), BlockerState::Released);
    }

    #[test]
    fn gpu_work_lately_longer_than_a_refresh_holds_its_update() {
        let asked = Arc::default();
        let blockers = [unfinished(REFRESH * 2, &asked)];
        assert_eq!(state_of(&blockers, Some(REFRESH)), BlockerState::Pending);
    }

    #[test]
    fn a_barrier_before_gpu_work_holds_the_update_and_the_work_is_not_handed_over() {
        let asked = Arc::new(AtomicUsize::new(0));
        let blockers: [Box<dyn Blocker + Send>; 2] = [
            Box::new(Barrier::new(false)),
            unfinished(REFRESH / 2, &asked),
        ];
        assert_eq!(state_of(&blockers, Some(REFRESH)), BlockerState::Pending);
        assert_eq!(asked.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn gpu_work_handed_over_still_waits_for_a_barrier_after_it() {
        let asked = Arc::default();
        let blockers: [Box<dyn Blocker + Send>; 2] = [
            unfinished(REFRESH / 2, &asked),
            Box::new(Barrier::new(false)),
        ];
        assert_eq!(state_of(&blockers, Some(REFRESH)), BlockerState::Pending);
    }
}
