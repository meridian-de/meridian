//! How long the screen is in use each day, and each app in front, while
//! the user keeps it: counted while a display is lit and the session is
//! unlocked, and kept in a keyfile, a group to a day, four weeks back.
//! Turned off, what was kept is forgotten.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::{state::State, window::Window};

/// The key a day's time in all is kept under, beside its apps' ids.
pub const TOTAL: &str = "total";
/// How often the time counted is written down while nothing else changes.
pub const SAVE_EVERY: Duration = Duration::from_mins(1);
/// How long after it was last written down it is written down again as
/// the app in front changes.
const SAVE_AGAIN: Duration = Duration::from_secs(1);
const KEPT_DAYS: i32 = 28;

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
                *times.entry(app).or_default() += seconds;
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

    pub fn forget(&mut self) {
        self.days.clear();
        self.counting = None;
        if let Some(file) = &self.file
            && let Err(error) = std::fs::remove_file(file)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("cannot forget screen time in {}: {error}", file.display());
        }
    }

    fn save(&mut self, now: Instant, today: &glib::DateTime) {
        if self
            .saved
            .is_some_and(|saved| now.saturating_duration_since(saved) < SAVE_AGAIN)
        {
            return;
        }
        self.saved = Some(now);
        if let Some(first) = today
            .add_days(-KEPT_DAYS)
            .ok()
            .and_then(|first| first.format("%F").ok())
        {
            self.days.retain(|day, _| day.as_str() >= first.as_str());
        }
        let Some(file) = &self.file else {
            return;
        };
        let keyfile = glib::KeyFile::new();
        for (day, times) in &self.days {
            for (app, seconds) in times {
                keyfile.set_uint64(day, app, *seconds as u64);
            }
        }
        if let Some(folder) = file.parent()
            && let Err(error) = std::fs::create_dir_all(folder)
        {
            tracing::warn!("cannot make {}: {error}", folder.display());
            return;
        }
        if let Err(error) = keyfile.save_to_file(file) {
            tracing::warn!("cannot keep screen time in {}: {error}", file.display());
        }
    }
}

fn keyable(app: &str) -> bool {
    !app.is_empty() && app != TOTAL && !app.starts_with(' ') && !app.contains(['=', '[', ']', '\n'])
}

fn read(file: &Path) -> BTreeMap<String, BTreeMap<String, f64>> {
    let keyfile = glib::KeyFile::new();
    if let Err(error) = keyfile.load_from_file(file, glib::KeyFileFlags::NONE) {
        if !error.matches(glib::FileError::Noent) {
            tracing::warn!("cannot read screen time from {}: {error}", file.display());
        }
        return BTreeMap::new();
    }
    keyfile
        .groups()
        .iter()
        .map(|day| {
            let times = keyfile
                .keys(day)
                .map(|keys| {
                    keys.iter()
                        .filter_map(|app| {
                            let seconds = keyfile.uint64(day, app).ok()?;
                            Some((app.to_string(), seconds as f64))
                        })
                        .collect()
                })
                .unwrap_or_default();
            (day.to_string(), times)
        })
        .collect()
}

impl State {
    /// Counts the time since it last did, as things were, and on from now
    /// as they are, once the app in front changed or it stopped or started.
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
        let (Ok(today), now) = (glib::DateTime::now_local(), Instant::now()) else {
            return;
        };
        let Ok(day) = today.format("%F") else {
            return;
        };
        let counted = screen_time.counting.is_some();
        screen_time.count(now, &day, counting, front);
        if counted {
            screen_time.save(now, &today);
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
}
