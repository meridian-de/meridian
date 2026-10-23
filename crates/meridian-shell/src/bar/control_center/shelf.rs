//! The shelf: the Control Center as a wide drawer hung from the bar, its
//! switches in pages of eight beside the player and the sliders. On a
//! display narrower than that it takes the display's width, less the
//! margins, and stacks them.

use meridian_toolkit::{
    Align, Keysym, Sides, View, column, empty, overlay, row,
    style::{Style, Tier},
};

use super::{CARD_MARGIN, Event, GLIDE};
use crate::bar::{Bars, Message, applets::MENU_GAP};

const PADDING: Sides = Sides {
    top: 16.0,
    right: 18.0,
    bottom: 14.0,
    left: 18.0,
};
const RADIUS: f32 = 30.0;
const SPACING: f32 = 14.0;
const SWITCHES_WIDTH: f32 = 478.0;
const LEVELS_WIDTH: f32 = 360.0;
const RULE_ROOM: f32 = 18.0;
const LEVELS_SPACING: f32 = 10.0;
const RULE: f32 = 1.0;
const RULE_OPACITY: f32 = 0.1;
const WIDTH: f32 =
    PADDING.left + SWITCHES_WIDTH + 2.0 * RULE_ROOM + RULE + LEVELS_WIDTH + PADDING.right;

impl Bars {
    pub(super) fn shelf_frame(&self, style: &Style, output: &str) -> View<Message> {
        let (width, height) = self.output_size(output);
        let under = self
            .center
            .buttons
            .get(output)
            .map_or(0.0, |button| button.y + button.height)
            + MENU_GAP
            - CARD_MARGIN.top;
        let (across, narrow) = self.shelf_across(output);
        let shown = self.shown_in(&self.layout_shown());
        let has = |id: &str| shown.iter().any(|(control, _)| control.id == id);
        let mut levels = Vec::new();
        if has("media") {
            levels.push(self.media_view(style, true));
        }
        levels.extend(self.shelf_levels(style, has("display"), has("sound")));
        let switches = self.pages_view(style, true);
        let body = if narrow {
            column([switches, column(levels).spacing(LEVELS_SPACING)]).spacing(SPACING)
        } else {
            let rule = empty()
                .least(RULE, 0.0)
                .fill(meridian_toolkit::Paint::Current(RULE_OPACITY))
                .align(Align::Center, Align::Fill)
                .margin(Sides {
                    left: RULE_ROOM,
                    right: RULE_ROOM,
                    ..Sides::default()
                });
            row([
                switches
                    .least(SWITCHES_WIDTH, 0.0)
                    .most_across(SWITCHES_WIDTH)
                    .align(Align::Start, Align::Start),
                rule,
                column(levels)
                    .spacing(LEVELS_SPACING)
                    .least(LEVELS_WIDTH, 0.0)
                    .most_across(LEVELS_WIDTH)
                    .align(Align::Start, Align::Start),
            ])
        };
        let mut parts = vec![self.top_row(style, true), body];
        parts.extend(self.shelf_notices(style, self.shelf_box_width(output)));
        let drawer = overlay([column(parts).spacing(SPACING).margin(PADDING)])
            .least(across, 0.0)
            .most_across(across)
            .radius(RADIUS)
            .part(style, Tier::Card)
            .animate(GLIDE)
            .holds_presses()
            .margin(CARD_MARGIN)
            .align(Align::Center, Align::Start);
        overlay([drawer])
            .least(width, (height - under).max(0.0))
            .most_down((height - under).max(0.0))
            .focusable(false)
            .on_press(Message::Center(Event::Close))
            .on_key(|keystroke| {
                (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                    .then_some(Message::Center(Event::Close))
            })
    }

    fn shelf_across(&self, output: &str) -> (f32, bool) {
        let room = self.output_size(output).0 - CARD_MARGIN.left - CARD_MARGIN.right;
        if room < WIDTH {
            (room, true)
        } else {
            (WIDTH, false)
        }
    }

    pub(super) fn shelf_box_width(&self, output: &str) -> f32 {
        let inside = self.shelf_across(output).0 - PADDING.left - PADDING.right;
        ((inside - super::notices::BOXES_SPACING) / 2.0).max(0.0)
    }

    fn output_size(&self, output: &str) -> (f32, f32) {
        #[expect(clippy::cast_precision_loss, reason = "sizes of a display")]
        self.outputs
            .iter()
            .find(|shown| shown.name == output)
            .map_or((0.0, 0.0), |shown| {
                (shown.width as f32, shown.height as f32)
            })
    }
}
