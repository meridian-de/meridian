//! How long the screen is in use each day, and each app in front, while
//! the user keeps it: counted while a display is lit and the session is
//! unlocked, and kept in a keyfile, a group to a day, four weeks back.
//! Turned off, what was kept is forgotten.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use meridian_desktop::KeyFile;

use crate::{disk::Disk, state::State, window::Window};

/// The key a day's time in all is kept under, beside its apps' ids.
pub const TOTAL: &str = "total";
/// How often the time counted is written down while it counts: each time
/// is a file synced to disk, which costs more than the few bytes in it.
pub const SAVE_EVERY: Duration = Duration::from_mins(10);
/// How long after it was last written down it is written down again as
/// it stops counting.
const SAVE_AGAIN: Duration = Duration::from_secs(1);
const KEPT_DAYS: i32 = 28;
/// Caps distinct app entries per day so clients changing `app_id` cannot grow
/// memory or the persisted `screen-time` file without bound.
const MAX_APPS_PER_DAY: usize = 512;

#[derive(Debug, Default)]
pub struct ScreenTime {
    file: Option<PathBuf>,
    days: BTreeMap<String, BTreeMap<String, f64>>,
    counting: Option<(Instant, Option<String>)>,
    saved: Option<Instant>,
}

impl ScreenTime {
    pub fn load(file: Option<PathBuf>) -> Self {
        let days = file.as_deref().map(read).unwrap_or_default();
        Self {
            file,
            days,
            ..Self::default()
        }
    }

    /// Adds the time since it last counted to `day`, and to the app that
    /// was in front; then counts on from `now` with `front` in front, unless
    /// `counting` is false.
    pub fn count(&mut self, now: Instant, day: &str, counting: bool, front: Option<String>) {
        if let Some((since, app)) = self.counting.take() {
            let seconds = now.saturating_duration_since(since).as_secs_f64();
            let times = self.days.entry(day.to_owned()).or_default();
            *times.entry(TOTAL.to_owned()).or_default() += seconds;
            if let Some(app) = app.filter(|app| keyable(app)) {
                let tracked_apps = times.len() - usize::from(times.contains_key(TOTAL));
                if times.contains_key(&app) || tracked_apps < MAX_APPS_PER_DAY {
                    *times.entry(app).or_default() += seconds;
                }
            }
        }
        self.counting = counting.then_some((now, front));
    }

    fn counts_as(&self, counting: bool, front: Option<&str>) -> bool {
        match &self.counting {
            Some((_, app)) => counting && app.as_deref() == front,
            None => !counting,
        }
    }

    pub fn forget(&mut self, disk: &mut Disk) {
        self.days.clear();
        self.counting = None;
        if let Some(file) = &self.file {
            disk.remove(file, "screen time");
        }
    }

    fn save(&mut self, now: Instant, today: jiff::civil::Date, disk: &mut Disk) {
        if self
            .saved
            .is_some_and(|saved| now.saturating_duration_since(saved) < SAVE_AGAIN)
        {
            return;
        }
        self.saved = Some(now);
        if let Ok(first) = today.checked_add(jiff::Span::new().days(-KEPT_DAYS)) {
            let first = first.to_string();
            self.days.retain(|day, _| day.as_str() >= first.as_str());
        }
        let Some(file) = &self.file else {
            return;
        };
        let mut keyfile = KeyFile::new();
        for (day, times) in &self.days {
            for (app, seconds) in times {
                keyfile.set_uint64(day, app, *seconds as u64);
            }
        }
        disk.save(file, keyfile.to_string().as_bytes(), "screen time");
    }
}

fn keyable(app: &str) -> bool {
    crate::window_sizes::valid_group_name(app)
        && app != TOTAL
        && !app.starts_with(' ')
        && !app.contains('=')
}

fn read(file: &Path) -> BTreeMap<String, BTreeMap<String, f64>> {
    let keyfile = match KeyFile::load(file) {
        Ok(keyfile) => keyfile,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("cannot read screen time from {}: {error}", file.display());
            }
            return BTreeMap::new();
        }
    };
    keyfile
        .groups()
        .map(|day| {
            let mut times = BTreeMap::new();
            let mut apps = 0usize;
            for app in keyfile.keys(day) {
                let Some(seconds) = keyfile.uint64(day, app) else {
                    continue;
                };
                if app == TOTAL {
                    times.insert(app.to_owned(), seconds as f64);
                } else if apps < MAX_APPS_PER_DAY {
                    times.insert(app.to_owned(), seconds as f64);
                    apps += 1;
                }
            }
            (day.to_owned(), times)
        })
        .collect()
}

impl State {
    /// Counts the time since it last did, as things were, and on from now
    /// as they are, once the app in front changed or it stopped or started;
    /// writes it down once it stops.
    pub(crate) fn count_screen_time(&mut self) {
        self.screen_time_as_now(false);
    }

    /// Counts and writes down the time since it last did, whatever changed.
    pub(crate) fn keep_screen_time(&mut self) {
        self.screen_time_as_now(true);
    }

    fn screen_time_as_now(&mut self, always: bool) {
        let counting = self.shell.desktop.behaviour.screen_time
            && !self.locked()
            && self.shell.outputs.iter().any(|output| self.lit(output));
        let front = self
            .focused()
            .and_then(|id| self.shell.window(id))
            .map(Window::app_id);
        let screen_time = &mut self.shell.screen_time;
        let due = always && counting;
        if !due && screen_time.counts_as(counting, front.as_deref()) {
            return;
        }
        let (today, now) = (meridian_time::now().date(), Instant::now());
        let day = today.to_string();
        let counted = screen_time.counting.is_some();
        screen_time.count(now, &day, counting, front);
        if counted && (always || !counting) {
            screen_time.save(now, today, &mut self.shell.disk);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: &str = "2026-09-27";

    impl ScreenTime {
        fn seconds(&self, day: &str, app: &str) -> u64 {
            self.days
                .get(day)
                .and_then(|times| times.get(app))
                .map_or(0, |&seconds| seconds as u64)
        }
    }

    #[test]
    fn time_goes_to_the_app_that_was_in_front() {
        let mut kept = ScreenTime::default();
        let start = Instant::now();
        kept.count(start, DAY, true, Some("org.example.Mail".into()));
        let switched = start + Duration::from_secs(90);
        kept.count(switched, DAY, true, Some("org.example.Web".into()));
        kept.count(switched + Duration::from_secs(30), DAY, true, None);
        assert_eq!(kept.seconds(DAY, "org.example.Mail"), 90);
        assert_eq!(kept.seconds(DAY, "org.example.Web"), 30);
        assert_eq!(kept.seconds(DAY, TOTAL), 120);
    }

    #[test]
    fn nothing_counts_while_it_is_stopped() {
        let mut kept = ScreenTime::default();
        let start = Instant::now();
        kept.count(start, DAY, true, Some("org.example.Mail".into()));
        let locked = start + Duration::from_secs(10);
        kept.count(locked, DAY, false, Some("org.example.Mail".into()));
        let unlocked = locked + Duration::from_mins(10);
        kept.count(unlocked, DAY, true, Some("org.example.Mail".into()));
        kept.count(unlocked + Duration::from_secs(5), DAY, true, None);
        assert_eq!(kept.seconds(DAY, "org.example.Mail"), 15);
    }

    #[test]
    fn an_app_whose_id_cannot_be_a_key_counts_in_all_only() {
        let mut kept = ScreenTime::default();
        let start = Instant::now();
        kept.count(start, DAY, true, Some("odd=app".into()));
        kept.count(start + Duration::from_secs(10), DAY, true, None);
        assert_eq!(kept.seconds(DAY, "odd=app"), 0);
        assert_eq!(kept.seconds(DAY, TOTAL), 10);
    }

    #[test]
    fn screen_time_reads_a_file_written_by_glib() {
        let written = glib::KeyFile::new();
        written.set_uint64(DAY, TOTAL, 420);
        written.set_uint64(DAY, "org.example.Mail", 120);
        written.set_uint64(DAY, "org.example.Web", 300);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("screen-time");
        std::fs::write(&path, written.to_data().as_bytes()).unwrap();

        let loaded = ScreenTime::load(Some(path));
        assert_eq!(loaded.seconds(DAY, TOTAL), 420);
        assert_eq!(loaded.seconds(DAY, "org.example.Mail"), 120);
        assert_eq!(loaded.seconds(DAY, "org.example.Web"), 300);
    }

    #[test]
    fn screen_time_caps_distinct_apps_per_day_while_keeping_total() {
        let mut kept = ScreenTime::default();
        let mut now = Instant::now();
        for i in 0..(MAX_APPS_PER_DAY + 20) {
            kept.count(now, DAY, true, Some(format!("org.example.App{i}")));
            now += Duration::from_secs(1);
        }
        kept.count(now, DAY, true, Some("org.example.App0".into()));
        now += Duration::from_secs(5);
        kept.count(now, DAY, false, None);

        let times = kept.days.get(DAY).unwrap();
        let tracked_apps = times.len() - usize::from(times.contains_key(TOTAL));
        assert_eq!(tracked_apps, MAX_APPS_PER_DAY);
        assert_eq!(kept.seconds(DAY, "org.example.App0"), 6);
        assert_eq!(
            kept.seconds(DAY, &format!("org.example.App{MAX_APPS_PER_DAY}")),
            0
        );
        assert_eq!(kept.seconds(DAY, TOTAL), (MAX_APPS_PER_DAY + 25) as u64);
    }
}
