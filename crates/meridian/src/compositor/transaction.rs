//! Content updates applied together: a surface's commit with the
//! synchronized updates of the subsurfaces under it, held back until what
//! blocks them is through, in the order each surface committed them.

use std::{
    collections::HashMap,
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

    /// Whether `hand_to_gpu(within)` can let this blocker through without
    /// performing any side effects.
    fn can_hand_to_gpu(&self, _within: Duration) -> bool {
        false
    }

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
    let mut pending = false;
    let mut can_hand = unfinished.is_some();
    for blocker in blockers {
        match blocker.state() {
            BlockerState::Cancelled => return BlockerState::Cancelled,
            BlockerState::Released => {}
            BlockerState::Pending => {
                pending = true;
                can_hand &= unfinished.is_some_and(|within| blocker.can_hand_to_gpu(within));
            }
        }
    }
    if !pending {
        return BlockerState::Released;
    }
    let Some(within) = unfinished.filter(|_| can_hand) else {
        return BlockerState::Pending;
    };
    let mut all_handed = true;
    for blocker in blockers {
        match blocker.state() {
            BlockerState::Cancelled => return BlockerState::Cancelled,
            BlockerState::Pending if all_handed => all_handed = blocker.hand_to_gpu(within),
            BlockerState::Released | BlockerState::Pending => {}
        }
    }
    if all_handed {
        BlockerState::Released
    } else {
        BlockerState::Pending
    }
}

/// The most updates of one surface that wait at once. A client needs a
/// handful at most: one or two behind a fifo barrier, a few frames timed
/// ahead, a swapchain's worth on sync points. Past it the client is ended
/// instead of applying an update early, which could have the GPU wait on
/// a sync point that never comes. Counted by surface, as Xwayland's one
/// client has an update or two of every X11 window waiting.
pub(super) const MAX_WAITING: usize = 64;
/// The most updates of one client that wait at once, over all its
/// surfaces: each commit looks at every one of them, so without it a
/// client holding back a few on each of thousands of surfaces costs the
/// compositor the square of their count. A swapchain's worth on each
/// surface presenting, or an update or two of every X11 window, stays far
/// below it.
pub(super) const MAX_WAITING_FOR_CLIENT: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Crowded {
    Surface(ObjectId),
    Client,
}

#[derive(Debug, Default)]
pub(super) struct Queue {
    waiting: Vec<Transaction>,
    crowded: Option<Crowded>,
}

impl Queue {
    pub(super) fn push(&mut self, transaction: Transaction) {
        self.waiting.push(transaction);
    }

    pub(super) fn crowded(&self) -> Option<&Crowded> {
        self.crowded.as_ref()
    }

    pub(super) fn take_ready(&mut self) -> Vec<Transaction> {
        self.take(None)
    }

    pub(super) fn take_unfinished(&mut self, within: Duration) -> Vec<Transaction> {
        self.take(Some(within))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.waiting.is_empty()
    }

    fn take(&mut self, unfinished: Option<Duration>) -> Vec<Transaction> {
        let mut ready = Vec::new();
        // Each surface held, and by how many transactions.
        let mut held: HashMap<ObjectId, usize> = HashMap::new();
        let mut waiting = Vec::new();
        for transaction in self.waiting.drain(..) {
            let after_held = transaction
                .updates
                .iter()
                .any(|(surface, _)| held.contains_key(&surface.id()));
            let state = transaction.state(unfinished.filter(|_| !after_held));
            if state == BlockerState::Cancelled {
                continue;
            }
            if state == BlockerState::Released && !after_held {
                ready.push(transaction);
            } else {
                for (surface, _) in &transaction.updates {
                    *held.entry(surface.id()).or_default() += 1;
                }
                waiting.push(transaction);
            }
        }
        self.crowded = if waiting.len() > MAX_WAITING_FOR_CLIENT {
            Some(Crowded::Client)
        } else {
            held.into_iter()
                .find(|&(_, count)| count > MAX_WAITING)
                .map(|(surface, _)| Crowded::Surface(surface))
        };
        self.waiting = waiting;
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

        fn can_hand_to_gpu(&self, within: Duration) -> bool {
            self.after <= within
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

    struct Cancelled;

    impl Blocker for Cancelled {
        fn state(&self) -> BlockerState {
            BlockerState::Cancelled
        }
    }

    struct TestClient;

    impl wayland_server::backend::ClientData for TestClient {
        fn initialized(&self, _client_id: wayland_server::backend::ClientId) {}

        fn disconnected(
            &self,
            _client_id: wayland_server::backend::ClientId,
            _reason: wayland_server::backend::DisconnectReason,
        ) {
        }
    }

    struct TestState;

    impl wayland_server::Dispatch<WlSurface, ()> for TestState {
        fn request(
            _state: &mut Self,
            _client: &wayland_server::Client,
            _resource: &WlSurface,
            _request: wayland_server::protocol::wl_surface::Request,
            _data: &(),
            _display: &wayland_server::DisplayHandle,
            _data_init: &mut wayland_server::DataInit<'_, Self>,
        ) {
        }
    }

    fn live_surface() -> (
        wayland_server::Display<TestState>,
        std::os::unix::net::UnixStream,
        WlSurface,
    ) {
        let display = wayland_server::Display::<TestState>::new().expect("wayland display");
        let (server, peer) = std::os::unix::net::UnixStream::pair().expect("socket pair");
        let mut handle = display.handle();
        let client = handle
            .insert_client(server, Arc::new(TestClient))
            .expect("test client");
        let surface = client
            .create_resource::<WlSurface, (), TestState>(&handle, 1, ())
            .expect("test surface");
        (display, peer, surface)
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
        let asked = Arc::new(AtomicUsize::new(0));
        let blockers: [Box<dyn Blocker + Send>; 2] = [
            unfinished(REFRESH / 2, &asked),
            Box::new(Barrier::new(false)),
        ];
        assert_eq!(state_of(&blockers, Some(REFRESH)), BlockerState::Pending);
        assert_eq!(asked.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_cancelled_blocker_after_gpu_work_cancels_without_handing_over() {
        let asked = Arc::new(AtomicUsize::new(0));
        let blockers: [Box<dyn Blocker + Send>; 2] =
            [unfinished(REFRESH / 2, &asked), Box::new(Cancelled)];
        assert_eq!(state_of(&blockers, Some(REFRESH)), BlockerState::Cancelled);
        assert_eq!(asked.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn queued_update_behind_held_surface_does_not_hand_to_gpu_while_dropping_canceled() {
        let (_display, _peer, surface) = live_surface();
        let barrier = Barrier::new(false);
        let asked = Arc::new(AtomicUsize::new(0));

        let mut held = Transaction::default();
        held.add(&surface, 1);
        held.block(Box::new(barrier.clone()));

        let mut behind = Transaction::default();
        behind.add(&surface, 2);
        behind.block(unfinished(REFRESH / 2, &asked));

        let mut canceled = Transaction::default();
        canceled.add(&surface, 3);
        canceled.block(unfinished(REFRESH / 2, &asked));
        canceled.block(Box::new(Cancelled));

        let mut queue = Queue::default();
        queue.push(held);
        queue.push(behind);
        queue.push(canceled);

        assert!(queue.take_unfinished(REFRESH).is_empty());
        assert_eq!(asked.load(Ordering::Relaxed), 0);
        assert_eq!(queue.waiting.len(), 2);

        barrier.signal();
        let ready = queue.take_unfinished(REFRESH);
        assert_eq!(ready.len(), 2);
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        assert!(queue.is_empty());
    }
}
