//! Typing in the overview: the shell shows the field and the results, so the
//! keys go to it, and what the overview draws fades out while the results
//! are there.

use std::time::Instant;

use super::Overview;
use crate::{
    animation::{Animated, Spring},
    control::{Response, SearchSignal},
    seat::keyboard::Keysym,
    state::State,
};

#[derive(Debug, Default)]
pub(super) struct Search {
    /// The shell has been given the keys since the first typed, and has not
    /// said it is done with them.
    pub active: bool,
    /// It has text, so the results are shown in place of the windows.
    pub filled: bool,
    /// How far the results have taken the place of the windows, from 0 to 1.
    pub found: Animated,
}

impl Overview {
    /// How much of what it draws over the wallpaper is left, from 1 to 0
    /// as the results come, or the app grid over it.
    pub fn cover(&self, now: Instant) -> f64 {
        let grid = self.grid.map_or(0.0, |grid| grid.value(now));
        (1.0 - self.search.found.value(now)) * (1.0 - grid)
    }

    /// How far what it draws over the wallpaper is shown: open, not given
    /// way to the results, and on a Mobile display past a finger moving on.
    pub fn content(&self, now: Instant) -> f64 {
        self.progress(now) * self.cover(now) * self.others(now)
    }

    pub(super) fn filled(&self) -> bool {
        self.search.filled
    }
}

fn named(keysym: Keysym) -> Option<&'static str> {
    Some(match keysym {
        Keysym::Escape => "Escape",
        Keysym::Return | Keysym::KP_Enter => "Return",
        Keysym::BackSpace => "BackSpace",
        Keysym::Delete => "Delete",
        Keysym::Up => "Up",
        Keysym::Down => "Down",
        Keysym::Left => "Left",
        Keysym::Right => "Right",
        Keysym::Tab => "Tab",
        Keysym::ISO_Left_Tab => "ISO_Left_Tab",
        _ => return None,
    })
}

impl State {
    pub(super) fn overview_search_key(&mut self, keysym: Keysym, typed: Option<char>) -> bool {
        let output = self.current_output().map(|output| output.name());
        let Some(overview) = self
            .shell
            .overview
            .as_mut()
            .filter(|overview| overview.active)
        else {
            return false;
        };
        let text = typed.filter(|character| !character.is_control());
        let key = if overview.search.active {
            named(keysym).map(str::to_owned).or(text.map(String::from))
        } else {
            text.filter(|character| !character.is_whitespace())
                .map(String::from)
        };
        let Some(key) = key else {
            return false;
        };
        if !overview.search.active {
            let Some(output) = output else {
                return false;
            };
            overview.search.active = true;
            self.shell_actions.activate_with(
                "overview-search-begin",
                Some(meridian_loop::bus::owned(output)),
            );
        }
        let key_variant = meridian_loop::bus::owned(key.as_str());
        self.shell_actions
            .activate_with("overview-search-key", Some(key_variant.clone()));
        match key.as_str() {
            // The shell ends it on Escape, and the next key must not go to it.
            "Escape" => self.follow_search(SearchSignal::Ended),
            "Return" => {}
            _ => self.repeat_action("overview-search-key", Some(key_variant)),
        }
        true
    }

    pub(crate) fn begin_overview_search(&mut self) {
        let Some(output) = self.current_output().map(|output| output.name()) else {
            return;
        };
        let Some(overview) = self
            .shell
            .overview
            .as_mut()
            .filter(|overview| overview.active && !overview.search.active)
        else {
            return;
        };
        overview.search.active = true;
        self.shell_actions.activate_with(
            "overview-search-begin",
            Some(meridian_loop::bus::owned(output)),
        );
        self.follow_search(SearchSignal::Filled);
    }

    pub(crate) fn overview_search_signal(&mut self, signal: SearchSignal) -> Response {
        self.follow_search(signal);
        Response::Done
    }

    fn follow_search(&mut self, signal: SearchSignal) {
        let now = Instant::now();
        let speed = self.overview_speed();
        let Some(overview) = self
            .shell
            .overview
            .as_mut()
            .filter(|overview| overview.active)
        else {
            return;
        };
        let search = &mut overview.search;
        match signal {
            SearchSignal::Filled => {
                search.active = true;
                search.filled = true;
            }
            SearchSignal::Emptied | SearchSignal::Ended => {
                search.active = false;
                search.filled = false;
            }
        }
        let shown = if search.filled { 1.0 } else { 0.0 };
        search.found = search
            .found
            .toward(shown, Spring::SWIFT.at_speed(speed), now);
    }

    pub(super) fn end_overview_search(&mut self) {
        self.shell_actions.activate_with(
            "overview-search-key",
            Some(meridian_loop::bus::owned("Escape")),
        );
        self.follow_search(SearchSignal::Ended);
    }
}

impl Search {
    pub(super) fn moving(&self, now: Instant) -> bool {
        !self.found.done(now)
    }

    /// Fades the results out as the overview closes, so that the windows do
    /// not appear all at once.
    pub(super) fn withdraw(&mut self, now: Instant, speed: f64) {
        self.active = false;
        self.filled = false;
        self.found = self.found.toward(0.0, Spring::SWIFT.at_speed(speed), now);
    }
}
