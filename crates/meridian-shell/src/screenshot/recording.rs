//! Recordings, made by meridian-recorder while it runs and stopped by
//! closing its input. A recording is written under a name no one looks at,
//! given its own once the recorder has finished it, and its file is put on
//! the clipboard.

use meridian_locale::tr;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    time::Instant,
};

use meridian_config::groups;
use meridian_files::user;

use super::{Follower, Screenshots, ShotError, name_new};
use crate::config;

#[derive(Clone)]
pub(super) enum Source {
    Display {
        connector: String,
        area: Option<[i32; 4]>,
    },
    Window(String),
}

/// Something following recordings, until it is dropped.
pub struct Following {
    screenshots: Weak<Screenshots>,
    id: u64,
}

impl Drop for Following {
    fn drop(&mut self) {
        if let Some(screenshots) = self.screenshots.upgrade() {
            screenshots
                .recording_followers
                .borrow_mut()
                .retain(|(id, _)| *id != self.id);
        }
    }
}

pub(super) struct Recording {
    input: RefCell<Option<async_process::ChildStdin>>,
    began: Instant,
}

impl Recording {
    pub(super) fn stop(&self) {
        self.input.take();
    }
}

impl Screenshots {
    fn recordings_folder() -> PathBuf {
        let folder = config::get::<groups::Screenshots>().recording_folder;
        if folder.is_empty() {
            user::folder(user::Folder::Videos)
                .unwrap_or_else(meridian_dirs::home)
                .join("Screencasts")
        } else {
            PathBuf::from(folder)
        }
    }

    fn recorder_options() -> Vec<String> {
        let settings = config::get::<groups::Screenshots>();
        let quality = match settings.recording_quality {
            groups::RecordingQuality::Standard => "standard",
            groups::RecordingQuality::High => "high",
        };
        let mut options = vec!["--quality".to_owned(), quality.to_owned()];
        if settings.recording_system_sound {
            options.push("--system-sound".to_owned());
        }
        if settings.recording_microphone {
            options.push("--microphone".to_owned());
        }
        options
    }

    /// Whether a recording is being made.
    pub fn recording(&self) -> bool {
        self.recording.borrow().is_some()
    }

    /// How long the recording being made has run, in microseconds.
    pub fn recorded_for(&self) -> Option<i64> {
        self.recording.borrow().as_ref().map(|recording| {
            i64::try_from(recording.began.elapsed().as_micros()).unwrap_or(i64::MAX)
        })
    }

    /// Opens the tool set to record, as a click to record asks.
    pub fn open_to_record(self: &Rc<Self>) {
        self.tell(super::tool::Message::Open {
            connector: None,
            video: true,
        });
    }

    /// Calls `changed` whenever a recording starts or ends, until what this
    /// returns is dropped.
    pub fn follow_recording(self: &Rc<Self>, changed: impl Fn(bool) + 'static) -> Following {
        let id = self.next_follower.get();
        self.next_follower.set(id + 1);
        self.recording_followers
            .borrow_mut()
            .push((id, Rc::new(changed)));
        Following {
            screenshots: Rc::downgrade(self),
            id,
        }
    }

    fn tell_followers(&self) {
        let recording = self.recording();
        let followers: Vec<Follower> = self
            .recording_followers
            .borrow()
            .iter()
            .map(|(_, changed)| Rc::clone(changed))
            .collect();
        for changed in followers {
            changed(recording);
        }
    }

    pub fn stop_recording(&self) {
        if let Some(recording) = self.recording.borrow().as_ref() {
            recording.stop();
        }
    }

    pub(super) fn record(
        self: &Rc<Self>,
        source: Source,
        thumbnail: Option<zbus::zvariant::Value<'static>>,
    ) {
        if self.recording() || self.starting_recording.replace(true) {
            return;
        }
        // Its name is from the time it starts.
        // Translators: a file name, with the date and time as strftime writes them.
        let name =
            jiff::fmt::strtime::format(tr!("screencast-from-y-m-d-h"), &meridian_time::now())
                .unwrap_or_else(|_| tr!("screencast-mp4"));
        let (weak, folder) = (Rc::downgrade(self), Self::recordings_folder());
        let mut arguments = match source {
            Source::Display { connector, area } => {
                let mut arguments = vec!["--output".to_owned(), connector];
                if let Some([x, y, width, height]) = area {
                    arguments.extend(["--area".to_owned(), format!("{x},{y},{width}x{height}")]);
                }
                arguments
            }
            Source::Window(identifier) => vec!["--window".to_owned(), identifier],
        };
        arguments.extend(Self::recorder_options());
        meridian_loop::spawn(async move {
            let started = start(&folder, arguments).await;
            let Some(screenshots) = weak.upgrade() else {
                return;
            };
            screenshots.starting_recording.set(false);
            let (mut recorder, part) = match started {
                Ok(started) => started,
                Err(error) => {
                    tracing::warn!("no recording: {error}");
                    return;
                }
            };
            screenshots.recording.replace(Some(Recording {
                input: RefCell::new(recorder.stdin.take()),
                began: Instant::now(),
            }));
            screenshots.tell_followers();
            let ended = recorder.status().await;
            let Some(screenshots) = weak.upgrade() else {
                return;
            };
            screenshots.recording.replace(None);
            screenshots.tell_followers();
            match ended {
                Ok(status) if status.success() => {}
                Ok(status) => {
                    tracing::warn!("the recording failed: the recorder {status}");
                    discard(part);
                    return;
                }
                Err(error) => {
                    tracing::warn!("the recording failed: {error}");
                    discard(part);
                    return;
                }
            }
            screenshots.keep_recording(part, name, thumbnail).await;
        });
    }

    async fn keep_recording(
        self: &Rc<Self>,
        part: PathBuf,
        name: String,
        thumbnail: Option<zbus::zvariant::Value<'static>>,
    ) {
        let shown = part.display().to_string();
        let named = meridian_loop::off_thread(move || name_new(&part, &name))
            .await
            .map_err(|_| std::io::Error::other("recording rename panicked"))
            .and_then(|res| res)
            .map_err(|source| ShotError::Unsaved { shown, source });
        let path = match named {
            Ok(path) => path,
            Err(error) => {
                tracing::warn!("{error}");
                return;
            }
        };
        self.copy_file(&path);
        let mut hints = Vec::new();
        if let Some(thumbnail) = thumbnail {
            hints.push(("image-data", thumbnail));
        }
        self.notify(
            path,
            "camera-video-symbolic",
            &tr!("screen-recorded"),
            true,
            hints,
        )
        .await;
    }
}

async fn start(
    folder: &Path,
    mut arguments: Vec<String>,
) -> Result<(async_process::Child, PathBuf), ShotError> {
    let part = super::part_in(folder, "screencast").await?;
    arguments.push(part.to_string_lossy().into_owned());
    let (mut command, _) = crate::apps::scoped_command(
        "meridian-recorder",
        "meridian-recorder",
        "background.slice",
        Some("Meridian screen recording"),
    );
    let recorder = command
        .args(&arguments)
        .stdin(async_process::Stdio::piped())
        .spawn()
        .map_err(|error| ShotError::Unrecorded(error.to_string()))?;
    Ok((recorder, part))
}

fn discard(part: PathBuf) {
    meridian_loop::spawn(async move {
        if let Ok(Err(error)) = meridian_loop::off_thread(move || std::fs::remove_file(part)).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("a recording that failed is left: {error}");
        }
    });
}
