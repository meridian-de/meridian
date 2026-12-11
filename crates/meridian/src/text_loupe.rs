//! The loupe over text a finger selects, in any app: while a finger drags
//! in the app whose text field is in use and the field's cursor goes along
//! with it, as when a selection's handle or the caret is dragged, the text
//! there shows larger in a pill just above the line. It slides sideways
//! with the finger and keeps to the line, is there at once and fades out as
//! the finger lifts. A drag that scrolls leaves the cursor behind and shows
//! none. GTK's own loupe is hidden by the shell, so there are never two, and
//! where it would be tells the line in GTK apps.

use std::time::Instant;

use wayland_server::{Resource, protocol::wl_surface::WlSurface};

use crate::{
    animation::{Animated, Spring},
    geometry::{Logical, Point, Rectangle, Size},
    outputs::Output,
    render::CardIds,
    shell::output_area,
    state::{Shell, State},
};

/// The pill, in the layout, and how much larger the text in it shows.
pub const SIZE: (f64, f64) = (120.0, 56.0);
pub const ZOOM: f64 = 1.5;
const ABOVE_LINE: f64 = 8.0;
const ALONG_ACROSS: f64 = 48.0;
const ALONG_BELOW: f64 = 96.0;
/// A popup's anchor at least this tall is a line of text.
const MIN_LINE: i32 = 4;

#[derive(Debug)]
struct Finger {
    id: u32,
    surface: WlSurface,
    cursor: Option<Rectangle<i32, Logical>>,
    pointed: Option<Rectangle<f64, Logical>>,
}

#[derive(Debug)]
pub struct TextLoupe {
    finger: Option<Finger>,
    at: Point<f64, Logical>,
    following: bool,
    shown: Animated,
    line: Rectangle<f64, Logical>,
    pub card: CardIds,
}

impl Default for TextLoupe {
    fn default() -> Self {
        Self {
            finger: None,
            at: Point::default(),
            following: false,
            shown: Animated::at(0.0),
            line: Rectangle::default(),
            card: CardIds::new(),
        }
    }
}

/// What the loupe shows on an output and how: where the pill is, what of
/// the layout it shows larger, and how far it shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub pill: Rectangle<f64, Logical>,
    pub source: Rectangle<f64, Logical>,
    pub alpha: f32,
}

impl TextLoupe {
    pub fn animating(&self, now: Instant) -> bool {
        !self.shown.done(now)
    }
}

fn can_point_from_popup(
    anchor_height: i32,
    same_client: bool,
    has_text_field: bool,
    has_menu_grab: bool,
) -> bool {
    anchor_height >= MIN_LINE && same_client && has_text_field && !has_menu_grab
}

fn along(cursor: Rectangle<f64, Logical>, at: Point<f64, Logical>) -> bool {
    let middle = cursor.loc.x + cursor.size.w / 2.0;
    let below = at.y - (cursor.loc.y + cursor.size.h);
    (middle - at.x).abs() <= ALONG_ACROSS && (-cursor.size.h..=ALONG_BELOW).contains(&below)
}

fn placed(
    line: Rectangle<f64, Logical>,
    across: f64,
    area: Rectangle<f64, Logical>,
) -> (Rectangle<f64, Logical>, Rectangle<f64, Logical>) {
    let (width, height) = SIZE;
    let source_size = Size::from((width / ZOOM, height / ZOOM));
    let middle_y = line.loc.y + line.size.h / 2.0;
    let source = Rectangle::new(
        Point::from((across - source_size.w / 2.0, middle_y - source_size.h / 2.0)),
        source_size,
    );
    let most_x = (area.loc.x + area.size.w - width).max(area.loc.x);
    let x = (across - width / 2.0).clamp(area.loc.x, most_x);
    let y = (line.loc.y - ABOVE_LINE - height).max(area.loc.y);
    (
        Rectangle::new(Point::from((x, y)), Size::from(SIZE)),
        source,
    )
}

impl Shell {
    fn has_text_field(&self, client_of: &WlSurface) -> bool {
        self.text_input
            .field_surface()
            .is_some_and(|surface| surface.id().same_client_as(&client_of.id()))
    }

    fn cursor_of(&self, client_of: &WlSurface) -> Option<Rectangle<i32, Logical>> {
        let (surface, cursor) = self.text_input.cursor()?;
        if !surface.id().same_client_as(&client_of.id()) {
            return None;
        }
        let origin = self.surface_origin(&surface)?;
        Some(Rectangle::new(origin + cursor.loc, cursor.size))
    }

    /// What the loupe shows on `output` at `now`, when it shows there.
    pub fn text_loupe_view(&self, output: &Output, now: Instant) -> Option<View> {
        let loupe = &self.text_loupe;
        let alpha = loupe.shown.value(now).clamp(0.0, 1.0) as f32;
        if alpha <= 0.0 {
            return None;
        }
        let area = output_area(output).to_f64();
        if !area.contains(loupe.at) {
            return None;
        }
        let (pill, source) = placed(loupe.line, loupe.at.x, area);
        Some(View {
            pill,
            source,
            alpha,
        })
    }
}

impl State {
    pub(crate) fn text_loupe_down(
        &mut self,
        id: u32,
        surface: &WlSurface,
        at: Point<f64, Logical>,
    ) {
        if self.shell.text_loupe.finger.is_some() {
            return;
        }
        let finger = Finger {
            id,
            surface: surface.clone(),
            cursor: self.shell.cursor_of(surface),
            pointed: None,
        };
        let loupe = &mut self.shell.text_loupe;
        loupe.finger = Some(finger);
        loupe.at = at;
    }

    pub(crate) fn text_loupe_moved(
        &mut self,
        id: u32,
        surface: &WlSurface,
        at: Point<f64, Logical>,
    ) {
        let Some(finger) = self.shell.text_loupe.finger.as_ref().filter(|f| f.id == id) else {
            return;
        };
        let cursor = self
            .shell
            .cursor_of(surface)
            .filter(|cursor| Some(*cursor) != finger.cursor);
        let line = finger.pointed.or(cursor.map(Rectangle::to_f64));
        self.shell.text_loupe.at = at;
        self.text_loupe_follow(line);
    }

    pub(crate) fn text_loupe_pointed(
        &mut self,
        popup: &crate::xdg::Popup,
        anchor: Rectangle<i32, Logical>,
    ) {
        let Some(finger) = &self.shell.text_loupe.finger else {
            return;
        };
        let popup_surface = popup.wl_surface();
        let same_client = finger.surface.id().same_client_as(&popup_surface.id());
        let has_text_field = self.shell.has_text_field(popup_surface);
        let has_menu_grab = self.open_menus().is_some() || popup.has_grab();
        if !can_point_from_popup(anchor.size.h, same_client, has_text_field, has_menu_grab) {
            return;
        }
        let Some(window) = popup
            .root()
            .and_then(|root| self.shell.window_by_surface(&root))
        else {
            return;
        };
        let parent = window.content_origin() + popup.parent_offset();
        let line = Rectangle::new(parent + anchor.loc, anchor.size).to_f64();
        if let Some(finger) = &mut self.shell.text_loupe.finger {
            finger.pointed = Some(line);
        }
        self.text_loupe_follow(Some(line));
    }

    fn text_loupe_follow(&mut self, line: Option<Rectangle<f64, Logical>>) {
        let loupe = &mut self.shell.text_loupe;
        if let Some(line) = line {
            if !loupe.following && along(line, loupe.at) {
                loupe.following = true;
                loupe.shown = Animated::at(1.0);
            }
            if loupe.following {
                loupe.line = line;
            }
        }
        if loupe.following {
            self.queue_frame();
        }
    }

    pub(crate) fn text_loupe_up(&mut self, id: u32) {
        if self
            .shell
            .text_loupe
            .finger
            .as_ref()
            .is_none_or(|finger| finger.id != id)
        {
            return;
        }
        let spring = self.shell.desktop.animations.spring(Spring::SWIFT);
        let loupe = &mut self.shell.text_loupe;
        loupe.finger = None;
        if std::mem::replace(&mut loupe.following, false) {
            loupe.shown = loupe.shown.toward(0.0, spring, Instant::now());
            self.queue_frame();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rectangle<f64, Logical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn a_cursor_under_the_finger_on_its_line_goes_along_and_one_scrolled_away_does_not() {
        let cursor = rect(200.0, 100.0, 2.0, 18.0);
        assert!(
            along(cursor, (205.0, 140.0).into()),
            "a handle held under it"
        );
        assert!(along(cursor, (195.0, 108.0).into()), "the caret held on it");
        assert!(!along(cursor, (205.0, 400.0).into()), "scrolled far up");
        assert!(!along(cursor, (400.0, 140.0).into()), "far across");
    }

    #[test]
    fn the_pill_sits_above_the_line_and_stays_on_the_output() {
        let area = rect(0.0, 0.0, 800.0, 600.0);
        let line = rect(300.0, 200.0, 2.0, 20.0);
        let (pill, source) = placed(line, 301.0, area);
        assert_eq!(pill, rect(241.0, 136.0, SIZE.0, SIZE.1));
        assert!((source.size.w * ZOOM - SIZE.0).abs() < 1e-9);
        assert!((source.loc.y + source.size.h / 2.0 - 210.0).abs() < 1e-9);
        let (at_edge, _) = placed(rect(0.0, 10.0, 2.0, 20.0), 5.0, area);
        assert_eq!((at_edge.loc.x, at_edge.loc.y), (0.0, 0.0));
    }

    #[test]
    fn popup_pointing_requires_active_text_field_and_no_menu_grab() {
        assert!(can_point_from_popup(18, true, true, false));
        assert!(!can_point_from_popup(56, true, false, false));
        assert!(!can_point_from_popup(18, true, true, true));
        assert!(!can_point_from_popup(18, false, true, false));
        assert!(!can_point_from_popup(MIN_LINE - 1, true, true, false));
    }
}
