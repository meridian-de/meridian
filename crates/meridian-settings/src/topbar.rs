//! How the panel looks, which meridian-shell reads.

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
                ["solid", "scheme", "floating"]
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
    object(&builder, "page")
}
