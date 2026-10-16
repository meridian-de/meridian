//! A display's frames committed from a thread of its own, at realtime
//! priority with the loop. A commit that blocks has the kernel wait for the
//! frame's fences and set the display up in the thread that made it; a
//! nonblocking one leaves both to a kernel worker, which on a busy system
//! waits behind every app and shows the frame a refresh late.

use std::{
    any::Any,
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use meridian_kms::{Card, Commit, KmsError, Request, drm::control::crtc};
use smithay::reexports::calloop::channel::Sender;
use tracing::warn;

use crate::realtime;

/// How long a commit made on the loop waits at most for the thread to be
/// done with those handed to it.
const IDLE_WAIT: Duration = Duration::from_secs(1);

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
}

pub(super) struct Committer {
    card: Arc<Card>,
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<thread::JoinHandle<()>>,
    tid: Option<i32>,
    handed: Arc<(Mutex<usize>, Condvar)>,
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
        let thread_card = Arc::clone(&card);
        let spawned = thread::Builder::new()
            .name("commits".to_owned())
            .spawn(move || {
                let _ = tell.send(rustix::thread::gettid().as_raw_nonzero().get());
                for job in received {
                    let committed = thread_card.commit(&job.request, job.how);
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
                    realtime::join(tid);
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
        }
    }

    /// Hands `request` over to be committed as `how` says, `kept` living
    /// until it is: its number, which a failure names.
    ///
    /// # Errors
    /// When committed on the loop, with no thread to hand it to, and the
    /// card refuses it.
    pub fn commit(
        &self,
        request: Request,
        how: Commit,
        kept: impl Any + Send,
    ) -> Result<u64, KmsError> {
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed) + 1;
        let (count, _) = &*self.handed;
        let job = Job {
            request,
            how,
            serial,
            kept: Box::new(kept),
        };
        let Some(jobs) = &self.jobs else {
            self.card.commit(&job.request, job.how)?;
            return Ok(serial);
        };
        *count.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        if let Err(mpsc::SendError(job)) = jobs.send(job) {
            *count.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
            self.card.commit(&job.request, job.how)?;
        }
        Ok(serial)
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
            realtime::leave(tid);
        }
        self.jobs = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
