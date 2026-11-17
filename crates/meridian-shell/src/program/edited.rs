//! Applets enabled from a folder, the user's own or a source of folders,
//! read again and started again as their manifest or their program is
//! edited, once the edits settle. Only those two files are followed: a
//! program may write files of its own in its folder, which would start it
//! again each time. A repository's checkouts are never edited.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, SystemTime},
};

use meridian_applets::{
    program::{self, LOCAL_SOURCE, MANIFEST, Manifest},
    sources,
};
use meridian_config::groups;

use super::{Enabled, PROCESSES};
use crate::config;

/// How long an applet's files stay unchanged before it is read again:
/// saving a file can change it several times.
const SETTLED: Duration = Duration::from_millis(300);

#[derive(Default)]
pub(super) struct Edits {
    watched: RefCell<Vec<(PathBuf, PathBuf)>>,
    following: RefCell<Option<glib::JoinHandle<()>>>,
    edited: RefCell<HashSet<PathBuf>>,
    settling: RefCell<Option<glib::SourceId>>,
}

impl Edits {
    pub(super) fn take(&self) -> HashSet<PathBuf> {
        self.edited.take()
    }

    pub(super) fn stop(&self) {
        if let Some(settling) = self.settling.take() {
            settling.remove();
        }
        if let Some(following) = self.following.take() {
            following.abort();
        }
    }
}

impl Enabled {
    pub(super) fn follow_edits(self: &Rc<Self>) {
        let panel = config::get::<groups::Panel>();
        let enabled = program::enabled(&panel);
        let folder_sources: Vec<String> = sources::sources(&panel)
            .into_iter()
            .filter(|source| source.kind == sources::Kind::Folder)
            .map(|source| source.name)
            .collect();
        let mut watched: Vec<(PathBuf, PathBuf)> = (self.found.borrow().iter())
            .filter(|(id, _)| {
                enabled.get(*id).is_some_and(|(source, _)| {
                    source == LOCAL_SOURCE || folder_sources.contains(source)
                })
            })
            .flat_map(|(_, manifest)| {
                let folder = manifest.folder.clone();
                [
                    (folder.clone(), folder.join(MANIFEST)),
                    (folder, manifest.exec.clone()),
                ]
            })
            .collect();
        watched.sort();
        if *self.edits.watched.borrow() == watched {
            return;
        }
        let following = match meridian_files::Watch::new() {
            Ok(mut watch) => {
                for (_, file) in &watched {
                    let _ = watch.file(file);
                }
                let (weak, files) = (Rc::downgrade(self), watched.clone());
                Some(glib::spawn_future_local(async move {
                    while let Ok(changed) = watch.next().await {
                        let Some(enabled) = weak.upgrade() else {
                            return;
                        };
                        for (applet, _) in files.iter().filter(|(_, file)| changed.contains(file)) {
                            enabled.edited(applet);
                        }
                    }
                }))
            }
            Err(error) => {
                tracing::warn!("the applets' files are not followed: {error}");
                None
            }
        };
        if let Some(earlier) = self.edits.following.replace(following) {
            earlier.abort();
        }
        self.edits.watched.replace(watched);
    }

    fn edited(self: &Rc<Self>, applet: &Path) {
        self.edits.edited.borrow_mut().insert(applet.to_owned());
        if let Some(settling) = self.edits.settling.take() {
            settling.remove();
        }
        let weak = Rc::downgrade(self);
        let settling = glib::timeout_add_local_once(SETTLED, move || {
            if let Some(enabled) = weak.upgrade() {
                enabled.edits.settling.take();
                enabled.look();
            }
        });
        self.edits.settling.replace(Some(settling));
    }
}

/// Starts again the programs running from the folders `edited` whose
/// applet `found` reads as before, saved since they started: what changed
/// is the program. One whose manifest changed is started again from the
/// new one where it is placed. The panel and the dock each read the
/// applets, so a program both run is started again once all the same.
pub(super) fn restart_edited(edited: &HashSet<PathBuf>, found: &HashMap<String, Manifest>) {
    if edited.is_empty() {
        return;
    }
    let processes: Vec<_> = PROCESSES.with_borrow(|processes| {
        processes
            .iter()
            .filter_map(std::rc::Weak::upgrade)
            .collect()
    });
    for process in processes {
        let manifest = &process.manifest;
        if edited.contains(&manifest.folder)
            && found.get(&manifest.id) == Some(manifest)
            && process.started.get().is_some()
            && saved(manifest) > process.saved.get()
        {
            tracing::info!("starting {} again, its program edited", process.name);
            process.restart();
        }
    }
}

pub(super) fn saved(manifest: &Manifest) -> Option<SystemTime> {
    [manifest.folder.join(MANIFEST), manifest.exec.clone()]
        .iter()
        .filter_map(|file| {
            file.metadata()
                .and_then(|metadata| metadata.modified())
                .ok()
        })
        .max()
}
