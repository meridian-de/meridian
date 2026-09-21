//! How the keys of the sound behave, which meridian-shell reads.

use adw::prelude::*;

use crate::rows::{builder, installed_settings, object};

pub fn page() -> gtk::Widget {
    let builder = builder("sound");
    match installed_settings("org.meridian.sound") {
        Some(sound) => sound
            .bind(
                "volume-step",
                &object::<adw::SpinRow>(&builder, "volume_step"),
                "value",
            )
            .build(),
        None => object::<gtk::Widget>(&builder, "keys_group").set_visible(false),
    }
    object(&builder, "page")
}
