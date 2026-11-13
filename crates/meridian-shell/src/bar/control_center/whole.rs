//! The Control Center over the whole of a Mobile display, under the bar and
//! over the dock: the card's top row, tiles and notifications on the
//! backdrop the app grid has, reaching up under the bar and its header and
//! down to the bottom edge, round there as the card is, or with the display
//! on its side the notifications on the left half and the tiles on the
//! right, a page of them as many rows as fit. A finger down from the top
//! edge brings it in, and Meridian poses it while the finger has it. The
//! tray is at its bottom left.

use meridian_i18n::gettext;
use meridian_toolkit::meridian::Pulls;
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
    bar::{Bars, Message, tray},
    session,
};

const NAMESPACE: &str = "control-center";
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
        let tray = self.tray_corner(style);
        // Where the last of the tiles ends is how far Meridian has the sheet
        // come before letting go leaves it open.
        let ends_tiles = |view: View<Message>| {
            view.on_placed(|placed| Message::Center(Event::TilesEnd(placed.y + placed.height)))
        };
        let controls = self.controls_view(style);
        let top_row = self.top_row(style);
        let mut tiles = vec![if controls.is_some() {
            top_row
        } else {
            ends_tiles(top_row)
        }];
        tiles.extend(controls.map(|controls| {
            let controls = ends_tiles(controls);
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
            tiles.extend(tray);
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
        let mut left = vec![notices];
        left.extend(tray);
        row([
            half(column(left).spacing(SPACING)).margin(under_header),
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

    fn tray_corner(&self, style: &Style) -> Option<View<Message>> {
        let spot = self.open.clone()?;
        let backed = self.center.top_row_backed();
        let face = |(key, face, tooltip): (String, View<Message>, String)| {
            let pressed = Message::Tray(tray::Event::Pressed(spot.clone(), key.clone(), 3));
            top_face(style, backed, face, tooltip, pressed).key(key)
        };
        let behind = self.tray.faces(TOP_SYMBOL, true);
        let mut icons = Vec::new();
        if !behind.is_empty() {
            let shown = self.tray.behind_shown();
            let name = if shown {
                "pan-start-symbolic"
            } else {
                "pan-end-symbolic"
            };
            let pressed = Message::Tray(tray::Event::Chevron(spot.clone()));
            icons.push(top_button(style, backed, name, gettext("More Icons"), pressed).key(name));
            if shown {
                icons.extend(behind.into_iter().map(&face));
            }
        }
        icons.extend(self.tray.faces(TOP_SYMBOL, false).into_iter().map(&face));
        if icons.is_empty() {
            return None;
        }
        let corner = self.header_sides();
        Some(
            scroll(Axis::Across, row(icons).spacing(TOP_SPACING))
                .key("tray")
                .animate(GLIDE)
                .margin(Sides {
                    top: 0.0,
                    right: (corner - CARD_PADDING.right).max(0.0),
                    bottom: (corner - CARD_PADDING.bottom).max(0.0),
                    left: (corner - CARD_PADDING.left).max(0.0),
                }),
        )
    }

    pub(in crate::bar) fn open_tray_page(&mut self) {
        self.turn_to(Page::Tray);
    }

    pub(in crate::bar) fn close_tray_page(&mut self) {
        self.turn_to(Page::Card);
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
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a place on a display"
        )]
        let pull_extent = self
            .center
            .tiles_end
            .map_or(0, |end| end.ceil().max(0.0) as u32);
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
                pull_extent,
                ..LayerOptions::default()
            },
            root,
        );
        Some(surface)
    }
}
