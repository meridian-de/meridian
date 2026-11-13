//! The bar and the dock of a Mobile display, which meridian-shell reads
//! there in place of the panel's and the dock's own settings, and the
//! handle over its bottom edge.

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{Sender, View, preferences_page, style::Style, switch_row};

use crate::{
    edge_style::{self, EdgeStyle, Keys},
    rows::{Choice, choices, group, installed_settings, scale, switch},
    window::{Message as Shown, Page, Ui},
};

pub const NAME: &str = "mobile";
const SCHEMA: &str = "org.meridian.mobile";
const CLOCK_FORMAT: &str = "clock-format";
const MOST_SIDE_ROOM: f64 = 96.0;
const HEIGHTS: (f64, f64) = (32.0, 64.0);
const GESTURE_HANDLE: &str = "gesture-handle";
const HANDLE_HEIGHTS: (f64, f64) = (20.0, 40.0);
const HANDLE_WIDTHS: (f64, f64) = (80.0, 240.0);

#[derive(Clone)]
pub enum Message {
    DockStyle(edge_style::Message),
}

struct Mobile {
    mobile: Option<gio::Settings>,
    interface: Option<gio::Settings>,
    dock_style: EdgeStyle,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let mobile = installed_settings(sender, SCHEMA);
    let keys = Keys {
        style: "dock-style",
        color: "dock-solid-color",
    };
    Box::new(Mobile {
        dock_style: EdgeStyle::with_keys(
            mobile.clone(),
            keys,
            dock_styles,
            "mobile-dock-color",
            |message| Shown::Mobile(Message::DockStyle(message)),
        ),
        interface: installed_settings(sender, "org.gnome.desktop.interface"),
        mobile,
    })
}

const HOME_GRIDS: [&str; 8] = ["3x4", "4x3", "4x6", "5x4", "5x5", "5x6", "6x5", "6x6"];

fn dock_styles(_: &gio::Settings) -> Vec<Choice> {
    vec![
        Choice::new("transparent", gettext("Transparent")),
        Choice::new("solid", gettext("Solid")),
    ]
}

fn bottom_edge(ui: &Ui, style: &Style, mobile: &gio::Settings) -> Vec<View<Shown>> {
    let mut rows = vec![switch(
        style,
        mobile,
        GESTURE_HANDLE,
        gettext("Gesture Handle"),
        gettext("Marks where a swipe up goes home; apps end above it"),
    )];
    if mobile.boolean(GESTURE_HANDLE) {
        rows.extend([
            scale(
                ui,
                style,
                mobile,
                "gesture-handle-height",
                gettext("Height"),
                HANDLE_HEIGHTS,
            ),
            scale(
                ui,
                style,
                mobile,
                "gesture-handle-width",
                gettext("Width"),
                HANDLE_WIDTHS,
            ),
        ]);
    }
    rows
}

impl Mobile {
    fn twenty_four_hours(&self, mobile: &gio::Settings) -> bool {
        match mobile.string(CLOCK_FORMAT).as_str() {
            "24h" => true,
            "12h" => false,
            _ => self
                .interface
                .as_ref()
                .is_none_or(|interface| interface.string("clock-format") != "12h"),
        }
    }
}

impl Page for Mobile {
    fn update(&mut self, _: &Ui, message: &Shown) {
        match message {
            Shown::Mobile(Message::DockStyle(message)) => self.dock_style.update(message),
            Shown::Escape if self.dock_style.choosing_color() => {
                self.dock_style.update(&edge_style::Message::Close);
            }
            _ => {}
        }
    }

    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let Some(mobile) = &self.mobile else {
            return preferences_page(Vec::new());
        };
        let twenty_four = self.twenty_four_hours(mobile);
        let written = if twenty_four { "12h" } else { "24h" };
        let bar = [
            switch_row(
                style,
                gettext("24-Hour Clock"),
                "",
                twenty_four,
                Shown::Write(mobile.clone(), CLOCK_FORMAT, written.to_variant()),
            )
            .key(CLOCK_FORMAT),
            switch(
                style,
                mobile,
                "battery-percentage",
                gettext("Battery Percentage"),
                "",
            ),
            scale(ui, style, mobile, "bar-height", gettext("Height"), HEIGHTS),
            scale(
                ui,
                style,
                mobile,
                "side-room",
                gettext("Side Room"),
                (0.0, MOST_SIDE_ROOM),
            ),
        ];
        let home = choices(
            ui,
            style,
            mobile,
            "home-grid",
            gettext("Home Grid"),
            gettext("Columns by rows, upright"),
            HOME_GRIDS
                .into_iter()
                .map(|grid| Choice::new(grid, grid.replace('x', "\u{d7}")))
                .collect(),
            None,
        );
        let icon_size = choices(
            ui,
            style,
            mobile,
            "home-icon-size",
            gettext("Icon Size"),
            gettext("On home's pages; the dock keeps its own"),
            vec![
                Choice::new("small", gettext("Small")),
                Choice::new("medium", gettext("Medium")),
                Choice::new("large", gettext("Large")),
            ],
            None,
        );
        let dock = self.dock_style.rows(ui, style);
        preferences_page([
            group(
                style,
                gettext("Bar"),
                gettext(
                    "Side Room keeps the time and the status icons clear of the screen's \
                     rounded corners, and the Control Center's header with them",
                ),
                bar,
            )
            .key("bar"),
            group(
                style,
                gettext("Home"),
                "",
                [
                    switch(style, mobile, "home-search", gettext("Search Field"), ""),
                    home,
                    icon_size,
                ],
            )
            .key("home"),
            group(style, gettext("Dock"), "", dock).key("dock"),
            group(
                style,
                gettext("Bottom Edge"),
                "",
                bottom_edge(ui, style, mobile),
            )
            .key("bottom-edge"),
        ])
    }

    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        self.dock_style.dialog(ui, style)
    }
}
