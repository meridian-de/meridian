//! How the panel looks and tells the time, and the applets on it, which
//! meridian-shell reads.

use std::rc::Rc;

use gio::prelude::*;
use meridian_applets::Lane;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Paint, Sender, View, action_row, boxed_list, color_chooser, color_of, empty, hex,
    parse_hex, preferences_group, preferences_page, style::Style,
};

use crate::{
    applet_sources::Sources,
    applets::{Applets, Owner},
    rows::{Choice, choices, group, installed_settings, scale, switch},
    window::{Message as Shown, Page, Ui},
};

const COLOR_DRAFT: &str = "panel-color";

#[derive(Clone)]
pub enum Message {
    ChooseColor,
    Color(u32),
    Close,
}

struct Panel {
    panel: Option<gio::Settings>,
    interface: Option<gio::Settings>,
    calendar: Option<gio::Settings>,
    applets: Applets,
    sources: Option<Sources>,
    choosing_color: bool,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let panel = installed_settings(sender, meridian_applets::PANEL_SCHEMA);
    let dock = installed_settings(sender, meridian_applets::DOCK_SCHEMA);
    Box::new(Panel {
        sources: panel.as_ref().map(|panel| Sources::new(sender, panel)),
        applets: Applets::new(Owner::Panel, sender, panel.clone(), dock),
        panel,
        interface: installed_settings(sender, "org.gnome.desktop.interface"),
        calendar: installed_settings(sender, "org.gnome.desktop.calendar"),
        choosing_color: false,
    })
}

impl Page for Panel {
    fn showing(&mut self, shown: bool) {
        self.applets.showing(shown);
    }

    fn update(&mut self, ui: &Ui, message: &Shown) {
        self.applets.update(ui, message);
        if let Some(sources) = &mut self.sources {
            sources.update(ui, message);
        }
        let message = match message {
            Shown::Panel(message) => message,
            Shown::Escape if self.choosing_color => &Message::Close,
            _ => return,
        };
        match message {
            Message::ChooseColor => self.choosing_color = true,
            Message::Color(color) => {
                self.choosing_color = false;
                if let Some(panel) = &self.panel {
                    crate::rows::write(panel, "solid-color", &hex(*color).to_variant());
                }
            }
            Message::Close => self.choosing_color = false,
        }
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let mut groups = Vec::new();
        if let Some(panel) = &self.panel {
            let shown = panel.string("style");
            let mut rows = vec![choices(
                ui,
                style,
                panel,
                "style",
                gettext("Style"),
                "",
                vec![
                    Choice::new("scheme", gettext("Default")),
                    Choice::new("solid", gettext("Solid")),
                    Choice::new("floating", gettext("Floating Islands")),
                    Choice::new("floating-bar", gettext("Floating Bar")),
                    Choice::new("attached", gettext("Attached")),
                ],
                None,
            )];
            if shown == "solid" {
                let color = parse_hex(&panel.string("solid-color"));
                let swatch = empty()
                    .least(24.0, 24.0)
                    .radius(6.0)
                    .fill(color.map_or([0.0; 4], color_of))
                    .border(1.0, Paint::Current(0.15))
                    .align(Align::Center, Align::Center);
                rows.push(
                    action_row(
                        style,
                        gettext("Color"),
                        "",
                        [],
                        [swatch],
                        Some(Shown::Panel(Message::ChooseColor)),
                    )
                    .key("solid-color"),
                );
            }
            rows.push(scale(
                ui,
                style,
                panel,
                "height",
                gettext("Height"),
                (32.0, 64.0),
            ));
            if !["scheme", "solid"].contains(&shown.as_str()) {
                rows.push(scale(
                    ui,
                    style,
                    panel,
                    "width",
                    gettext("Width"),
                    (30.0, 100.0),
                ));
            }
            groups.push(group(style, gettext("Panel"), "", rows).key("bar"));
        }
        if let Some(interface) = &self.interface {
            let mut rows = vec![
                choices(
                    ui,
                    style,
                    interface,
                    "clock-format",
                    gettext("Time Format"),
                    "",
                    vec![
                        Choice::new("24h", gettext("24-Hour")),
                        Choice::new("12h", gettext("AM/PM")),
                    ],
                    None,
                ),
                switch(
                    style,
                    interface,
                    "clock-show-date",
                    gettext("Show the Date"),
                    "",
                ),
                switch(
                    style,
                    interface,
                    "clock-show-weekday",
                    gettext("Show the Weekday"),
                    "",
                ),
                switch(
                    style,
                    interface,
                    "clock-show-seconds",
                    gettext("Show Seconds"),
                    "",
                ),
            ];
            if let Some(calendar) = &self.calendar {
                rows.push(switch(
                    style,
                    calendar,
                    "show-weekdate",
                    gettext("Week Numbers in the Calendar"),
                    "",
                ));
            }
            groups.push(group(style, gettext("Clock"), "", rows).key("clock"));
        }
        if self.panel.is_some() {
            groups.push(
                preferences_group(
                    gettext("Applets"),
                    gettext("Drag one to move it, within its part or to another"),
                    Some(self.applets.reset_button()),
                    [],
                )
                .key("applets"),
            );
            groups.extend(self.applets.display_group(ui, style));
            let mut lanes = Vec::new();
            let titles = [gettext("Left"), gettext("Center"), gettext("Right")];
            for ((lane, rows), title) in Lane::ALL
                .into_iter()
                .zip(self.applets.groups(ui, style))
                .zip(titles)
            {
                let content = (!rows.is_empty()).then(|| boxed_list(style, false, None, rows));
                let lane_group = preferences_group(
                    title,
                    "",
                    Some(self.applets.add_button(Some(lane))),
                    content,
                );
                lanes.push(
                    self.applets
                        .placed_group(lane.index(), lane_group)
                        .key(("lane", lane.index())),
                );
            }
            groups.push(self.applets.area(lanes));
        }
        if let Some(sources) = &self.sources {
            groups.push(sources.group(ui, style));
        }
        groups.extend(self.applets.approved_group(style));
        preferences_page(groups)
    }

    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        if self.choosing_color
            && let Some(panel) = &self.panel
        {
            let current = parse_hex(&panel.string("solid-color"));
            let text = ui
                .draft(COLOR_DRAFT)
                .map_or_else(|| current.map(hex).unwrap_or_default(), str::to_owned);
            return Some(color_chooser(
                style,
                gettext("Choose a Color"),
                current,
                &text,
                |text| Shown::Draft(COLOR_DRAFT.to_owned(), text),
                |color| {
                    Shown::Both(Rc::from([
                        Shown::Undraft(COLOR_DRAFT.to_owned()),
                        Shown::Panel(Message::Color(color)),
                    ]))
                },
                Shown::Panel(Message::Close),
            ));
        }
        self.applets.dialog(ui, style)
    }

    fn lifted(&self, style: &Style) -> Option<View<Shown>> {
        self.applets.lifted(style)
    }
}
