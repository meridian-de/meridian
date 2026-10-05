//! The fonts of apps and titlebars, each shown in itself, and how text is
//! drawn.

use adw::prelude::*;

use crate::rows::{bind_choices, builder, installed_settings, object};

pub fn page() -> gtk::Widget {
    let builder = builder("fonts");
    match installed_settings("org.gnome.desktop.interface") {
        Some(interface) => bind_interface(&builder, &interface),
        None => {
            for hidden in [
                "interface_font_row",
                "document_font_row",
                "monospace_font_row",
                "text_group",
            ] {
                object::<gtk::Widget>(&builder, hidden).set_visible(false);
            }
        }
    }
    match installed_settings("org.gnome.desktop.wm.preferences") {
        Some(wm) => bind_font(&wm, "titlebar-font", &object(&builder, "title_font")),
        None => object::<gtk::Widget>(&builder, "title_font_row").set_visible(false),
    }
    object(&builder, "page")
}

fn bind_interface(builder: &gtk::Builder, interface: &gio::Settings) {
    for (key, button) in [
        ("font-name", "interface_font"),
        ("document-font-name", "document_font"),
        ("monospace-font-name", "monospace_font"),
    ] {
        bind_font(interface, key, &object(builder, button));
    }
    bind_choices(
        &object(builder, "font_hinting"),
        interface,
        "font-hinting",
        ["none", "slight", "medium", "full"]
            .map(ToVariant::to_variant)
            .into(),
        None,
    );
    bind_choices(
        &object(builder, "font_antialiasing"),
        interface,
        "font-antialiasing",
        ["none", "grayscale", "rgba"]
            .map(ToVariant::to_variant)
            .into(),
        None,
    );
    interface
        .bind(
            "text-scaling-factor",
            &object::<adw::SpinRow>(builder, "text_scaling"),
            "value",
        )
        .build();
}

fn bind_font(settings: &gio::Settings, key: &str, button: &gtk::FontDialogButton) {
    settings
        .bind(key, button, "font-desc")
        .mapping(|name, _| Some(gtk::pango::FontDescription::from_string(name.str()?).to_value()))
        .set_mapping(|font, _| {
            font.get::<gtk::pango::FontDescription>()
                .ok()
                .map(|font| font.to_str().to_variant())
        })
        .build();
}
