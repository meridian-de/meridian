//! Writes to settings files made on a thread of their own, in the order
//! asked. A write syncs the file to the disk, which takes milliseconds,
//! and tens of them while something else is being flushed: a program that
//! draws on its main thread offloads writes here without blocking.

use std::{
    io,
    sync::mpsc,
    thread::{self, JoinHandle},
};

use crate::{Error, Group, Store};

type Job = Box<dyn FnOnce() + Send>;

/// A thread making writes one after another.
pub struct Writer {
    jobs: Option<mpsc::Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl Writer {
    /// Starts its thread.
    ///
    /// # Errors
    ///
    /// The thread cannot be started.
    pub fn start() -> io::Result<Self> {
        let (jobs, waiting) = mpsc::channel::<Job>();
        let thread = thread::Builder::new()
            .name("settings-writer".to_owned())
            .spawn(move || {
                for job in waiting {
                    job();
                }
            })?;
        Ok(Self {
            jobs: Some(jobs),
            thread: Some(thread),
        })
    }

    /// Changes group `G` in `store` as `change` does, once the writes asked
    /// for before are made, and gives `done` what came of it, on the
    /// writer's thread.
    pub fn update<G: Group + Send>(
        &self,
        store: Store,
        change: impl FnOnce(&mut G) + Send + 'static,
        done: impl FnOnce(Result<G, Error>) + Send + 'static,
    ) {
        let job: Job = Box::new(move || done(store.update(change)));
        if let Some(jobs) = &self.jobs
            && let Err(mpsc::SendError(job)) = jobs.send(job)
        {
            // Its thread is gone: written here instead.
            job();
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.jobs.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
