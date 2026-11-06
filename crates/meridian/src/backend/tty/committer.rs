//! A display's frames committed from a thread of its own, at realtime
//! priority with the loop. A commit that blocks has the kernel wait for the
//! frame's fences and set the display up in the thread that made it; a
//! nonblocking one leaves both to a kernel worker, which on a busy system
//! waits behind every app and shows the frame a refresh late.
//!
//! A commit may be held back until just before its refresh, to put the
//! cursor at the latest pointer position instead of where it was when
//! the frame was drawn.

use std::{
    any::Any,
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use calloop::channel::Sender;
use meridian_kms::{
    Card, Commit, KmsError, Request,
    drm::control::{RawResourceHandle, crtc, property},
};
use tracing::warn;

use crate::geometry::{Physical, Point};

/// How long a commit made on the loop waits at most for the thread to be
/// done with those handed to it.
const IDLE_WAIT: Duration = Duration::from_secs(1);
/// How long before a held commit's time its thread wakes, to sleep the
/// rest. A sleep long enough for the CPU's deepest idle state wakes as late
/// as leaving it takes: on the tablet's SD870 (891 us declared, its cluster
/// powered off with it) one sleep in ten over 6 ms woke 0.75-1.2 ms late,
/// and none under 6 ms more than 0.45. The rest, this short, is slept in a
/// shallow state.
const WAKE_EARLY: Duration = Duration::from_millis(2);

static SERIAL: AtomicU64 = AtomicU64::new(0);

/// A commit the card refused once the thread made it.
pub struct Failed {
    pub crtc: crtc::Handle,
    pub serial: u64,
    pub error: KmsError,
}

struct Job {
    request: Request,
    how: Commit,
    serial: u64,
    kept: Box<dyn Any + Send>,
    hold: Option<Hold>,
}

pub(super) struct Hold {
    pub until: Instant,
    pub plane: RawResourceHandle,
    pub x: property::Handle,
    pub y: property::Handle,
    pub feed: Arc<CursorFeed>,
}

#[derive(Debug, Default)]
pub(super) struct CursorFeed {
    waiting: AtomicBool,
    newest: Mutex<Option<Point<i32, Physical>>>,
    made: Mutex<Option<Made>>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Made {
    pub at: Instant,
    pub cursor: Option<Point<i32, Physical>>,
}

impl CursorFeed {
    /// A commit is about to be held back: the pointer has moved nowhere
    /// since its frame.
    pub fn hold(&self) {
        *lock(&self.newest) = None;
        self.waiting.store(true, Ordering::Release);
    }

    pub fn waiting(&self) -> bool {
        self.waiting.load(Ordering::Acquire)
    }

    /// The pointer took the cursor to `at` on the panel.
    pub fn moved(&self, at: Point<i32, Physical>) {
        *lock(&self.newest) = Some(at);
    }

    /// When the commit held back last was made and where it put the cursor,
    /// once.
    pub fn take_made(&self) -> Option<Made> {
        lock(&self.made).take()
    }
}

impl Hold {
    fn wait_and_move(&self, request: &mut Request) {
        if let Some(early) = self.until.checked_sub(WAKE_EARLY) {
            sleep_until(early);
        }
        sleep_until(self.until);
        let cursor = lock(&self.feed.newest).take();
        if let Some(at) = cursor {
            request.set_raw(self.plane, self.x, i64::from(at.x).cast_unsigned());
            request.set_raw(self.plane, self.y, i64::from(at.y).cast_unsigned());
        }
        *lock(&self.feed.made) = Some(Made {
            at: Instant::now(),
            cursor,
        });
        self.feed.waiting.store(false, Ordering::Release);
    }

    fn forget(&self) {
        *lock(&self.feed.made) = None;
        self.feed.waiting.store(false, Ordering::Release);
    }
}

fn sleep_until(at: Instant) {
    let ahead = at.saturating_duration_since(Instant::now());
    if !ahead.is_zero() {
        thread::sleep(ahead);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) struct Committer {
    card: Arc<Card>,
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<thread::JoinHandle<()>>,
    tid: Option<i32>,
    handed: Arc<(Mutex<usize>, Condvar)>,
    done: Arc<Mutex<Option<Done>>>,
}

#[derive(Debug, Clone, Copy)]
struct Done {
    serial: u64,
    at: Instant,
}

impl Done {
    fn now(serial: u64) -> Self {
        Self {
            serial,
            at: Instant::now(),
        }
    }
}

impl Committer {
    /// A thread committing for the CRTC `crtc` of `card`, telling `failed`
    /// of the commits refused. Where no thread starts, commits are made on
    /// the loop.
    pub fn new(card: Arc<Card>, crtc: crtc::Handle, failed: Sender<Failed>) -> Self {
        let handed = Arc::new((Mutex::new(0_usize), Condvar::new()));
        let (jobs, received) = mpsc::channel::<Job>();
        let (tell, told) = mpsc::sync_channel(1);
        let counted = Arc::clone(&handed);
        let done = Arc::new(Mutex::new(None));
        let thread_done = Arc::clone(&done);
        let thread_card = Arc::clone(&card);
        let spawned = thread::Builder::new()
            .name("commits".to_owned())
            .spawn(move || {
                let _ = tell.send(rustix::thread::gettid().as_raw_nonzero().get());
                for mut job in received {
                    if let Some(hold) = &job.hold {
                        hold.wait_and_move(&mut job.request);
                    }
                    let committed = thread_card.commit(&job.request, job.how);
                    *lock(&thread_done) = Some(Done::now(job.serial));
                    if let Some(hold) = job.hold.as_ref().filter(|_| committed.is_err()) {
                        hold.forget();
                    }
                    drop(job.kept);
                    if let Err(error) = committed {
                        let _ = failed.send(Failed {
                            crtc,
                            serial: job.serial,
                            error,
                        });
                    }
                    let (count, done) = &*counted;
                    *count.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
                    done.notify_all();
                }
            });
        let (jobs, thread, tid) = match spawned {
            Ok(thread) => {
                let tid = told.recv().ok();
                if let Some(tid) = tid {
                    meridian_realtime::join(tid);
                }
                (Some(jobs), Some(thread), tid)
            }
            Err(error) => {
                warn!("frames are committed on the loop: {error}");
                (None, None, None)
            }
        };
        Self {
            card,
            jobs,
            thread,
            tid,
            handed,
            done,
        }
    }

    /// Hands `request` over to be committed as `how` says, `kept` living
    /// until it is, and as `hold` says when given: its number, which a
    /// failure names. With no thread, it is committed at once.
    ///
    /// # Errors
    /// When committed on the loop, with no thread to hand it to, and the
    /// card refuses it.
    pub fn commit(
        &self,
        request: Request,
        how: Commit,
        kept: impl Any + Send,
        hold: Option<Hold>,
    ) -> Result<u64, KmsError> {
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed) + 1;
        let (count, _) = &*self.handed;
        let Some(jobs) = &self.jobs else {
            let committed = self.card.commit(&request, how);
            *lock(&self.done) = Some(Done::now(serial));
            committed?;
            return Ok(serial);
        };
        if let Some(hold) = &hold {
            hold.feed.hold();
        }
        let job = Job {
            request,
            how,
            serial,
            kept: Box::new(kept),
            hold,
        };
        *count.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        if let Err(mpsc::SendError(job)) = jobs.send(job) {
            *count.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
            let committed = self.card.commit(&job.request, job.how);
            *lock(&self.done) = Some(Done::now(serial));
            if let Some(hold) = &job.hold {
                hold.forget();
            }
            committed?;
        }
        Ok(serial)
    }

    /// By when the commit numbered `serial` was made, the card taking it or
    /// not; none while it is still to be made. A blocking commit returns
    /// once the display shows it, which a modeset that powers a panel off
    /// and on again can take a second or more to.
    pub fn made_by(&self, serial: u64) -> Option<Instant> {
        lock(&self.done)
            .filter(|done| done.serial >= serial)
            .map(|done| done.at)
    }

    /// Waits a while at most for the thread to be done with the commits
    /// handed to it, for one made on the loop to come after them.
    pub fn idle(&self) {
        let (count, done) = &*self.handed;
        let count = count.lock().unwrap_or_else(PoisonError::into_inner);
        let (count, waited) = done
            .wait_timeout_while(count, IDLE_WAIT, |count| *count > 0)
            .unwrap_or_else(PoisonError::into_inner);
        drop(count);
        if waited.timed_out() {
            warn!("a commit handed over is still not done");
        }
    }
}

impl Drop for Committer {
    fn drop(&mut self) {
        if let Some(tid) = self.tid {
            meridian_realtime::leave(tid);
        }
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use meridian_kms::drm::control::from_u32;

    use super::*;

    fn hold(until: Instant, feed: &Arc<CursorFeed>) -> Hold {
        Hold {
            until,
            plane: RawResourceHandle::new(31).expect("a handle"),
            x: from_u32(7).expect("a property"),
            y: from_u32(8).expect("a property"),
            feed: Arc::clone(feed),
        }
    }

    #[test]
    fn a_held_commit_waits_for_its_time_and_puts_the_cursor_where_the_pointer_went_last() {
        let feed = Arc::new(CursorFeed::default());
        let until = Instant::now() + Duration::from_millis(5);
        let hold = hold(until, &feed);
        feed.hold();
        feed.moved(Point::from((10, 20)));
        feed.moved(Point::from((12, 21)));
        assert!(feed.waiting());
        hold.wait_and_move(&mut Request::new());
        assert!(Instant::now() >= until);
        assert!(!feed.waiting());
        let made = feed.take_made().expect("made");
        assert!(made.at >= until);
        assert_eq!(made.cursor, Some(Point::from((12, 21))));
        assert!(feed.take_made().is_none());
    }

    #[test]
    fn a_held_commit_keeps_its_frame_s_cursor_where_the_pointer_did_not_move() {
        let feed = Arc::new(CursorFeed::default());
        feed.moved(Point::from((3, 4)));
        let hold = hold(Instant::now(), &feed);
        feed.hold();
        hold.wait_and_move(&mut Request::new());
        assert_eq!(feed.take_made().map(|made| made.cursor), Some(None));
    }

    #[test]
    fn a_held_commit_refused_tells_of_nothing_made() {
        let feed = Arc::new(CursorFeed::default());
        let hold = hold(Instant::now(), &feed);
        feed.hold();
        feed.moved(Point::from((3, 4)));
        hold.wait_and_move(&mut Request::new());
        hold.forget();
        assert!(!feed.waiting());
        assert!(feed.take_made().is_none());
    }
}
