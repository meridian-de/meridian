//! How windows answer the pointer, which meridian reads.

use adw::prelude::*;

use crate::rows::{builder, installed_settings, object};

pub fn page() -> gtk::Widget {
    let builder = builder("behaviour");
    match installed_settings("org.meridian.behaviour") {
        Some(behaviour) => {
            behaviour
                .bind(
                    "resize-with-right-button",
                    &object::<adw::SwitchRow>(&builder, "resize_with_right_button"),
                    "active",
                )
                .build();
        }
        None => object::<gtk::Widget>(&builder, "windows_group").set_visible(false),
    }
    object(&builder, "page")
}
