//! How the panel looks and tells the time, which meridian-shell reads.

use adw::prelude::*;

use crate::{
    panel_applets::Lanes,
    rows::{bind_choices, bind_color, builder, installed_settings, object},
};

pub fn page() -> gtk::Widget {
    let builder = builder("top-bar");
    match installed_settings("org.meridian.panel") {
        Some(panel) => {
            bind_choices(
                &object(&builder, "style"),
                &panel,
                "style",
                ["scheme", "solid", "floating", "floating-bar", "attached"]
                    .map(ToVariant::to_variant)
                    .into(),
                None,
            );
            bind_color(&panel, "solid-color", &object(&builder, "solid_color"));
            panel
                .bind(
                    "width",
                    &object::<gtk::Scale>(&builder, "width").adjustment(),
                    "value",
                )
                .build();
            let solid_color_row = object::<gtk::Widget>(&builder, "solid_color_row");
            let width_row = object::<gtk::Widget>(&builder, "width_row");
            let show_rows = move |panel: &gio::Settings| {
                let style = panel.string("style");
                solid_color_row.set_visible(style == "solid");
                width_row.set_visible(!["scheme", "solid"].contains(&style.as_str()));
            };
            show_rows(&panel);
            panel.connect_changed(Some("style"), move |panel, _| show_rows(panel));
            panel
                .bind(
                    "window-icon",
                    &object::<adw::SwitchRow>(&builder, "window_icon"),
                    "active",
                )
                .build();
            bind_choices(
                &object(&builder, "window_label"),
                &panel,
                "window-label",
                ["title", "app-name", "none"]
                    .map(ToVariant::to_variant)
                    .into(),
                None,
            );
            let lanes = Lanes::new(&builder, &panel);
            // The lanes live as long as the page, which is as long as
            // Settings runs.
            object::<gtk::Widget>(&builder, "page").connect_destroy(move |_| {
                let _ = &lanes;
            });
        }
        None => {
            for id in [
                "bar_group",
                "applets_group",
                "lane_start",
                "lane_center",
                "lane_end",
            ] {
                object::<gtk::Widget>(&builder, id).set_visible(false);
            }
        }
    }
    match installed_settings("org.gnome.desktop.interface") {
        Some(interface) => {
            bind_choices(
                &object(&builder, "clock_format"),
                &interface,
                "clock-format",
                ["24h", "12h"].map(ToVariant::to_variant).into(),
                None,
            );
            for (key, row) in [
                ("clock-show-date", "clock_date"),
                ("clock-show-weekday", "clock_weekday"),
                ("clock-show-seconds", "clock_seconds"),
            ] {
                interface
                    .bind(key, &object::<adw::SwitchRow>(&builder, row), "active")
                    .build();
            }
        }
        None => object::<gtk::Widget>(&builder, "clock_group").set_visible(false),
    }
    let week_numbers = object::<adw::SwitchRow>(&builder, "week_numbers");
    match installed_settings("org.gnome.desktop.calendar") {
        Some(calendar) => calendar
            .bind("show-weekdate", &week_numbers, "active")
            .build(),
        None => week_numbers.set_visible(false),
    }
    object(&builder, "page")
}
