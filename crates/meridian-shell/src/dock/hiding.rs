//! A dock that hides: always out, out of the way with a row of pixels left
//! at its edge for the pointer to find, or out of the way only while a
//! window is where it would be.

use std::time::Duration;

use meridian_config::groups;
use meridian_toolkit::Output;

use super::{Message, Row, layout::PLATE_PADDING};
use crate::{edge::Edge, wayland::Rect};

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
        // On a Mobile display it is part of home, under the apps, and so
        // always out.
        let wanted = if self.on_mobile() {
            Visibility::Always
        } else {
            Self::visibility_set()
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

    fn visibility_set() -> Visibility {
        match Self::settings().visibility {
            groups::DockVisibility::Autohide => Visibility::Autohide,
            groups::DockVisibility::Dodge => Visibility::Dodge,
            groups::DockVisibility::Always => Visibility::Always,
        }
    }

    /// Out as two fingers rising from the bottom of the touchscreen ask,
    /// then hidden again as it hides otherwise, unless held.
    pub(super) fn reveal_a_while(&mut self) {
        self.reveal(true);
        self.hide_timer = Some(self.sender.after(REVEALED, Message::HideNow));
    }

    pub(super) fn follow_finger(&mut self, rise: f32) {
        if self.revealed || self.under_card || self.under_popup {
            return;
        }
        self.hide_timer = None;
        let laid = self.laid();
        let height = self.height(&laid);
        let reach = self.row_below() + laid.rest_height + 2.0 * PLATE_PADDING;
        self.sunk = (reach - rise).clamp(0.0, height);
        self.following = true;
    }

    pub(super) fn keep_clear(&mut self) {
        self.give_way_to_card();
        self.give_way_to_popup();
        match self.visibility {
            Visibility::Dodge if !self.covered() && !self.under_popup => self.reveal(true),
            Visibility::Always => {}
            _ => self.hide_soon(),
        }
    }

    pub(super) fn give_way_to_popup(&mut self) {
        let under_popup = self.visibility == Visibility::Dodge
            && self.menu.is_none()
            && !self.in_overview
            && !self.over_apps
            && self.display().is_some_and(|display| {
                let Some(popup) = self.shell.wayland.popup() else {
                    return false;
                };
                let plate = self.plate_on_display(display);
                let resting = Rect {
                    x: display.x + plate.x,
                    y: display.y + plate.y,
                    ..plate
                };
                popup.intersects(&resting)
            });
        if std::mem::replace(&mut self.under_popup, under_popup) == under_popup {
            return;
        }
        if under_popup {
            self.reveal(false);
        } else if self.visibility == Visibility::Always
            || self.in_overview
            || self.over_apps
            || (self.visibility == Visibility::Dodge && !self.covered())
        {
            self.reveal(true);
        }
    }

    /// Goes while the Control Center's card reaches where the plate is when
    /// the dock is out, for nothing on the card to be under it, and comes
    /// back as it hides otherwise once the card no longer does. Its room is
    /// kept, so that no window moves for a card that comes and goes.
    pub(super) fn give_way_to_card(&mut self) {
        let under_card = self.display().is_some_and(|display| {
            self.shell
                .open_card
                .over(&display.name, &self.plate_on_display(display))
        });
        if std::mem::replace(&mut self.under_card, under_card) == under_card {
            return;
        }
        if under_card {
            self.reveal(false);
        } else if self.visibility == Visibility::Always || self.in_overview || self.over_apps {
            self.reveal(true);
        } else {
            self.keep_clear();
        }
    }

    fn plate_on_display(&self, display: &Output) -> Rect {
        let laid = self.laid();
        let height = self.height(&laid);
        let (left, right) = self.plate_ends(&laid);
        let plate_height = laid.rest_height + 2.0 * PLATE_PADDING;
        let top = height - self.row_below() - plate_height;
        let on = self.on_surface(height);
        let ((x, y), (width, tall)) = on.box_of((left, top), (right - left, plate_height));
        // The surface's corner on the display: at its foot, or on a side
        // as far down as it is long from the foot.
        #[expect(clippy::cast_precision_loss, reason = "displays are well within f32")]
        let (display_width, display_height) = (display.width as f32, display.height as f32);
        let (from_x, from_y) = match on.edge {
            Edge::Left => (0.0, display_height - self.length()),
            Edge::Right => (display_width - height, display_height - self.length()),
            Edge::Top | Edge::Bottom => (0.0, display_height - height),
        };
        #[expect(clippy::cast_possible_truncation, reason = "places on a display")]
        Rect {
            x: (from_x + x) as i32,
            y: (from_y + y) as i32,
            width: width as i32,
            height: tall as i32,
        }
    }

    fn covered(&self) -> bool {
        let Some(display) = self.display() else {
            return false;
        };
        let plate = self.plate_on_display(display);
        let resting = Rect {
            x: display.x + plate.x,
            y: display.y + plate.y,
            ..plate
        };
        // The window in use, and the tiled ones, which share the room
        // between them: a window floating beside the one in use, under the
        // dock, is not what the user is looking at. One whose place is not
        // told yet, as a window just opened, is taken to be in the way, or
        // the dock would come out between one app and the next.
        self.shell.wayland.windows().iter().any(|window| {
            (window.activated || window.tiled)
                && !window.minimized
                && window.frame.is_none_or(|frame| frame.intersects(&resting))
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
            || self.over_apps
            || self.dragging();
        if hide && !held {
            self.reveal(false);
        }
    }

    pub(super) fn reveal(&mut self, shown: bool) {
        let shown = shown && !self.under_card && !self.under_popup;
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
            self.height(&laid)
        };
    }
}
