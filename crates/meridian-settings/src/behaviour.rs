//! How windows answer the pointer, which meridian reads.

use adw::prelude::*;

use crate::rows::{builder, installed_settings, object};

pub fn page() -> gtk::Widget {
    let builder = builder("behaviour");
    match installed_settings("org.meridian.behaviour") {
        Some(behaviour) => {
            for (key, row) in [
                ("resize-with-right-button", "resize_with_right_button"),
                ("edge-tiling", "edge_tiling"),
            ] {
                behaviour
                    .bind(key, &object::<adw::SwitchRow>(&builder, row), "active")
                    .build();
            }
        }
        None => object::<gtk::Widget>(&builder, "windows_group").set_visible(false),
    }
    object(&builder, "page")
}
