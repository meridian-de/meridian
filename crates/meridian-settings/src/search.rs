//! What Search finds besides the apps, which meridian-shell reads.

use adw::prelude::*;

use crate::rows::{builder, installed_settings, object};

pub fn page() -> gtk::Widget {
    let builder = builder("search");
    match installed_settings("org.meridian.dock") {
        Some(dock) => {
            for (key, row) in [
                ("launcher-calculator", "calculator"),
                ("launcher-windows", "windows"),
                ("launcher-settings", "settings"),
            ] {
                dock.bind(key, &object::<adw::SwitchRow>(&builder, row), "active")
                    .build();
            }
        }
        None => object::<gtk::Widget>(&builder, "search_group").set_visible(false),
    }
    object(&builder, "page")
}
