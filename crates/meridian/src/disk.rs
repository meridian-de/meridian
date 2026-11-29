//! Files the compositor keeps, written away from the loop. A disk busy with
//! a large copy can hold a write, or even a rename, up for many seconds,
//! and the loop with it, which would freeze the screen. They are written on
//! a thread of their own, in the order asked, and all of them before the
//! compositor ends.

use std::{
    fs::DirBuilder,
    io::{self, Write as _},
    os::unix::fs::DirBuilderExt as _,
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
                if let Err(error) = save(&file, &contents) {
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

/// Replaces `file` with `contents` at once, synced first: a torn file would
/// lose weeks kept. What is kept tells what the user did, so the file and
/// the folders made for it are theirs alone to read, wherever their home
/// is open to others.
fn save(file: &Path, contents: &[u8]) -> io::Result<()> {
    let folder = file
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no folder"))?;
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    let mut written = tempfile::NamedTempFile::new_in(folder)?;
    written.write_all(contents)?;
    written.as_file().sync_all()?;
    written.persist(file)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn a_file_kept_is_the_user_s_alone_in_folders_of_theirs() {
        rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("state/meridian/window-sizes");
        let mode = |path: &Path| path.metadata().unwrap().permissions().mode() & 0o777;
        for contents in ["first", "second"] {
            Job::Save {
                file: file.clone(),
                contents: contents.into(),
                what: "window sizes",
            }
            .run();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), contents);
            assert_eq!(mode(&file), 0o600);
        }
        assert_eq!(mode(&root.path().join("state")), 0o700);
        assert_eq!(mode(&root.path().join("state/meridian")), 0o700);
    }
}
