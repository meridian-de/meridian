//! The Control Center over the whole of a Mobile display, under the bar and
//! over the dock: the card's top row, tiles and notifications on the
//! backdrop the app grid has, reaching up under the bar and its header and
//! down to the bottom edge, round there as the card is, or with the display
//! on its side the notifications on the left half and the tiles on the
//! right, a page of them as many rows as fit. A finger down from the top
//! edge brings it in, and Meridian poses it while the finger has it. The
//! tray is there too, behind a chevron in the top row.

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Anchor, Axis, KeyboardInteractivity, Keysym, Layer, LayerOptions, Output, Pose, Sides,
    Surface, Swipe, View,
    canvas::{Driver, Point},
    column, empty, label, layer, overlay, row, scroll,
    style::{Style, Tier},
};

use super::{
    CARD_PADDING, CARD_RADIUS, Event, GLIDE, Page, SPACING, TOP_SPACING,
    parts::{TOP_SYMBOL, page, top_button, top_face},
};
use crate::{
    app_grid::Pull,
    bar::{Bars, Message},
    session,
};

const NAMESPACE: &str = "control-center";
const TRAY_UNFOLDED: &str = "tray-unfolded";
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
            Pull::Open(output) => self.open_center(Some(&output), true),
            Pull::Kept => self.center.pulled = false,
            Pull::Shut => self.menu_gone(),
        }
    }

    pub(in crate::bar) fn slides_center_out(&mut self) -> bool {
        if self.whole_on().is_none() || self.center.pulled {
            return false;
        }
        self.center.pulled = true;
        self.slide_center(None);
        true
    }

    pub(in crate::bar) fn slide_center(&self, output: Option<String>) {
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let way = if output.is_some() { "in" } else { "out" };
            let mut words = vec!["slide", NAMESPACE, way];
            words.extend(output.as_deref());
            if let Err(error) = session::ask_meridian(&words).await {
                tracing::warn!("meridian did not slide the Control Center {way}: {error}");
                sender.send(Message::Center(Event::NotSlid(output)));
            }
        });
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
        // The tiles at their own height, the notifications taking the rest;
        // on its side the tiles take the rest of their half, which tells how
        // many rows of them fit.
        let sideways = Self::sideways(output);
        let mut tiles = vec![self.top_row(style)];
        tiles.extend(self.tray_row(style));
        tiles.extend(self.controls_view(style).map(|controls| {
            if sideways {
                overlay([controls.align(Align::Fill, Align::Start)])
                    .expand(true, true)
                    .on_placed(|placed| Message::Center(Event::TilesRoom(placed.height)))
            } else {
                controls.expand(true, false)
            }
        }));
        if !sideways {
            tiles.push(notices);
            return column(tiles).spacing(SPACING);
        }
        let inside = self.card_inside();
        let half = |view: View<Message>| {
            view.least(inside, 0.0)
                .most_across(inside)
                .align(Align::Start, Align::Fill)
        };
        // The tiles beside the header, level with its time, and the
        // notifications under it.
        let under_header = Sides {
            top: self.header_room(&output.name),
            ..Sides::default()
        };
        row([
            half(column([notices])).margin(under_header),
            half(column(tiles).spacing(SPACING)),
        ])
        .spacing(CARD_PADDING.left + CARD_PADDING.right)
    }

    pub(super) fn under_header(&self, page: Page) -> Sides {
        let Some(output) = self.whole_on() else {
            return Sides::default();
        };
        if page == Page::Card && Self::sideways(output) {
            return Sides::default();
        }
        Sides {
            top: self.header_room(&output.name),
            ..Sides::default()
        }
    }

    pub(super) fn tray_chevron(&self, style: &Style, backed: bool) -> Option<View<Message>> {
        self.whole_on()?;
        if self.tray.faces(TOP_SYMBOL).is_empty() {
            return None;
        }
        let (name, tooltip) = if self.center.tray_unfolded() {
            ("pan-up-symbolic", gettext("Hide App Icons"))
        } else {
            ("pan-down-symbolic", gettext("Show App Icons"))
        };
        Some(top_button(
            style,
            backed,
            name,
            tooltip,
            Message::Center(Event::TrayFolds),
        ))
    }

    fn tray_row(&self, style: &Style) -> Option<View<Message>> {
        if !self.center.tray_unfolded() {
            return None;
        }
        let spot = self.open.clone()?;
        let backed = self.center.top_row_backed();
        let icons: Vec<View<Message>> = self
            .tray
            .faces(TOP_SYMBOL)
            .into_iter()
            .map(|(key, face, tooltip)| {
                let pressed = Message::Tray(super::super::tray::Event::Pressed(
                    spot.clone(),
                    key.clone(),
                    3,
                ));
                top_face(style, backed, face, tooltip, pressed).key(key)
            })
            .collect();
        if icons.is_empty() {
            return None;
        }
        Some(
            scroll(Axis::Across, row(icons).spacing(TOP_SPACING))
                .key("tray")
                .animate(GLIDE),
        )
    }

    pub(in crate::bar) fn open_tray_page(&mut self) {
        self.turn_to(Page::Tray);
    }

    pub(super) fn tray_page(&self, style: &Style) -> View<Message> {
        let back = Message::Center(Event::Back);
        let Some((title, items, shown)) = self.tray.open_menu() else {
            return page(style, "", None, back, Vec::new());
        };
        let menu = crate::program::described_menu(style, items, shown, None, &|picked| {
            Message::Tray(super::super::tray::Event::Menu(picked))
        });
        page(style, &title, None, back, vec![menu])
    }

    pub(in crate::bar) fn whole_center(&self, style: &Style) -> Option<Surface<Message>> {
        let output = self.whole_on()?;
        // Under the bar, which the sheet is the backdrop of; each page keeps
        // clear of its header.
        #[expect(clippy::cast_precision_loss, reason = "the height of a bar")]
        let bar = self.mobile_zone() as f32;
        let mut content = self
            .pages_view(style)
            .margin(Sides {
                top: CARD_PADDING.top + bar,
                ..CARD_PADDING
            })
            .align(Align::Fill, Align::Fill);
        if self.center.editing.on {
            content = content
                .holds_presses()
                .on_press_within(|x, y| Message::Center(Event::PressedAt(x, y)));
        }
        // As Meridian slides the sheet, what is on it stays where it is on
        // the screen, the sheet's edge uncovering it: slid along, it would
        // pass under the header's time.
        #[expect(clippy::cast_precision_loss, reason = "the height of a display")]
        let height = output.height as f32;
        let content = content.driven(
            Driver::CenterSlid,
            Pose {
                offset: Point { x: 0.0, y: height },
                scale: 1.0,
                opacity: 1.0,
            },
        );
        let editing = self.center.editing.on;
        let round = [0.0, 0.0, CARD_RADIUS, CARD_RADIUS];
        let root = overlay([
            empty()
                .expand(true, true)
                .radii(round)
                .part(style, Tier::Backdrop),
            content,
        ])
        .radii(round)
        .clip();
        let root = if editing {
            root
        } else {
            root.shut_by(Swipe::Up)
        };
        let root = root
            .focusable(false)
            .on_press(Message::Center(Event::Close))
            .on_key(|keystroke| {
                (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                    .then_some(Message::Center(Event::Close))
            });
        let surface = layer(
            NAMESPACE,
            // From the top edge, under the bar, down to the bottom edge, over
            // a dock that keeps room.
            LayerOptions {
                layer: Layer::Top,
                anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
                exclusive_zone: -1,
                margins: [0; 4],
                keyboard: KeyboardInteractivity::Exclusive,
                output: Some(output.name.clone()),
                namespace: NAMESPACE.to_owned(),
                ..LayerOptions::default()
            },
            root,
        );
        Some(surface)
    }
}

impl super::Center {
    pub(super) fn tray_unfolded(&self) -> bool {
        self.kept(TRAY_UNFOLDED, false)
    }

    pub(super) fn tray_folds(&self) {
        if let Some(settings) = self
            .settings
            .layout
            .as_ref()
            .filter(|settings| settings.has_key(TRAY_UNFOLDED))
        {
            let unfolded = settings.boolean(TRAY_UNFOLDED);
            if let Err(error) = settings.set_boolean(TRAY_UNFOLDED, !unfolded) {
                tracing::warn!("cannot keep whether the tray is unfolded: {error}");
            }
        }
    }
}
