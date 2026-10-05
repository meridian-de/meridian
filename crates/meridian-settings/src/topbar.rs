//! How the panel looks and tells the time, which meridian-shell reads.

use adw::prelude::*;

use crate::rows::{bind_choices, builder, installed_settings, object};

pub fn page() -> gtk::Widget {
    let builder = builder("top-bar");
    match installed_settings("org.meridian.panel") {
        Some(panel) => {
            bind_choices(
                &object(&builder, "style"),
                &panel,
                "style",
                ["solid", "scheme", "floating", "floating-bar"]
                    .map(ToVariant::to_variant)
                    .into(),
                None,
            );
            panel
                .bind(
                    "show-workspaces",
                    &object::<adw::SwitchRow>(&builder, "workspaces"),
                    "active",
                )
                .build();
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
        }
        None => object::<gtk::Widget>(&builder, "bar_group").set_visible(false),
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
