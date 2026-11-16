//! The bar and the dock of a Mobile display, which meridian-shell reads
//! there in place of the panel's and the dock's own settings.

use gio::prelude::*;
use meridian_config::groups;
use meridian_i18n::gettext;
use meridian_toolkit::Widget;
use meridian_toolkit::{Sender, View, sections, switch_row};

use crate::{
    config,
    edge_style::{self, EdgeStyle, Kept},
    rows::{group, installed_settings},
    window::{Message as Shown, Page, Ui},
};

pub const NAME: &str = "mobile";
const CLOCK_FORMAT: &str = "clock-format";

#[derive(Clone)]
pub enum Message {
    DockStyle(edge_style::Message),
}

struct Mobile {
    interface: Option<gio::Settings>,
    dock_style: EdgeStyle,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(Mobile {
        dock_style: EdgeStyle::kept_in(Some(Box::new(Dock)), "mobile-dock-color", |message| {
            Shown::Mobile(Message::DockStyle(message))
        }),
        interface: installed_settings(sender, "org.gnome.desktop.interface"),
    })
}

struct Dock;

impl Kept for Dock {
    fn style_row(&self) -> View<Shown> {
        config::choices::<groups::Mobile, _>(
            |mobile| &mut mobile.dock_style,
            "dock-style",
            gettext("Style"),
            "",
            vec![
                (groups::DockStyle::Transparent, gettext("Transparent")),
                (groups::DockStyle::Solid, gettext("Solid")),
            ],
        )
    }

    fn style(&self) -> String {
        match config::get::<groups::Mobile>().dock_style {
            groups::DockStyle::Transparent => "transparent",
            groups::DockStyle::Solid => "solid",
        }
        .to_owned()
    }

    fn color(&self) -> String {
        config::get::<groups::Mobile>().dock_solid_color
    }

    fn set_color(&self, color: &str) {
        let color = color.to_owned();
        config::change::<groups::Mobile>(|mobile| mobile.dock_solid_color = color);
    }
}

impl Mobile {
    fn twenty_four_hours(&self, format: groups::ClockFormat) -> bool {
        match format {
            groups::ClockFormat::TwentyFourHour => true,
            groups::ClockFormat::TwelveHour => false,
            groups::ClockFormat::System => self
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

    fn view(&self, ui: &Ui) -> View<Shown> {
        let mobile = config::get::<groups::Mobile>();
        let twenty_four = self.twenty_four_hours(mobile.clock_format);
        let written = if twenty_four {
            groups::ClockFormat::TwelveHour
        } else {
            groups::ClockFormat::TwentyFourHour
        };
        let heights = groups::Mobile::BAR_HEIGHTS;
        let bar = [
            switch_row(
                gettext("24-Hour Clock"),
                twenty_four,
                config::changing::<groups::Mobile>(move |mobile| mobile.clock_format = written),
            )
            .key(CLOCK_FORMAT)
            .into(),
            config::switch::<groups::Mobile>(
                |mobile| &mut mobile.battery_percentage,
                "battery-percentage",
                gettext("Battery Percentage"),
                "",
            ),
            config::scale::<groups::Mobile, _>(
                ui,
                |mobile| &mut mobile.bar_height,
                "bar-height",
                gettext("Height"),
                (f64::from(*heights.start()), f64::from(*heights.end())),
            ),
            config::scale::<groups::Mobile, _>(
                ui,
                |mobile| &mut mobile.side_room,
                "side-room",
                gettext("Side Room"),
                (0.0, f64::from(groups::Mobile::MOST_SIDE_ROOM)),
            ),
        ];
        let home = config::choices::<groups::Mobile, _>(
            |mobile| &mut mobile.home_grid,
            "home-grid",
            gettext("Home Grid"),
            gettext("Columns by rows, upright"),
            (groups::Mobile::HOME_GRIDS.into_iter())
                .map(|grid| (grid.to_owned(), grid.replace('x', "\u{d7}")))
                .collect(),
        );
        let icon_size = config::choices::<groups::Mobile, _>(
            |mobile| &mut mobile.home_icon_size,
            "home-icon-size",
            gettext("Icon Size"),
            gettext("On home's pages; the dock keeps its own"),
            vec![
                (groups::IconSize::Small, gettext("Small")),
                (groups::IconSize::Medium, gettext("Medium")),
                (groups::IconSize::Large, gettext("Large")),
            ],
        );
        let dock = self.dock_style.rows();
        sections([
            group(
                gettext("Bar"),
                gettext(
                    "Side Room keeps the time and the status icons clear of the screen's \
                     rounded corners, and the Control Center's header with them",
                ),
                bar,
            )
            .key("bar"),
            group(
                gettext("Home"),
                "",
                [
                    config::switch::<groups::Mobile>(
                        |mobile| &mut mobile.home_search,
                        "home-search",
                        gettext("Search Field"),
                        "",
                    ),
                    home,
                    icon_size,
                ],
            )
            .key("home"),
            group(gettext("Dock"), "", dock).key("dock"),
        ])
        .into()
    }

    fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        self.dock_style.dialog(ui)
    }
}
