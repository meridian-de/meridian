//! How the panel looks and tells the time, and the applets on it, which
//! meridian-shell reads.

use meridian_applets::Lane;
use meridian_config::groups;
use meridian_i18n::tr;
use meridian_toolkit::Widget;
use meridian_toolkit::{Sender, View, card_list, section, sections};

use crate::{
    applet_sources::Sources,
    applets::{Applets, Owner},
    config,
    edge_style::{EdgeStyle, PanelSettings},
    rows::group,
    window::{Message as Shown, Page, Ui},
};

struct Panel {
    applets: Applets,
    sources: Sources,
    style: EdgeStyle,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(Panel {
        sources: Sources::new(sender),
        applets: Applets::new(Owner::Panel, sender),
        style: EdgeStyle::new(Box::new(PanelSettings), "panel-color", Shown::Panel),
    })
}

impl Page for Panel {
    fn showing(&mut self, shown: bool) {
        self.applets.showing(shown);
    }

    fn update(&mut self, ui: &Ui, message: &Shown) {
        self.applets.update(ui, message);
        self.sources.update(ui, message);
        match message {
            Shown::Panel(message) => self.style.update(message),
            Shown::Escape if self.style.choosing_color() => {
                self.style.update(&crate::edge_style::Message::Close);
            }
            _ => {}
        }
    }

    fn view(&self, ui: &Ui) -> View<Shown> {
        let mut groups = Vec::new();
        let (heights, widths) = (groups::Panel::HEIGHTS, groups::Panel::WIDTHS);
        let shown = self.style.shown();
        let mut rows = self.style.rows();
        rows.push(config::scale::<groups::Panel, _>(
            ui,
            |panel| &mut panel.height,
            "height",
            tr!("height"),
            "",
            (f64::from(*heights.start()), f64::from(*heights.end())),
        ));
        if !["scheme", "solid"].contains(&shown.as_str()) {
            rows.push(config::scale::<groups::Panel, _>(
                ui,
                |panel| &mut panel.width,
                "width",
                tr!("width"),
                "",
                (f64::from(*widths.start()), f64::from(*widths.end())),
            ));
        }
        groups.push(group(tr!("panel"), "", rows).key("bar"));
        let clock = [
            config::choices::<groups::Panel, _>(
                |panel| &mut panel.clock_format,
                "clock-format",
                tr!("time-format"),
                "",
                vec![
                    (groups::HourFormat::TwentyFourHour, tr!("n-24-hour")),
                    (groups::HourFormat::TwelveHour, tr!("am-pm")),
                ],
            ),
            config::switch::<groups::Panel>(
                |panel| &mut panel.clock_date,
                "clock-show-date",
                tr!("show-the-date"),
                "",
            ),
            config::switch::<groups::Panel>(
                |panel| &mut panel.clock_weekday,
                "clock-show-weekday",
                tr!("show-the-weekday"),
                "",
            ),
            config::switch::<groups::Panel>(
                |panel| &mut panel.clock_seconds,
                "clock-show-seconds",
                tr!("show-seconds"),
                "",
            ),
            config::switch::<groups::Panel>(
                |panel| &mut panel.week_numbers,
                "show-weekdate",
                tr!("week-numbers-in-the-calendar"),
                "",
            ),
        ];
        groups.push(group(tr!("clock"), "", clock).key("clock"));
        {
            groups.push(
                section(tr!("applets"))
                    .description(tr!("drag-one-to-move-it-within"))
                    .suffix(self.applets.reset_button())
                    .key("applets")
                    .into(),
            );
            groups.extend(self.applets.display_group(ui));
            let mut lanes = Vec::new();
            let titles = [tr!("left"), tr!("center"), tr!("right")];
            for ((lane, rows), title) in Lane::ALL
                .into_iter()
                .zip(self.applets.groups(ui))
                .zip(titles)
            {
                let content = (!rows.is_empty()).then(|| card_list(rows));
                let lane_group = section(title)
                    .suffix(self.applets.add_button(Some(lane)))
                    .contents(content);
                lanes.push(
                    self.applets
                        .placed_group(lane.index(), lane_group.into())
                        .key(("lane", lane.index())),
                );
            }
            groups.push(self.applets.area(lanes));
        }
        groups.push(self.sources.group(ui));
        groups.extend(self.applets.approved_group());
        sections(groups).into()
    }

    fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        self.style.dialog(ui).or_else(|| self.applets.dialog(ui))
    }

    fn lifted(&self) -> Option<View<Shown>> {
        self.applets.lifted()
    }
}
