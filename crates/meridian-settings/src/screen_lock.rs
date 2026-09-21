//! When the screen blanks and locks.

use adw::prelude::*;

use crate::rows::{bind_choices, builder, describe_seconds, installed_settings, object};

pub fn page() -> gtk::Widget {
    let builder = builder("screen-lock");
    match installed_settings("org.gnome.desktop.session") {
        Some(session) => bind_choices(
            &object(&builder, "blank_delay"),
            &session,
            "idle-delay",
            [60u32, 120, 180, 240, 300, 480, 600, 720, 900, 0]
                .map(|seconds| seconds.to_variant())
                .into(),
            Some(describe_seconds),
        ),
        None => object::<gtk::Widget>(&builder, "blank_group").set_visible(false),
    }
    match installed_settings("org.gnome.desktop.screensaver") {
        Some(screensaver) => {
            let delay: adw::ComboRow = object(&builder, "lock_delay");
            screensaver
                .bind(
                    "lock-enabled",
                    &object::<adw::SwitchRow>(&builder, "lock_enabled"),
                    "active",
                )
                .build();
            screensaver
                .bind("lock-enabled", &delay, "sensitive")
                .get()
                .build();
            bind_choices(
                &delay,
                &screensaver,
                "lock-delay",
                [0u32, 30, 60, 120, 180, 300, 1800, 3600]
                    .map(|seconds| seconds.to_variant())
                    .into(),
                Some(describe_seconds),
            );
        }
        None => object::<gtk::Widget>(&builder, "lock_group").set_visible(false),
    }
    object(&builder, "page")
}
