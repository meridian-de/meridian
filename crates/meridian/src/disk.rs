//! Files the compositor keeps, written away from the loop. A disk busy with
//! a large copy can hold a write, or even a rename, up for many seconds,
//! and the loop with it, which would freeze the screen. They are written on
//! a thread of their own, in the order asked, and all of them before the
//! compositor ends.

use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};

enum Job {
    Save {
        file: PathBuf,
        contents: Vec<u8>,
        what: &'static str,
    },
    Remove {
        file: PathBuf,
        what: &'static str,
    },
}

#[derive(Debug, Default)]
pub struct Disk {
    writer: Option<(mpsc::Sender<Job>, thread::JoinHandle<()>)>,
}

impl Disk {
    /// Writes `contents` to `file`, as a whole or not at all; `what` names
    /// it in warnings.
    pub fn save(&mut self, file: &Path, contents: impl Into<Vec<u8>>, what: &'static str) {
        self.queue(Job::Save {
            file: file.to_owned(),
            contents: contents.into(),
            what,
        });
    }

    pub fn remove(&mut self, file: &Path, what: &'static str) {
        self.queue(Job::Remove {
            file: file.to_owned(),
            what,
        });
    }

    fn queue(&mut self, job: Job) {
        if self.writer.is_none() {
            let (jobs, queued) = mpsc::channel();
            match thread::Builder::new()
                .name("disk".to_owned())
                .spawn(move || queued.into_iter().for_each(Job::run))
            {
                Ok(thread) => self.writer = Some((jobs, thread)),
                Err(error) => tracing::warn!("writing files on the loop: {error}"),
            }
        }
        match &self.writer {
            Some((jobs, _)) => {
                if let Err(mpsc::SendError(job)) = jobs.send(job) {
                    job.run();
                }
            }
            None => job.run(),
        }
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        if let Some((jobs, thread)) = self.writer.take() {
            drop(jobs);
            let _ = thread.join();
        }
    }
}

impl Job {
    fn run(self) {
        match self {
            Self::Save {
                file,
                contents,
                what,
            } => {
                if let Some(folder) = file.parent()
                    && let Err(error) = std::fs::create_dir_all(folder)
                {
                    tracing::warn!("cannot make {}: {error}", folder.display());
                    return;
                }
                if let Err(error) = glib::file_set_contents(&file, &contents) {
                    tracing::warn!("cannot keep {what} in {}: {error}", file.display());
                }
            }
            Self::Remove { file, what } => {
                if let Err(error) = std::fs::remove_file(&file)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!("cannot forget {what} in {}: {error}", file.display());
                }
            }
        }
    }
}
