//! Recordings, made by meridian-recorder while it runs and stopped by
//! closing its input. A recording is written under a name no one looks at,
//! given its own once the recorder has finished it, and its file is put on
//! the clipboard.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

use adw::prelude::*;
use meridian_i18n::gettext;

use super::{
    MICROPHONE, QUALITY, RECORDING_FOLDER, SYSTEM_SOUND, Screenshots, ShotError, name_new,
};

pub(super) enum Source {
    Display {
        connector: String,
        area: Option<[i32; 4]>,
    },
    Window(String),
}

pub(super) struct Recording {
    recorder: gio::Subprocess,
}

impl Recording {
    pub(super) fn stop(&self) {
        if let Some(input) = self.recorder.stdin_pipe()
            && let Err(error) = input.close(gio::Cancellable::NONE)
        {
            tracing::warn!("the recorder was not stopped: {error}");
        }
    }
}

impl Screenshots {
    fn recordings_folder(&self) -> PathBuf {
        self.setting(RECORDING_FOLDER, |settings| {
            settings.string(RECORDING_FOLDER)
        })
        .filter(|folder| !folder.is_empty())
        .map_or_else(
            || {
                glib::user_special_dir(glib::UserDirectory::Videos)
                    .unwrap_or_else(glib::home_dir)
                    .join("Screencasts")
            },
            |folder| PathBuf::from(folder.as_str()),
        )
    }

    pub(super) fn records_system_sound(&self) -> bool {
        self.setting(SYSTEM_SOUND, |settings| settings.boolean(SYSTEM_SOUND))
            .unwrap_or(false)
    }

    pub(super) fn records_microphone(&self) -> bool {
        self.setting(MICROPHONE, |settings| settings.boolean(MICROPHONE))
            .unwrap_or(false)
    }

    fn recorder_options(&self) -> Vec<String> {
        let quality = self
            .setting(QUALITY, |settings| settings.string(QUALITY))
            .filter(|quality| quality == "high")
            .map_or("standard", |_| "high");
        let mut options = vec!["--quality".to_owned(), quality.to_owned()];
        if self.records_system_sound() {
            options.push("--system-sound".to_owned());
        }
        if self.records_microphone() {
            options.push("--microphone".to_owned());
        }
        options
    }

    /// Whether a recording is being made.
    pub fn recording(&self) -> bool {
        self.recording.borrow().is_some()
    }

    /// Calls `changed` whenever a recording starts or ends.
    pub fn follow_recording(&self, changed: impl Fn(bool) + 'static) {
        self.recording_followers
            .borrow_mut()
            .push(Box::new(changed));
    }

    fn tell_followers(&self) {
        let recording = self.recording();
        for changed in self.recording_followers.borrow().iter() {
            changed(recording);
        }
    }

    pub fn stop_recording(&self) {
        if let Some(recording) = self.recording.borrow().as_ref() {
            recording.stop();
        }
    }

    pub(super) fn record(self: &Rc<Self>, source: Source, thumbnail: Option<glib::Variant>) {
        if self.recording() || self.starting_recording.replace(true) {
            return;
        }
        // Its name is from the time it starts.
        let name = glib::DateTime::now_local()
            // Translators: a file name, with the date and time as strftime writes them.
            .and_then(|now| now.format(&gettext("Screencast From %Y-%m-%d %H-%M-%S.mp4")))
            .map_or_else(|_| gettext("Screencast.mp4"), |name| name.to_string());
        let (weak, folder) = (Rc::downgrade(self), self.recordings_folder());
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
        arguments.extend(self.recorder_options());
        glib::spawn_future_local(async move {
            let started = start(&folder, arguments).await;
            let Some(screenshots) = weak.upgrade() else {
                return;
            };
            screenshots.starting_recording.set(false);
            let (recorder, part) = match started {
                Ok(started) => started,
                Err(error) => {
                    tracing::warn!("no recording: {error}");
                    return;
                }
            };
            screenshots.recording.replace(Some(Recording {
                recorder: recorder.clone(),
            }));
            screenshots.tell_followers();
            let ended = recorder.wait_check_future().await;
            let Some(screenshots) = weak.upgrade() else {
                return;
            };
            screenshots.recording.replace(None);
            screenshots.tell_followers();
            if let Err(error) = ended {
                tracing::warn!("the recording failed: {error}");
                discard(part);
                return;
            }
            screenshots.keep_recording(part, name, thumbnail).await;
        });
    }

    async fn keep_recording(
        self: &Rc<Self>,
        part: PathBuf,
        name: String,
        thumbnail: Option<glib::Variant>,
    ) {
        let shown = part.display().to_string();
        let named = gio::spawn_blocking(move || name_new(&part, &name))
            .await
            .map_err(|_| ShotError::Lost(shown.clone()))
            .and_then(|named| named.map_err(|source| ShotError::Unsaved { shown, source }));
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
            &gettext("Screen Recorded"),
            true,
            hints,
        )
        .await;
    }
}

async fn start(
    folder: &Path,
    mut arguments: Vec<String>,
) -> Result<(gio::Subprocess, PathBuf), ShotError> {
    let part = super::part_in(folder, "screencast").await?;
    arguments.insert(0, "meridian-recorder".to_owned());
    arguments.push(part.to_string_lossy().into_owned());
    let arguments: Vec<&std::ffi::OsStr> = arguments.iter().map(std::ffi::OsStr::new).collect();
    let recorder = gio::Subprocess::newv(&arguments, gio::SubprocessFlags::STDIN_PIPE)
        .map_err(|error| ShotError::Unrecorded(error.to_string()))?;
    Ok((recorder, part))
}

fn discard(part: PathBuf) {
    glib::spawn_future_local(async move {
        if let Ok(Err(error)) = gio::spawn_blocking(move || std::fs::remove_file(part)).await
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("a recording that failed is left: {error}");
        }
    });
}
