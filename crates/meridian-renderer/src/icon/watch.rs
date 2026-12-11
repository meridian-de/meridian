//! Background inotify watcher for icon theme directories.

use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    mem::MaybeUninit,
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
    path::Path,
    sync::{
        Arc, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use meridian_icons::IconTheme;
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use tracing::warn;

use super::Wake;

const WATCH_CHANGES: WatchFlags = WatchFlags::CREATE
    .union(WatchFlags::DELETE)
    .union(WatchFlags::MOVED_TO)
    .union(WatchFlags::MOVED_FROM)
    .union(WatchFlags::CLOSE_WRITE)
    .union(WatchFlags::ATTRIB)
    .union(WatchFlags::DELETE_SELF)
    .union(WatchFlags::MOVE_SELF)
    .union(WatchFlags::ONLYDIR);

const PARENT_CHANGES: WatchFlags = WatchFlags::CREATE
    .union(WatchFlags::MOVED_TO)
    .union(WatchFlags::ONLYDIR);

// Covers full system and user icon themes while bounding kernel watch descriptors.
const MAX_WATCHES: usize = 4096;

#[derive(Default)]
struct WatchState {
    themes: HashSet<String>,
    watched_revision: Option<u64>,
    direct: HashSet<i32>,
    parents: HashMap<i32, HashSet<OsString>>,
    wakes: Vec<Weak<dyn Fn() + Send + Sync>>,
}

struct Watcher {
    fd: OwnedFd,
    state: Mutex<WatchState>,
    closed: AtomicBool,
}

type RawEvent = (i32, ReadFlags, Option<OsString>);

pub(super) fn follow(theme: &str, icons: &IconTheme, wake: Option<&Wake>) {
    static GLOBAL: OnceLock<Option<Arc<Watcher>>> = OnceLock::new();
    let Some(watcher) = GLOBAL
        .get_or_init(|| Watcher::start(Arc::new(IconTheme::invalidate_cache), true))
        .as_ref()
    else {
        return;
    };
    watcher.follow_theme(theme, icons, wake);
}

impl Watcher {
    fn start(on_change: Arc<dyn Fn() + Send + Sync>, reload_themes: bool) -> Option<Arc<Self>> {
        let fd = match inotify::init(CreateFlags::CLOEXEC) {
            Ok(fd) => fd,
            Err(error) => {
                warn!("icon theme watcher unavailable: {error}");
                return None;
            }
        };
        let watcher = Arc::new(Self {
            fd,
            state: Mutex::default(),
            closed: AtomicBool::new(false),
        });
        let worker = Arc::clone(&watcher);
        if let Err(error) = thread::Builder::new()
            .name("icon-watch".to_owned())
            .spawn(move || run_watch_loop(&worker, &*on_change, reload_themes))
        {
            warn!("icon theme watcher thread could not start: {error}");
            return None;
        }
        Some(watcher)
    }

    fn follow_theme(&self, theme: &str, icons: &IconTheme, wake: Option<&Wake>) {
        let revision = icons.loaded_revision();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(wake) = wake {
            register_wake(&mut state.wakes, wake);
        }
        let known_theme = !state.themes.insert(theme.to_owned());
        if known_theme && state.watched_revision == Some(revision) {
            return;
        }
        state.watched_revision = Some(revision);
        drop(state);
        self.add_paths(icons.watched_paths());
    }

    fn add_paths<'a>(&self, paths: impl IntoIterator<Item = &'a Path>) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut added_direct = false;
        for path in paths {
            if state.direct.len() + state.parents.len() >= MAX_WATCHES {
                break;
            }
            if path.is_dir() {
                if let Ok(wd) = inotify::add_watch(&self.fd, path, WATCH_CHANGES) {
                    state.parents.remove(&wd);
                    added_direct |= state.direct.insert(wd);
                }
            } else if !path.exists()
                && let Some((parent, child)) = missing_entry(path)
                && let Ok(wd) =
                    inotify::add_watch(&self.fd, parent, PARENT_CHANGES | WatchFlags::MASK_ADD)
                && !state.direct.contains(&wd)
            {
                state
                    .parents
                    .entry(wd)
                    .or_default()
                    .insert(child.to_owned());
            }
        }
        added_direct
    }

    fn collect_wakes(&self) -> Vec<Wake> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut live = Vec::new();
        state.wakes.retain(|entry| match entry.upgrade() {
            Some(wake) => {
                live.push(wake);
                true
            }
            None => false,
        });
        live
    }

    fn reload_watched_themes(&self) -> bool {
        let themes: Vec<String> = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.themes.iter().cloned().collect()
        };
        let mut added_direct = false;
        for name in themes {
            let icons = IconTheme::cached(&name);
            added_direct |= self.add_paths(icons.watched_paths());
        }
        added_direct
    }
}

fn register_wake(wakes: &mut Vec<Weak<dyn Fn() + Send + Sync>>, wake: &Wake) {
    let weak = Arc::downgrade(wake);
    wakes.retain(|entry| entry.strong_count() > 0);
    if !wakes.iter().any(|entry| entry.ptr_eq(&weak)) {
        wakes.push(weak);
    }
}

fn missing_entry(path: &Path) -> Option<(&Path, &OsStr)> {
    let mut child = path;
    while let Some(parent) = child.parent() {
        if parent.is_dir() {
            return Some((parent, child.file_name()?));
        }
        child = parent;
    }
    None
}

fn read_batch(events: &mut inotify::Reader<'_, &OwnedFd>) -> rustix::io::Result<Vec<RawEvent>> {
    let first = loop {
        match events.next() {
            Ok(event) => break event,
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error),
        }
    };
    let mut batch = vec![capture_event(&first)];
    while !events.is_buffer_empty() {
        if let Ok(more) = events.next() {
            batch.push(capture_event(&more));
        }
    }
    Ok(batch)
}

fn capture_event(event: &inotify::Event<'_>) -> RawEvent {
    let name = event
        .file_name()
        .map(|raw| OsStr::from_bytes(raw.to_bytes()).to_owned());
    (event.wd(), event.events(), name)
}

fn classify_batch(state: &mut WatchState, batch: &[RawEvent]) -> (bool, bool) {
    let mut relevant = false;
    let mut needs_rewatch = false;
    for (wd, flags, name) in batch {
        if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
            relevant = true;
            needs_rewatch = true;
            continue;
        }
        if flags.contains(ReadFlags::IGNORED) {
            if state.direct.remove(wd) || state.parents.remove(wd).is_some() {
                relevant = true;
                needs_rewatch = true;
            }
            continue;
        }
        if state.direct.contains(wd) {
            relevant = true;
            if flags.intersects(ReadFlags::ISDIR | ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF)
                || name.as_deref() == Some(OsStr::new("index.theme"))
            {
                needs_rewatch = true;
            }
        } else if let Some(expected) = state.parents.get(wd)
            && name.as_ref().is_some_and(|entry| expected.contains(entry))
        {
            relevant = true;
            needs_rewatch = true;
        }
    }
    (relevant, needs_rewatch)
}

fn run_watch_loop(watcher: &Watcher, on_change: &(dyn Fn() + Send + Sync), reload_themes: bool) {
    let mut buffer = [MaybeUninit::<u8>::uninit(); 4096];
    let mut events = inotify::Reader::new(&watcher.fd, &mut buffer);
    loop {
        let batch = match read_batch(&mut events) {
            Ok(batch) => batch,
            Err(error) => {
                warn!("icon theme watcher stopped: {error}");
                return;
            }
        };
        if watcher.closed.load(Ordering::Acquire) {
            return;
        }
        let (relevant, needs_rewatch) = {
            let mut state = watcher.state.lock().unwrap_or_else(PoisonError::into_inner);
            classify_batch(&mut state, &batch)
        };
        if !relevant {
            continue;
        }
        on_change();
        if needs_rewatch && reload_themes && watcher.reload_watched_themes() {
            // Re-invalidate once newly created subdirectories are watched so files
            // written between mkdir and add_watch are not missed.
            on_change();
        }
        for wake in watcher.collect_wakes() {
            wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{Condvar, atomic::AtomicUsize},
        time::Duration,
    };

    use super::*;

    impl Watcher {
        fn stop(&self) {
            self.closed.store(true, Ordering::Release);
            let wds: Vec<i32> = {
                let state = &mut *self.state.lock().unwrap_or_else(PoisonError::into_inner);
                state
                    .direct
                    .drain()
                    .chain(state.parents.drain().map(|(wd, _)| wd))
                    .collect()
            };
            for wd in wds {
                let _ = inotify::remove_watch(&self.fd, wd);
            }
        }
    }

    fn wait_until(signal: &(Mutex<usize>, Condvar), target: usize) -> usize {
        let (lock, cond) = signal;
        let guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let (guard, _) = cond
            .wait_timeout_while(guard, Duration::from_secs(2), |count| *count < target)
            .unwrap_or_else(PoisonError::into_inner);
        *guard
    }

    #[test]
    fn inotify_detects_new_and_overwritten_svgs_in_preexisting_leaf_folder() {
        let base = tempfile::tempdir().expect("tempdir");
        let hicolor = base.path().join("hicolor");
        let apps = hicolor.join("scalable/apps");
        std::fs::create_dir_all(&apps).expect("create apps");
        let hicolor_mtime = std::fs::metadata(&hicolor)
            .and_then(|meta| meta.modified())
            .expect("hicolor mtime");

        let changes = Arc::new(AtomicUsize::new(0));
        let woken = Arc::new((Mutex::new(0usize), Condvar::new()));
        let on_change = {
            let changes = Arc::clone(&changes);
            Arc::new(move || {
                changes.fetch_add(1, Ordering::AcqRel);
            })
        };
        let watcher = Watcher::start(on_change, false).expect("watcher started");
        let wake: Wake = {
            let woken = Arc::clone(&woken);
            Arc::new(move || {
                let (lock, cond) = &*woken;
                *lock.lock().unwrap_or_else(PoisonError::into_inner) += 1;
                cond.notify_all();
            })
        };
        {
            let mut state = watcher.state.lock().unwrap_or_else(PoisonError::into_inner);
            register_wake(&mut state.wakes, &wake);
        }
        let missing_icons = base.path().join("absent/icons");
        assert!(watcher.add_paths([apps.as_path(), missing_icons.as_path()]));

        // Unrelated sibling in the parent of a missing base directory is ignored.
        std::fs::write(base.path().join("unrelated.txt"), "noise").expect("write noise");

        let svg = apps.join("demo.svg");
        std::fs::write(&svg, "<svg/>").expect("write svg");
        let after_create = wait_until(&woken, 1);
        assert!(after_create >= 1, "new svg in scalable/apps fires watcher");
        let changes_after_create = changes.load(Ordering::Acquire);
        assert!(changes_after_create >= 1, "on_change ran before wake");
        assert_eq!(
            std::fs::metadata(&hicolor)
                .and_then(|meta| meta.modified())
                .expect("hicolor mtime"),
            hicolor_mtime,
            "hicolor mtime stayed unchanged"
        );

        // Overwriting an existing svg in place triggers CLOSE_WRITE.
        std::fs::write(&svg, "<svg width=\"16\"/>").expect("overwrite svg");
        let after_overwrite = wait_until(&woken, after_create + 1);
        assert!(
            after_overwrite > after_create,
            "overwriting existing svg in place fires watcher"
        );
        assert!(
            changes.load(Ordering::Acquire) > changes_after_create,
            "overwrite incremented change count"
        );

        watcher.stop();
    }
}
