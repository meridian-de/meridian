//! A dock that hides: always out, out of the way with a row of pixels left
//! at the bottom edge for the pointer to find, or out of the way only while
//! a window is where it would be.

use std::time::Duration;

use gio::prelude::*;

use super::{Message, ROW_BELOW, Row, layout::PLATE_PADDING};
use crate::wayland::Rect;

const HIDE_DELAY: Duration = Duration::from_millis(400);
const REVEALED: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Visibility {
    Always,
    Autohide,
    Dodge,
}

impl Row {
    pub(super) fn apply_visibility(&mut self) {
        let wanted = match self
            .settings
            .as_ref()
            .map(|settings| settings.string("visibility"))
            .as_deref()
        {
            Some("autohide") => Visibility::Autohide,
            Some("dodge") => Visibility::Dodge,
            _ => Visibility::Always,
        };
        if std::mem::replace(&mut self.visibility, wanted) == wanted {
            return;
        }
        if wanted == Visibility::Always {
            self.reveal(true);
        } else {
            self.keep_clear();
        }
    }

    /// Out as two fingers rising from the bottom of the touchscreen ask,
    /// then hidden again as it hides otherwise, unless held.
    pub(super) fn reveal_a_while(&mut self) {
        self.reveal(true);
        self.hide_timer = Some(self.sender.after(REVEALED, Message::HideNow));
    }

    pub(super) fn follow_finger(&mut self, rise: f32) {
        if self.revealed {
            return;
        }
        self.hide_timer = None;
        let laid = self.laid();
        let height = Self::height(&laid);
        let reach = ROW_BELOW + laid.rest_height + 2.0 * PLATE_PADDING;
        self.sunk = (reach - rise).clamp(0.0, height);
        self.following = true;
    }

    pub(super) fn keep_clear(&mut self) {
        match self.visibility {
            Visibility::Dodge if !self.covered() => self.reveal(true),
            Visibility::Always => {}
            _ => self.hide_soon(),
        }
    }

    fn covered(&self) -> bool {
        let Some(display) = self.display() else {
            return false;
        };
        let laid = self.laid();
        let height = Self::height(&laid);
        let (left, right) = self.plate_ends(&laid);
        let plate_height = laid.rest_height + 2.0 * PLATE_PADDING;
        let top = height - ROW_BELOW - plate_height;
        #[expect(clippy::cast_possible_truncation, reason = "places on a display")]
        let resting = Rect {
            x: display.x + left as i32,
            y: display.y + display.height - height as i32 + top as i32,
            width: (right - left) as i32,
            height: plate_height as i32,
        };
        // The window in use, and the tiled ones, which share the room
        // between them: a window floating beside the one in use, under the
        // dock, is not what the user is looking at.
        self.shell.wayland.windows().iter().any(|window| {
            (window.activated || window.tiled)
                && !window.minimized
                && window.frame.is_some_and(|frame| frame.intersects(&resting))
        })
    }

    pub(super) fn hide_soon(&mut self) {
        // Windows moving over the dock ask again every frame.
        if self.hide_timer.is_some() {
            return;
        }
        self.hide_timer = Some(self.sender.after(HIDE_DELAY, Message::HideNow));
    }

    pub(super) fn hide_now(&mut self) {
        self.hide_timer = None;
        let hide = match self.visibility {
            Visibility::Autohide => true,
            Visibility::Dodge => self.covered(),
            Visibility::Always => false,
        };
        let held = self.pointer_inside
            || self.drag_inside
            || self.menu.is_some()
            || self.in_overview
            || self.over_app_grid
            || self.dragging();
        if hide && !held {
            self.reveal(false);
        }
    }

    pub(super) fn reveal(&mut self, shown: bool) {
        self.hide_timer = None;
        let following = std::mem::take(&mut self.following);
        if self.revealed == shown && !following {
            return;
        }
        self.revealed = shown;
        self.sunk = if shown {
            0.0
        } else {
            let laid = self.laid();
            Self::height(&laid)
        };
    }
}
