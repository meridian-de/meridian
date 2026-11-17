//! The one thread of a session service and its loop: timers, files to
//! read, callbacks once the loop is idle, and futures, none of which has to
//! be `Send`.

pub mod bus;

use std::{
    cell::RefCell,
    future::Future,
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::process::CommandExt,
    },
    process::Command,
    time::Duration,
};

use calloop::{
    EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, RegistrationToken,
    futures::Scheduler,
    generic::Generic,
    signals::{Signal, Signals},
    timer::{TimeoutAction, TimeoutFuture, Timer},
};
use futures_util::future::{AbortHandle, abortable};

struct Running {
    handle: LoopHandle<'static, ()>,
    scheduler: Scheduler<()>,
    signal: LoopSignal,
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
        RUNNING.set(Some(Running {
            handle: event_loop.handle(),
            scheduler,
            signal: event_loop.get_signal(),
        }));
        Ok(Self(event_loop))
    }

    /// Runs until `quit`.
    ///
    /// # Errors
    ///
    /// Waiting for what is ready failed.
    pub fn run(mut self) -> io::Result<()> {
        self.0.run(None, &mut (), |()| {}).map_err(io::Error::other)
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
    }
}

/// Ends `Loop::run`.
pub fn quit() {
    with(|running| running.signal.stop());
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

/// Runs `work` on a thread of a pool kept for work that blocks, a panic in
/// it coming back as an error rather than taking the loop down.
///
/// # Errors
///
/// `work` panicked.
pub async fn off_thread<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> std::thread::Result<T> {
    blocking::unblock(move || std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))).await
}

/// A future run on the loop, stopped where it waits when this is dropped.
#[must_use]
pub struct Task(AbortHandle);

impl Task {
    pub fn start(future: impl Future<Output = ()> + 'static) -> Self {
        let (future, handle) = abortable(future);
        spawn(async move {
            let _ = future.await;
        });
        Self(handle)
    }
}

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A timer or a file on the loop, taken off when this is dropped.
#[must_use]
pub struct Source(RegistrationToken);

impl Source {
    /// Leaves it on the loop for as long as it runs.
    pub fn keep(self) {
        std::mem::forget(self);
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        // The loop is gone first at the end, with what was on it.
        let _ = RUNNING.try_with(|running| {
            if let Some(running) = running.borrow().as_ref() {
                running.handle.remove(self.0);
            }
        });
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
            .unwrap_or_else(|_| unreachable!("a timer takes no file to fail on"));
        Source(token)
    })
}

/// Calls `ready` each time `fd` can be read, until it says to stop.
///
/// # Errors
///
/// The file cannot be waited for.
pub fn readable(fd: OwnedFd, mut ready: impl FnMut() -> bool + 'static) -> io::Result<Source> {
    with(|running| {
        running
            .handle
            .insert_source(
                Generic::new(fd, Interest::READ, Mode::Level),
                move |_, _, ()| {
                    Ok(if ready() {
                        PostAction::Continue
                    } else {
                        PostAction::Remove
                    })
                },
            )
            .map(Source)
            .map_err(|error| error.error.into())
    })
}

/// Calls `once` when the loop has nothing else to do.
pub fn idle(once: impl FnOnce() + 'static) {
    with(|running| {
        running.handle.insert_idle(move |()| once());
    });
}

/// Calls `changed` with those of `groups` whose settings files were
/// written; none when the files cannot be followed.
pub fn follow(
    groups: &'static [&'static str],
    mut changed: impl FnMut(&[String]) + 'static,
) -> Option<Source> {
    let mut watcher = meridian_config::Store::desktop()
        .watch()
        .inspect_err(|error| tracing::warn!("the settings files are not followed: {error}"))
        .ok()?;
    let fd = watcher.as_fd().try_clone_to_owned().ok()?;
    readable(fd, move || {
        let written: Vec<String> = watcher
            .changed()
            .into_iter()
            .filter(|name| groups.contains(&name.as_str()))
            .collect();
        if !written.is_empty() {
            changed(&written);
        }
        true
    })
    .inspect_err(|error| tracing::warn!("the settings files are not followed: {error}"))
    .ok()
}
