//! How the panel looks and tells the time, and the applets on it, which
//! meridian-shell reads.

use meridian_applets::Lane;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Sender, View, boxed_list, preferences_group, preferences_page, style::Style,
};

use crate::{
    applet_sources::Sources,
    applets::{Applets, Owner},
    edge_style::EdgeStyle,
    rows::{Choice, choices, group, installed_settings, scale, switch},
    window::{Message as Shown, Page, Ui},
};

struct Panel {
    panel: Option<gio::Settings>,
    interface: Option<gio::Settings>,
    calendar: Option<gio::Settings>,
    applets: Applets,
    sources: Option<Sources>,
    style: EdgeStyle,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let panel = installed_settings(sender, meridian_applets::PANEL_SCHEMA);
    let dock = installed_settings(sender, meridian_applets::DOCK_SCHEMA);
    Box::new(Panel {
        sources: panel.as_ref().map(|panel| Sources::new(sender, panel)),
        applets: Applets::new(Owner::Panel, sender, panel.clone(), dock),
        style: EdgeStyle::new(panel.clone(), "panel-color", Shown::Panel),
        panel,
        interface: installed_settings(sender, "org.gnome.desktop.interface"),
        calendar: installed_settings(sender, "org.gnome.desktop.calendar"),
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
        match message {
            Shown::Panel(message) => self.style.update(message),
            Shown::Escape if self.style.choosing_color() => {
                self.style.update(&crate::edge_style::Message::Close);
            }
            _ => {}
        }
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let mut groups = Vec::new();
        if let Some(panel) = &self.panel {
            let shown = self.style.shown();
            let mut rows = self.style.rows(ui, style);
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
        self.style
            .dialog(ui, style)
            .or_else(|| self.applets.dialog(ui, style))
    }

    fn lifted(&self, style: &Style) -> Option<View<Shown>> {
        self.applets.lifted(style)
    }
}
