//! The one thread of a session service and its loop: timers, files to
//! read, callbacks once the loop is idle, and futures, none of which has to
//! be `Send`.

pub mod bus;

use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::HashMap,
    future::Future,
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::process::CommandExt,
    },
    process::Command,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use calloop::{
    EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, RegistrationToken,
    futures::Scheduler,
    generic::Generic,
    ping::Ping,
    signals::{Signal, Signals},
    timer::{TimeoutAction, TimeoutFuture, Timer},
};
use futures_util::future::{AbortHandle, abortable};
use rustix::{
    event::{PollFd, PollFlags, Timespec},
    fs::OFlags,
    io::Errno,
};

struct Running {
    handle: LoopHandle<'static, ()>,
    scheduler: Scheduler<()>,
    signal: LoopSignal,
    wake: Ping,
}

thread_local! {
    static RUNNING: RefCell<Option<Running>> = const { RefCell::new(None) };
}

fn with<T>(act: impl FnOnce(&Running) -> T) -> T {
    RUNNING.with_borrow(|running| act(running.as_ref().expect("the loop is made first")))
}

/// The loop of the thread that made it, which the functions here add to.
pub struct Loop(EventLoop<'static, ()>);

impl Loop {
    /// Makes the loop of this thread.
    ///
    /// # Errors
    ///
    /// The system's poller cannot be made.
    pub fn new() -> io::Result<Self> {
        let event_loop = EventLoop::try_new().map_err(io::Error::other)?;
        let (executor, scheduler) = calloop::futures::executor().map_err(io::Error::other)?;
        event_loop
            .handle()
            .insert_source(executor, |(), (), ()| {})
            .map_err(|error| io::Error::other(error.error))?;
        let (wake, woken) = calloop::ping::make_ping()?;
        event_loop
            .handle()
            .insert_source(woken, |(), &mut (), ()| {})
            .map_err(|error| io::Error::other(error.error))?;
        RUNNING.set(Some(Running {
            handle: event_loop.handle(),
            scheduler,
            signal: event_loop.get_signal(),
            wake,
        }));
        Ok(Self(event_loop))
    }

    /// Runs until `quit`.
    ///
    /// # Errors
    ///
    /// Waiting for what is ready failed.
    pub fn run(&mut self) -> io::Result<()> {
        self.0.run(None, &mut (), |()| {}).map_err(io::Error::other)
    }

    /// Turns the loop once: runs what is ready, waiting up to `wait` for
    /// something to be, or until something is with none.
    ///
    /// # Errors
    ///
    /// Waiting for what is ready failed.
    pub fn turn(&mut self, wait: Option<Duration>) -> io::Result<()> {
        self.0.dispatch(wait, &mut ()).map_err(io::Error::other)
    }

    /// Turns the loop until nothing is ready: what is, and what running it
    /// makes ready, as callbacks once idle and futures woken.
    ///
    /// # Errors
    ///
    /// Waiting for what is ready failed.
    pub fn settle(&mut self) -> io::Result<()> {
        loop {
            self.turn(Some(Duration::ZERO))?;
            let mut ready = [PollFd::new(&self.0, PollFlags::IN)];
            let polled = rustix::event::poll(&mut ready, Some(&Timespec::default()))?;
            if polled == 0 {
                return Ok(());
            }
        }
    }

    /// Turns the loop until `done` holds, for a test, which fails after a
    /// while.
    ///
    /// # Panics
    ///
    /// When it does not hold within five seconds.
    pub fn turn_until(&mut self, mut done: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "it did not settle");
            self.0
                .dispatch(Duration::from_millis(1), &mut ())
                .expect("the loop turns");
        }
    }
}

impl Drop for Loop {
    fn drop(&mut self) {
        RUNNING.set(None);
        let stale = FOLLOWED
            .try_with(|followed| std::mem::take(&mut *followed.borrow_mut()))
            .unwrap_or_default();
        drop(stale);
    }
}

/// Ends `Loop::run`.
pub fn quit() {
    // Callbacks dropped during loop teardown may still request shutdown.
    let _ = RUNNING.try_with(|running| {
        if let Ok(running) = running.try_borrow()
            && let Some(running) = running.as_ref()
        {
            running.signal.stop();
        }
    });
}

/// Ends `Loop::run` when the process is asked to end, by SIGTERM or
/// SIGINT for clean shutdown instead of abrupt termination. Called before any thread is
/// made, as each takes the signals it is not to handle from the one that
/// made it.
///
/// # Errors
///
/// The signals cannot be taken.
pub fn quit_on_termination() -> io::Result<()> {
    let signals = Signals::new(&[Signal::SIGTERM, Signal::SIGINT]).map_err(io::Error::other)?;
    with(|running| {
        running
            .handle
            .insert_source(signals, |_, (), ()| quit())
            .map(drop)
            .map_err(|error| io::Error::other(error.error))
    })
}

/// Runs `future` on the loop until it ends.
pub fn spawn(future: impl Future<Output = ()> + 'static) {
    with(|running| {
        // Only once the loop is gone, when nothing is left to run it for.
        let _ = running.scheduler.schedule(future);
    });
}

/// Has what `command` starts take every signal. The signals this process
/// leaves to its loop are blocked in all its threads, and a child inherits
/// that: it would not end when asked to, by SIGTERM or its parent's death.
#[expect(unsafe_code, reason = "pre_exec runs between fork and exec")]
pub fn unblock_signals(command: &mut Command) {
    // SAFETY: the closure calls sigemptyset and pthread_sigmask, which are
    // async-signal-safe, on a set of its own, as is all a child may do
    // before exec.
    unsafe {
        command.pre_exec(|| {
            let mut none = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
            libc::sigemptyset(none.as_mut_ptr());
            libc::pthread_sigmask(libc::SIG_SETMASK, none.as_ptr(), std::ptr::null_mut());
            Ok(())
        });
    }
}

/// Waits for `duration` on the loop.
pub fn sleep(duration: Duration) -> TimeoutFuture {
    with(|running| TimeoutFuture::from_duration(&running.handle, duration))
}

/// What `future` comes to, unless `limit` passes first; dropped then.
pub async fn within<T>(limit: Duration, future: impl Future<Output = T>) -> Option<T> {
    let future = std::pin::pin!(future);
    match futures_util::future::select(future, sleep(limit)).await {
        futures_util::future::Either::Left((done, _)) => Some(done),
        futures_util::future::Either::Right(_) => None,
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic")
}

/// Runs `work` on a thread of a pool kept for work that blocks, a panic in
/// it logged and returned as an error without terminating the loop.
///
/// # Errors
///
/// `work` panicked.
pub async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> std::thread::Result<T> {
    let result =
        blocking::unblock(move || std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)))
            .await;
    if let Err(ref payload) = result {
        tracing::error!(
            "off-thread work panicked: {}",
            panic_message(payload.as_ref())
        );
    }
    result
}

/// Runs `work` on the blocking pool without waiting for it to finish, logging
/// any panic instead of taking the process down.
pub fn spawn_off_thread(work: impl FnOnce() + Send + 'static) {
    blocking::unblock(move || {
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
            tracing::error!(
                "off-thread task panicked: {}",
                panic_message(payload.as_ref())
            );
        }
    })
    .detach();
}

/// A future run on the loop, stopped where it waits when this is dropped
/// unless let go of with [`Task::detach`].
#[must_use = "dropped, the task is stopped"]
pub struct Task(Option<AbortHandle>);

impl Task {
    pub fn start(future: impl Future<Output = ()> + 'static) -> Self {
        let (future, handle) = abortable(future);
        spawn(async move {
            let _ = future.await;
        });
        Self(Some(handle))
    }

    /// Lets it run to its end, kept or not.
    pub fn detach(mut self) {
        self.0 = None;
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

/// Lets the loop run what else is ready, and what waits for the loop to
/// be idle, before going on. A task woken again at once would run again
/// in the same turn, ahead of the rest.
pub async fn yield_now() {
    let mut yielded = false;
    std::future::poll_fn(|context| {
        if std::mem::replace(&mut yielded, true) {
            std::task::Poll::Ready(())
        } else {
            let waker = context.waker().clone();
            idle(move || waker.wake());
            std::task::Poll::Pending
        }
    })
    .await;
}

/// A timer, a file or a follower of settings on the loop, taken off when
/// this is dropped.
#[must_use]
pub struct Source(Kept);

enum Kept {
    Registered(RegistrationToken),
    Following(u64),
}

impl Source {
    /// Leaves it on the loop for as long as it runs.
    pub fn keep(self) {
        std::mem::forget(self);
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        match self.0 {
            Kept::Registered(token) => {
                // The loop is gone first at the end, with what was on it.
                let _ = RUNNING.try_with(|running| {
                    if let Some(running) = running.borrow().as_ref() {
                        running.handle.remove(token);
                    }
                });
            }
            Kept::Following(number) => stop_following(number),
        }
    }
}

/// Calls `tick` every `period`, the first time a period from now.
pub fn every(period: Duration, mut tick: impl FnMut() + 'static) -> Source {
    insert_timer(period, move || {
        tick();
        TimeoutAction::ToDuration(period)
    })
}

/// Calls `once` after `delay`.
pub fn after(delay: Duration, once: impl FnOnce() + 'static) -> Source {
    let mut once = Some(once);
    insert_timer(delay, move || {
        if let Some(once) = once.take() {
            once();
        }
        TimeoutAction::Drop
    })
}

fn insert_timer(delay: Duration, mut fired: impl FnMut() -> TimeoutAction + 'static) -> Source {
    with(|running| {
        let token = running
            .handle
            .insert_source(Timer::from_duration(delay), move |_, (), ()| fired())
            .expect("a timer takes no file to fail on");
        Source(Kept::Registered(token))
    })
}

/// Calls `ready` each time `fd` can be read, or is closed at its other
/// end, until it says to stop.
///
/// # Errors
///
/// The file cannot be waited for.
pub fn readable(fd: OwnedFd, ready: impl FnMut() -> bool + 'static) -> io::Result<Source> {
    watch(fd, Interest::READ, ready)
}

/// Calls `ready` each time `fd` can be written to, or is closed at its
/// other end, until it says to stop.
///
/// # Errors
///
/// The file cannot be waited for.
pub fn writable(fd: OwnedFd, ready: impl FnMut() -> bool + 'static) -> io::Result<Source> {
    watch(fd, Interest::WRITE, ready)
}

const WRITE_CHUNK: usize = 4096;
/// Bounds concurrent non-blocking descriptor writes per thread so unread
/// pipes cannot exhaust file descriptors.
const MAX_WRITING: usize = 64;
/// Stalled writes past this idle duration yield their slot to new writes.
const STALLED_WRITE: Duration = Duration::from_secs(10);

thread_local! {
    static WRITING: RefCell<Vec<WritePlace>> = const { RefCell::new(Vec::new()) };
}

struct WritePlace {
    moved: Rc<Cell<Instant>>,
    source: Option<Source>,
}

/// Writes `bytes` to `fd` on this thread's loop as the peer reads them, then
/// closes `fd`. Up to 64 writes stay active at once; past that limit, the
/// write stalled longest past 10 seconds gives way, or `fd` is closed at once.
pub fn write_fd(fd: OwnedFd, bytes: Arc<[u8]>) {
    write_fd_within(fd, bytes, STALLED_WRITE);
}

fn write_fd_within(fd: OwnedFd, bytes: Arc<[u8]>, stalled: Duration) {
    let Some(mut writing) = Writing::start(fd, bytes, stalled) else {
        tracing::debug!("descriptor write past {MAX_WRITING} limit dropped");
        return;
    };
    if let Err(error) = rustix::fs::fcntl_setfl(&writing.fd, OFlags::NONBLOCK) {
        tracing::warn!("cannot set non-blocking mode for descriptor write: {error}");
        return;
    }
    let waited = match writing.fd.try_clone() {
        Ok(waited) => waited,
        Err(error) => {
            tracing::warn!("cannot clone descriptor for writing: {error}");
            return;
        }
    };
    let moved = Rc::clone(&writing.moved);
    match writable(waited, move || writing.more()) {
        Ok(source) => WRITING.with_borrow_mut(|places| {
            if let Some(place) = places
                .iter_mut()
                .find(|place| Rc::ptr_eq(&place.moved, &moved))
            {
                place.source = Some(source);
            }
        }),
        Err(error) => tracing::warn!("cannot watch descriptor for writing: {error}"),
    }
}

struct Writing {
    moved: Rc<Cell<Instant>>,
    fd: OwnedFd,
    bytes: Arc<[u8]>,
    written: usize,
}

impl Writing {
    fn start(fd: OwnedFd, bytes: Arc<[u8]>, stalled: Duration) -> Option<Self> {
        let now = Instant::now();
        let given_up = WRITING.with_borrow_mut(|places| {
            if places.len() < MAX_WRITING {
                return Some(None);
            }
            let longest = (0..places.len()).min_by_key(|&at| places[at].moved.get())?;
            (now.duration_since(places[longest].moved.get()) > stalled)
                .then(|| Some(places.swap_remove(longest)))
        })?;
        // Dropped outside the borrow because ending its write invokes Writing::drop.
        drop(given_up);
        let moved = Rc::new(Cell::new(now));
        WRITING.with_borrow_mut(|places| {
            places.push(WritePlace {
                moved: Rc::clone(&moved),
                source: None,
            });
        });
        Some(Self {
            moved,
            fd,
            bytes,
            written: 0,
        })
    }

    fn more(&mut self) -> bool {
        while self.written < self.bytes.len() {
            let end = self.bytes.len().min(self.written + WRITE_CHUNK);
            match rustix::io::write(&self.fd, &self.bytes[self.written..end]) {
                Ok(0) => break,
                Ok(count) => {
                    self.written += count;
                    self.moved.set(Instant::now());
                }
                Err(Errno::AGAIN) => return true,
                Err(Errno::INTR) => {}
                Err(error) => {
                    tracing::warn!("descriptor write failed: {error}");
                    break;
                }
            }
        }
        false
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        let place = WRITING
            .try_with(|places| {
                let mut places = places.borrow_mut();
                let at = places
                    .iter()
                    .position(|place| Rc::ptr_eq(&place.moved, &self.moved))?;
                Some(places.swap_remove(at))
            })
            .ok()
            .flatten();
        // A still-registered place means the loop is dropping this callback itself.
        if let Some(source) = place.and_then(|place| place.source) {
            source.keep();
        }
    }
}

/// Calls `ready` each time `fd` is flagged with an error or a hang-up,
/// until it says to stop: how the mount table and other files of the
/// kernel's tell of a change. That it can be read does not call it.
///
/// # Errors
///
/// The file cannot be waited for.
pub fn flagged(fd: OwnedFd, ready: impl FnMut() -> bool + 'static) -> io::Result<Source> {
    watch(fd, Interest::EMPTY, ready)
}

fn watch(
    fd: OwnedFd,
    interest: Interest,
    mut ready: impl FnMut() -> bool + 'static,
) -> io::Result<Source> {
    with(|running| {
        running
            .handle
            .insert_source(Generic::new(fd, interest, Mode::Level), move |_, _, ()| {
                Ok(if ready() {
                    PostAction::Continue
                } else {
                    PostAction::Remove
                })
            })
            .map(|token| Source(Kept::Registered(token)))
            .map_err(|error| error.error.into())
    })
}

/// Calls `once` when the loop has nothing else to do.
pub fn idle(once: impl FnOnce() + 'static) {
    with(|running| {
        running.handle.insert_idle(move |()| once());
        running.wake.ping();
    });
}

/// Calls `changed` with those of `groups` whose files in `store` are
/// written, until the source it gives is dropped; none when the files
/// cannot be followed.
pub fn follow(
    store: &meridian_config::Store,
    groups: &'static [&'static str],
    mut changed: impl FnMut(&[String]) + 'static,
) -> Option<Source> {
    follow_every(store, move |written| {
        let written: Vec<String> = (groups.iter())
            .filter(|group| written.includes(group))
            .map(|&group| group.to_owned())
            .collect();
        if !written.is_empty() {
            changed(&written);
        }
    })
}

/// Calls `changed` with what is written of the files in `store`, until the
/// source it gives is dropped; none when the files cannot be followed.
/// Every follower of the same files on this thread shares one watch of
/// them, as the system allows a user few.
pub fn follow_every(
    store: &meridian_config::Store,
    changed: impl FnMut(&meridian_config::Written) + 'static,
) -> Option<Source> {
    let number = FOLLOWER_NUMBER.replace(FOLLOWER_NUMBER.get() + 1);
    let follower: Follower = Rc::new(RefCell::new(changed));
    let joined = FOLLOWED.with_borrow(|followed| {
        let watched = followed.iter().find(|watched| watched.store == *store)?;
        watched
            .followers
            .borrow_mut()
            .push((number, Rc::clone(&follower)));
        Some(())
    });
    if joined.is_none() {
        let followers = Rc::new(RefCell::new(vec![(number, follower)]));
        let source = watch_files(store, Rc::clone(&followers))?;
        FOLLOWED.with_borrow_mut(|followed| {
            followed.push(Watched {
                store: store.clone(),
                followers,
                source,
            });
        });
    }
    Some(Source(Kept::Following(number)))
}

type Follower = Rc<RefCell<dyn FnMut(&meridian_config::Written)>>;
type Followers = Rc<RefCell<Vec<(u64, Follower)>>>;

struct Watched {
    store: meridian_config::Store,
    followers: Followers,
    source: RegistrationToken,
}

thread_local! {
    static FOLLOWED: RefCell<Vec<Watched>> = const { RefCell::new(Vec::new()) };
    static FOLLOWER_NUMBER: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn watch_files(store: &meridian_config::Store, followers: Followers) -> Option<RegistrationToken> {
    let mut watcher = store
        .watch()
        .inspect_err(|error| tracing::warn!("the settings files are not followed: {error}"))
        .ok()?;
    let fd = watcher.as_fd().try_clone_to_owned().ok()?;
    let source = readable(fd, move || {
        let written = watcher.changed();
        if written.is_empty() {
            return true;
        }
        // Taken out first: a follower may follow more, or stop another.
        let told: Vec<(u64, Follower)> = followers.borrow().clone();
        for (number, follower) in told {
            let still = (followers.borrow().iter()).any(|(kept, _)| *kept == number);
            if still {
                (follower.borrow_mut())(&written);
            }
        }
        true
    })
    .inspect_err(|error| tracing::warn!("the settings files are not followed: {error}"))
    .ok()?;
    let token = match &source.0 {
        Kept::Registered(token) => *token,
        Kept::Following(_) => unreachable!("a file is registered"),
    };
    std::mem::forget(source);
    Some(token)
}

fn stop_following(number: u64) {
    let mut removed_follower = None;
    let mut removed_watched = None;
    let _ = FOLLOWED.try_with(|followed| {
        let mut followed = followed.borrow_mut();
        let Some(index) = followed.iter().position(|watched| {
            let mut followers = watched.followers.borrow_mut();
            let Some(pos) = followers.iter().position(|(kept, _)| *kept == number) else {
                return false;
            };
            removed_follower = Some(followers.remove(pos));
            true
        }) else {
            return;
        };
        if followed[index].followers.borrow().is_empty() {
            removed_watched = Some(followed.remove(index));
        }
    });
    drop(removed_follower);
    if let Some(watched) = removed_watched {
        let token = watched.source;
        drop(watched);
        // Not at once: the last follower may stop as its files are told.
        let _ = RUNNING.try_with(|running| {
            if let Some(running) = running.borrow().as_ref() {
                let handle = running.handle.clone();
                running.handle.insert_idle(move |()| handle.remove(token));
                running.wake.ping();
            }
        });
    }
}

type PendingGroups = HashMap<&'static str, (usize, Rc<dyn Any>)>;

/// Writes settings groups on a worker thread, in order, keeping each group's
/// pending value until its last queued write completes on disk.
pub struct SettingsWriter {
    writer: meridian_config::Writer,
    made: async_channel::Sender<(&'static str, Option<String>)>,
    pending: Rc<RefCell<PendingGroups>>,
}

impl SettingsWriter {
    /// Starts the writer thread and delivers each write completion on the loop
    /// to `on_done(group_name, last)`, where `last` is true once no more writes
    /// for that group remain queued.
    ///
    /// # Panics
    /// Panics if the writer thread cannot be spawned.
    #[must_use]
    pub fn start(on_done: impl Fn(&'static str, bool) + 'static) -> Self {
        let (made, heard) = async_channel::unbounded::<(&'static str, Option<String>)>();
        let pending: Rc<RefCell<PendingGroups>> = Rc::default();
        let tracked = Rc::clone(&pending);
        spawn(async move {
            while let Ok((name, failed)) = heard.recv().await {
                if let Some(error) = failed {
                    tracing::warn!("{name} was not changed: {error}");
                }
                let last = {
                    let mut map = tracked.borrow_mut();
                    if let Some((count, _)) = map.get_mut(name) {
                        *count = count.saturating_sub(1);
                        if *count == 0 {
                            map.remove(name);
                            true
                        } else {
                            false
                        }
                    } else {
                        true
                    }
                };
                on_done(name, last);
            }
        });
        let writer = meridian_config::Writer::start()
            .unwrap_or_else(|error| panic!("the settings writer's thread did not start: {error}"));
        Self {
            writer,
            made,
            pending,
        }
    }

    /// Returns the latest queued value for group `G`, while writes for it are
    /// in flight.
    #[must_use]
    pub fn pending<G: meridian_config::Group>(&self) -> Option<G> {
        let group = self
            .pending
            .borrow()
            .get(G::NAME)
            .map(|(_, group)| Rc::clone(group))?;
        group.downcast::<G>().ok().map(|group| G::clone(&group))
    }

    /// Whether writes for the group named `name` are currently in flight.
    #[must_use]
    pub fn is_pending(&self, name: &str) -> bool {
        self.pending.borrow().contains_key(name)
    }

    /// Applies `change` to `current`; if the group changed, queues the write on
    /// `store` and returns the updated value.
    pub fn change<G: meridian_config::Group + Send>(
        &self,
        store: meridian_config::Store,
        current: &G,
        change: impl FnOnce(&mut G) + Clone + Send + 'static,
    ) -> Option<G> {
        let mut now = current.clone();
        change.clone()(&mut now);
        if now == *current {
            return None;
        }
        {
            let mut pending = self.pending.borrow_mut();
            let (count, group) = pending.entry(G::NAME).or_insert_with(|| (0, Rc::new(())));
            *count += 1;
            *group = Rc::new(now.clone());
        }
        let made = self.made.clone();
        self.writer
            .update(store, change, move |written: Result<G, _>| {
                let _ = made.send_blocking((G::NAME, written.err().map(|error| error.to_string())));
            });
        Some(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_yielding_goes_on_in_a_later_turn() {
        let mut running = Loop::new().expect("a loop");
        let resumed = Rc::new(Cell::new(false));
        let told = Rc::clone(&resumed);
        spawn(async move {
            yield_now().await;
            told.set(true);
        });
        running.turn(Some(Duration::ZERO)).expect("the loop turns");
        assert!(!resumed.get(), "it went on in the turn it yielded in");
        running.turn_until(|| resumed.get());
    }

    #[test]
    fn a_future_is_given_up_past_its_limit() {
        let mut running = Loop::new().expect("a loop");
        let told = Rc::new(std::cell::RefCell::new(Vec::new()));
        let kept = Rc::clone(&told);
        spawn(async move {
            let quick = within(Duration::from_secs(5), async { 1 }).await;
            let slow = within(Duration::from_millis(10), sleep(Duration::from_secs(5))).await;
            kept.borrow_mut().push((quick, slow.is_some()));
        });
        let waited = std::time::Instant::now();
        running.turn_until(|| !told.borrow().is_empty());
        assert_eq!(*told.borrow(), [(Some(1), false)]);
        assert!(waited.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn settling_runs_what_running_made_ready() {
        let mut running = Loop::new().expect("a loop");
        let ran = Rc::new(Cell::new(false));
        let told = Rc::clone(&ran);
        idle(move || idle(move || told.set(true)));
        running.settle().expect("the loop settles");
        assert!(ran.get(), "an idle callback added by another ran");
    }

    #[test]
    fn an_idle_callback_added_by_one_runs_without_waiting() {
        let mut running = Loop::new().expect("a loop");
        let ran = Rc::new(Cell::new(false));
        let told = Rc::clone(&ran);
        idle(move || idle(move || told.set(true)));
        running.turn(Some(Duration::ZERO)).expect("the loop turns");
        let waited = std::time::Instant::now();
        running
            .turn(Some(Duration::from_secs(5)))
            .expect("the loop turns");
        assert!(ran.get());
        assert!(
            waited.elapsed() < Duration::from_secs(1),
            "{:?}",
            waited.elapsed()
        );
    }

    #[test]
    fn a_flagged_file_is_told_of_its_end_and_not_of_what_it_can_read() {
        use std::io::Write;
        let mut running = Loop::new().expect("a loop");
        let (reader, mut writer) = std::io::pipe().expect("a pipe");
        let told = Rc::new(Cell::new(0));
        let counted = Rc::clone(&told);
        let _watched = flagged(reader.into(), move || {
            counted.set(counted.get() + 1);
            false
        })
        .expect("the pipe watched");
        writer.write_all(b"read").expect("written");
        running
            .turn(Some(Duration::from_millis(50)))
            .expect("the loop turns");
        assert_eq!(told.get(), 0, "told of what can be read");
        drop(writer);
        running.turn_until(|| told.get() == 1);
    }

    #[test]
    fn only_the_groups_followed_are_told() {
        use meridian_config::{
            Group, Store,
            groups::{Dock, Windows, Workspaces},
        };
        let root = tempfile::tempdir().expect("a temporary folder");
        let store = Store::at(root.path());
        let mut running = Loop::new().expect("a loop");
        let told = Rc::new(std::cell::RefCell::new(Vec::new()));
        let _followed = {
            let told = Rc::clone(&told);
            follow(&store, &[Dock::NAME, Windows::NAME], move |changed| {
                told.borrow_mut().push(changed.to_vec());
            })
        }
        .expect("the files watched");
        store
            .update::<Workspaces>(|workspaces| workspaces.dynamic = !workspaces.dynamic)
            .expect("written");
        store
            .update::<Dock>(|dock| dock.icon_size = 64)
            .expect("written");
        running.turn_until(|| !told.borrow().is_empty());
        running
            .turn(Some(Duration::from_millis(50)))
            .expect("the loop turns");
        assert_eq!(*told.borrow(), [[Dock::NAME.to_owned()]]);
    }

    #[test]
    fn followers_of_the_same_files_share_one_watch_of_them() {
        use meridian_config::{
            Group, Store,
            groups::{Dock, Windows},
        };
        let root = tempfile::tempdir().expect("a temporary folder");
        let store = Store::at(root.path());
        let mut running = Loop::new().expect("a loop");
        let told = Rc::new(RefCell::new(Vec::new()));
        let following = |name: &'static str| {
            let told = Rc::clone(&told);
            follow_every(&store, move |written| {
                if written.includes(name) {
                    told.borrow_mut().push(name);
                }
            })
            .expect("the files watched")
        };
        let dock = following(Dock::NAME);
        let windows = following(Windows::NAME);
        assert_eq!(FOLLOWED.with_borrow(Vec::len), 1);
        store
            .update::<Dock>(|dock| dock.icon_size = 64)
            .expect("written");
        running.turn_until(|| !told.borrow().is_empty());
        drop(dock);
        store
            .update::<Dock>(|dock| dock.icon_size = 32)
            .expect("written");
        store
            .update::<Windows>(|windows| windows.edge_tiling = !windows.edge_tiling)
            .expect("written");
        running.turn_until(|| told.borrow().len() == 2);
        assert_eq!(*told.borrow(), [Dock::NAME, Windows::NAME]);
        drop(windows);
        running.settle().expect("the loop settles");
        assert_eq!(FOLLOWED.with_borrow(Vec::len), 0);
    }

    #[test]
    fn dropping_a_follower_that_owns_another_follower_does_not_panic() {
        use meridian_config::Store;
        let root_a = tempfile::tempdir().expect("temp dir a");
        let root_b = tempfile::tempdir().expect("temp dir b");
        let store_a = Store::at(root_a.path());
        let store_b = Store::at(root_b.path());
        let mut running = Loop::new().expect("a loop");

        let inner_same = follow_every(&store_a, |_| {}).expect("inner same");
        let outer_same = follow_every(&store_a, move |_| {
            let _keep = &inner_same;
        })
        .expect("outer same");
        drop(outer_same);
        running
            .settle()
            .expect("loop settles after same-store drop");
        assert_eq!(FOLLOWED.with_borrow(Vec::len), 0);

        let inner_other = follow_every(&store_b, |_| {}).expect("inner other");
        let outer_other = follow_every(&store_a, move |_| {
            let _keep = &inner_other;
        })
        .expect("outer other");
        drop(outer_other);
        running
            .settle()
            .expect("loop settles after cross-store drop");
        assert_eq!(FOLLOWED.with_borrow(Vec::len), 0);
    }

    #[test]
    fn following_works_after_a_previous_loop_on_the_same_thread_is_dropped() {
        use meridian_config::{Group, Store, groups::Dock};
        let root = tempfile::tempdir().expect("temp dir");
        let store = Store::at(root.path());

        let held = {
            let first = Loop::new().expect("first loop");
            follow_every(&store, |_| {}).expect("kept watch").keep();
            let held = follow_every(&store, |_| {}).expect("held watch");
            drop(first);
            held
        };
        assert_eq!(FOLLOWED.with_borrow(Vec::len), 0);

        let mut second = Loop::new().expect("second loop");
        let told = Rc::new(RefCell::new(Vec::new()));
        let recorded = Rc::clone(&told);
        let active = follow_every(&store, move |written| {
            if written.includes(Dock::NAME) {
                recorded.borrow_mut().push(Dock::NAME);
            }
        })
        .expect("second watch");
        drop(held);
        store
            .update::<Dock>(|dock| dock.icon_size = 64)
            .expect("written");
        second.turn_until(|| !told.borrow().is_empty());
        assert_eq!(*told.borrow(), [Dock::NAME]);
        drop(active);
        second.settle().expect("second loop settles");
        assert_eq!(FOLLOWED.with_borrow(Vec::len), 0);
    }

    #[test]
    fn settings_writer_tracks_pending_groups_until_last_write_finishes() {
        use meridian_config::{Group, Store, groups::Dock};
        let root = tempfile::tempdir().expect("a temporary folder");
        let store = Store::at(root.path());
        let mut running = Loop::new().expect("a loop");
        let done = Rc::new(RefCell::new(Vec::new()));
        let recorded = Rc::clone(&done);
        let writer = SettingsWriter::start(move |name, last| {
            recorded.borrow_mut().push((name, last));
        });
        let initial: Dock = store.get();
        assert!(writer.change(store.clone(), &initial, |_| {}).is_none());
        let first = writer
            .change(store.clone(), &initial, |dock| dock.icon_size = 52)
            .expect("first change queued");
        assert_eq!(first.icon_size, 52);
        let second = writer
            .change(store.clone(), &first, |dock| dock.icon_size = 60)
            .expect("second change queued");
        assert_eq!(second.icon_size, 60);
        assert!(writer.is_pending(Dock::NAME));
        assert_eq!(writer.pending::<Dock>().expect("pending").icon_size, 60);
        running.turn_until(|| done.borrow().len() == 2);
        assert_eq!(*done.borrow(), [(Dock::NAME, false), (Dock::NAME, true)]);
        assert!(!writer.is_pending(Dock::NAME));
        assert!(writer.pending::<Dock>().is_none());
        assert_eq!(store.get::<Dock>().icon_size, 60);
    }

    #[test]
    fn off_thread_catches_worker_panics() {
        let mut running = Loop::new().expect("a loop");
        let outcome = Rc::new(RefCell::new(None));
        let recorded = Rc::clone(&outcome);
        spawn(async move {
            let result = off_thread(|| -> () { panic!("worker boom") }).await;
            recorded.replace(Some(result.is_err()));
        });
        running.turn_until(|| outcome.borrow().is_some());
        assert_eq!(*outcome.borrow(), Some(true));
    }

    #[test]
    fn quit_during_loop_teardown_does_not_panic() {
        struct QuitOnDrop;
        impl Drop for QuitOnDrop {
            fn drop(&mut self) {
                quit();
            }
        }

        {
            let running = Loop::new().expect("a loop");
            let guard = QuitOnDrop;
            spawn(async move {
                let _guard = guard;
                std::future::pending::<()>().await;
            });
            drop(running);
        }
        quit();
    }

    fn nonblocking_pipe() -> (OwnedFd, OwnedFd) {
        let (read, write) = std::io::pipe().expect("pipe");
        let (read, write) = (OwnedFd::from(read), OwnedFd::from(write));
        rustix::fs::fcntl_setfl(&read, OFlags::NONBLOCK).expect("nonblocking read");
        rustix::fs::fcntl_setfl(&write, OFlags::NONBLOCK).expect("nonblocking write");
        (read, write)
    }

    fn turn_for(looping: &mut Loop, long: Duration) {
        let until = Instant::now() + long;
        while Instant::now() < until {
            looping.turn(Some(Duration::from_millis(5))).expect("turn");
        }
    }

    fn drained(read: &OwnedFd, into: &mut Vec<u8>) -> bool {
        let mut more = vec![0_u8; 1 << 16];
        loop {
            match rustix::io::read(read, &mut more) {
                Ok(0) => return true,
                Ok(count) => into.extend_from_slice(&more[..count]),
                Err(Errno::AGAIN) => return false,
                Err(Errno::INTR) => {}
                Err(error) => panic!("read failed: {error}"),
            }
        }
    }

    fn write_pipe(bytes: &Arc<[u8]>, stalled: Duration) -> OwnedFd {
        let (read, write) = nonblocking_pipe();
        write_fd_within(write, Arc::clone(bytes), stalled);
        read
    }

    #[test]
    fn write_fd_delivers_payload_and_closes() {
        let mut looping = Loop::new().expect("loop");
        let (read, write) = nonblocking_pipe();
        write_fd(write, Arc::from(&b"hello-fd"[..]));
        let mut buf = Vec::new();
        while !drained(&read, &mut buf) {
            looping.turn(Some(Duration::from_millis(50))).expect("turn");
        }
        assert_eq!(buf, b"hello-fd");
    }

    #[test]
    fn write_fd_caps_unread_descriptors_and_reuses_slots() {
        let mut looping = Loop::new().expect("loop");
        let bytes: Arc<[u8]> = (0..1 << 20).map(|at: u32| at.to_le_bytes()[0]).collect();
        let readers: Vec<OwnedFd> = (0..100)
            .map(|_| {
                let (read, write) = nonblocking_pipe();
                write_fd(write, Arc::clone(&bytes));
                read
            })
            .collect();
        looping.turn(Some(Duration::from_millis(10))).expect("turn");
        let mut chunk = [0_u8; 64];
        let ended: Vec<bool> = readers
            .iter()
            .map(|read| matches!(rustix::io::read(read, &mut chunk), Ok(0)))
            .collect();
        assert!(ended[..MAX_WRITING].iter().all(|ended| !ended));
        assert!(ended[MAX_WRITING..].iter().all(|ended| *ended));

        let mut read = chunk.to_vec();
        while !drained(&readers[0], &mut read) {
            looping.turn(Some(Duration::from_millis(10))).expect("turn");
        }
        assert_eq!(read, *bytes);

        let (again, write) = nonblocking_pipe();
        write_fd(write, Arc::clone(&bytes));
        looping.turn(Some(Duration::from_millis(10))).expect("turn");
        assert!(rustix::io::read(&again, &mut chunk).is_ok_and(|count| count > 0));
    }

    #[test]
    fn write_fd_evicts_stalled_slot_and_keeps_slow_reader() {
        let stalled = Duration::from_millis(200);
        let mut looping = Loop::new().expect("loop");
        let bytes: Arc<[u8]> = vec![7; 1 << 20].into();
        let never_read: Vec<OwnedFd> = (0..MAX_WRITING)
            .map(|_| write_pipe(&bytes, stalled))
            .collect();
        turn_for(&mut looping, Duration::from_millis(10));
        let refused = write_pipe(&bytes, stalled);
        assert!(drained(&refused, &mut Vec::new()), "slot given up early");

        turn_for(&mut looping, stalled + Duration::from_millis(50));
        let taken = write_pipe(&bytes, stalled);
        turn_for(&mut looping, Duration::from_millis(10));
        let mut read = Vec::new();
        assert!(!drained(&taken, &mut read) && !read.is_empty());
        let closed = never_read
            .iter()
            .filter(|read| drained(read, &mut Vec::new()))
            .count();
        assert_eq!(closed, 1);
    }
}
