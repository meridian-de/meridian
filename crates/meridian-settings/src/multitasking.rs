//! Workspaces, as many as are used or a number of them.

use adw::prelude::*;

use crate::rows::{builder, installed_settings, object};

pub fn page() -> gtk::Widget {
    let builder = builder("multitasking");
    let workspaces = installed_settings("org.meridian.workspaces");
    let wm = installed_settings("org.gnome.desktop.wm.preferences");
    match workspaces.zip(wm) {
        Some((workspaces, wm)) => {
            let count: adw::SpinRow = object(&builder, "count");
            workspaces
                .bind(
                    "dynamic",
                    &object::<adw::SwitchRow>(&builder, "dynamic"),
                    "active",
                )
                .build();
            wm.bind("num-workspaces", &count, "value").build();
            workspaces
                .bind("dynamic", &count, "sensitive")
                .get()
                .invert_boolean()
                .build();
        }
        None => object::<gtk::Widget>(&builder, "workspaces_group").set_visible(false),
    }
    object(&builder, "page")
}
