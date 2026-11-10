//! The Control Center over the whole of a Mobile display, under the bar and
//! over the dock:
//! the card's top row, tiles and notifications on the backdrop the app grid
//! has, down to the bottom edge, or with the display on its side the tiles
//! on the left half and the notifications on the right. A finger down from
//! the top edge brings it in, and Meridian poses it while the finger has
//! it; a tap on the bar runs the same motion by itself.

use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Anchor, KeyboardInteractivity, Keysym, Layer, LayerOptions, Output, Surface, View,
    column, empty, label, layer, overlay, row,
    style::{Style, Tier},
};

use super::{CARD_PADDING, Event, GLIDE, SPACING};
use crate::{
    app_grid::Pull,
    bar::{Bars, Message},
};

const NAMESPACE: &str = "control-center";
const ZOOMED: f32 = 0.94;
const NONE_FONT: &str = "Adwaita Sans 11";
const NONE_OPACITY: f32 = 0.6;

impl Bars {
    pub(in crate::bar) fn whole_on(&self) -> Option<&Output> {
        let open = self.open.as_ref().filter(|_| self.center_open())?;
        crate::mobile::display(&self.outputs).filter(|mobile| mobile.name == open.output)
    }

    pub(in crate::bar) fn mobile_bar(&self, output: &str) -> bool {
        crate::mobile::display(&self.outputs).is_some_and(|mobile| mobile.name == output)
    }

    pub(super) fn sideways(output: &Output) -> bool {
        output.width > output.height
    }

    pub(in crate::bar) fn center_pulled(&mut self, pull: Pull) {
        match pull {
            Pull::Open(output) => {
                self.open_center(Some(&output));
                self.center.pulled = true;
            }
            Pull::Kept => self.center.pulled = false,
            Pull::Shut => self.menu_closed(),
        }
    }

    pub(super) fn whole_card(&self, style: &Style, output: &Output) -> View<Message> {
        let notices = self.notices_view(style).unwrap_or_else(|| {
            label(gettext("No Notifications"))
                .font(NONE_FONT)
                .opacity(NONE_OPACITY)
                .align(Align::Center, Align::Center)
                .expand(true, true)
                .key("notices")
        });
        // The tiles at their own height, the notifications taking the rest.
        let mut tiles = vec![self.top_row(style)];
        tiles.extend(
            self.controls_view(style)
                .map(|controls| controls.expand(true, false)),
        );
        if !Self::sideways(output) {
            tiles.push(notices);
            return column(tiles).spacing(SPACING);
        }
        let inside = self.card_inside();
        let half = |view: View<Message>| {
            view.least(inside, 0.0)
                .most_across(inside)
                .align(Align::Start, Align::Fill)
        };
        row([
            half(column(tiles).spacing(SPACING)),
            half(column([notices])),
        ])
        .spacing(CARD_PADDING.left + CARD_PADDING.right)
    }

    pub(in crate::bar) fn whole_center(&self, style: &Style) -> Option<Surface<Message>> {
        let output = self.whole_on()?;
        let mut content = self
            .pages_view(style)
            .margin(CARD_PADDING)
            .align(Align::Fill, Align::Fill);
        if self.center.editing.on {
            content = content
                .holds_presses()
                .on_press_within(|x, y| Message::Center(Event::PressedAt(x, y)));
        }
        let root = overlay([
            empty().expand(true, true).part(style, Tier::Backdrop),
            content,
        ])
        .focusable(false)
        .on_press(Message::Center(Event::Close))
        .on_key(|keystroke| {
            (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                .then_some(Message::Center(Event::Close))
        });
        let surface = layer(
            NAMESPACE,
            // Down to the bottom edge, over a dock that keeps room, but
            // under the bar.
            LayerOptions {
                layer: Layer::Top,
                anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
                exclusive_zone: -1,
                margins: [self.zone(), 0, 0, 0],
                keyboard: KeyboardInteractivity::Exclusive,
                output: Some(output.name.clone()),
                namespace: NAMESPACE.to_owned(),
                ..LayerOptions::default()
            },
            root,
        );
        Some(if self.center.pulled {
            surface
        } else {
            surface.zooming(GLIDE, ZOOMED)
        })
    }
}
