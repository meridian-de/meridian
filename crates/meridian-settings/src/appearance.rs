//! Style, accent color, wallpaper, themes, fonts and window decorations.
//! The widgets show what `GSettings` holds and write to it; the compositor
//! and the apps pick the changes up from there.

use std::{
    cell::Cell,
    rc::{Rc, Weak},
};

use adw::prelude::*;

use crate::{
    LOG_DOMAIN,
    rows::{bind_choices, builder, installed_settings, object, write},
    themes::{self, Theme},
};

const ACCENTS: [&str; 9] = [
    "blue", "teal", "green", "yellow", "orange", "red", "pink", "purple", "slate",
];

const THUMBNAIL: i32 = 160;

const CURSOR_SIZES: [i32; 5] = [24, 32, 48, 64, 96];

const RIGHT_BUTTONS: [&str; 3] = ["close", "minimize,close", "minimize,maximize,close"];
const LEFT_BUTTONS: [&str; 3] = ["close", "close,minimize", "close,minimize,maximize"];

struct Background {
    settings: gio::Settings,
    picture: gtk::Picture,
    row: adw::ActionRow,
    remove: gtk::Button,
    position: adw::ComboRow,
    /// Counts the pictures asked for, so one decoded late is dropped.
    loading: Cell<u32>,
}

pub fn page() -> gtk::Widget {
    let builder = builder("appearance");
    let page: gtk::Widget = object(&builder, "page");
    let interface = installed_settings("org.gnome.desktop.interface");
    let appearance = installed_settings("org.meridian.appearance");
    match &interface {
        Some(interface) => {
            bind_style(&builder, interface, appearance.as_ref());
            bind_themes(&builder, interface);
            bind_fonts(&builder, interface);
        }
        None => {
            for group in ["style_group", "themes_group", "fonts_group", "motion_group"] {
                object::<gtk::Widget>(&builder, group).set_visible(false);
            }
        }
    }
    match installed_settings("org.gnome.desktop.background") {
        Some(settings) => bind_background(&builder, &page, settings),
        None => object::<gtk::Widget>(&builder, "background_group").set_visible(false),
    }
    match installed_settings("org.gnome.desktop.wm.preferences") {
        Some(wm) => bind_windows(&builder, &wm),
        None => object::<gtk::Widget>(&builder, "windows_group").set_visible(false),
    }
    page
}

fn bind_style(
    builder: &gtk::Builder,
    interface: &gio::Settings,
    appearance: Option<&gio::Settings>,
) {
    interface
        .bind(
            "color-scheme",
            &object::<adw::SwitchRow>(builder, "dark_style"),
            "active",
        )
        .mapping(|scheme, _| Some((scheme.str() == Some("prefer-dark")).to_value()))
        .set_mapping(|active, _| {
            let dark = active.get::<bool>().ok()?;
            Some(if dark { "prefer-dark" } else { "default" }.to_variant())
        })
        .build();
    let animations: adw::SwitchRow = object(builder, "animations");
    interface
        .bind("enable-animations", &animations, "active")
        .build();
    let speed: adw::ComboRow = object(builder, "animation_speed");
    let effect: adw::ComboRow = object(builder, "minimize_effect");
    if let Some(appearance) = appearance {
        for key in ["glass", "shell-dark"] {
            appearance
                .bind(
                    key,
                    &object::<adw::SwitchRow>(builder, &key.replace('-', "_")),
                    "active",
                )
                .build();
        }
        bind_choices(
            &speed,
            appearance,
            "animation-speed",
            [0.5, 1.0, 1.5, 2.0]
                .map(|speed: f64| speed.to_variant())
                .into(),
            Some(|speed| format!("{}× Speed", speed.get::<f64>().unwrap_or(1.0))),
        );
        bind_choices(
            &effect,
            appearance,
            "minimize-effect",
            vec!["scale".to_variant(), "magic-lamp".to_variant()],
            None,
        );
        for row in [&speed, &effect] {
            animations
                .bind_property("active", row, "sensitive")
                .sync_create()
                .build();
        }
    } else {
        speed.set_visible(false);
        effect.set_visible(false);
        object::<gtk::Widget>(builder, "shell_group").set_visible(false);
    }

    let has_accent = interface
        .settings_schema()
        .is_some_and(|schema| schema.has_key("accent-color"));
    if !has_accent {
        object::<gtk::Widget>(builder, "accent_row").set_visible(false);
        return;
    }
    let swatches: Rc<Vec<gtk::ToggleButton>> = Rc::new(
        ACCENTS
            .iter()
            .map(|accent| object(builder, accent))
            .collect(),
    );
    let showing = Rc::new(Cell::new(false));
    for (index, swatch) in swatches.iter().enumerate() {
        let (interface, showing) = (interface.clone(), Rc::clone(&showing));
        let accent = i32::try_from(index).unwrap_or_default();
        swatch.connect_toggled(move |swatch| {
            if !showing.get()
                && swatch.is_active()
                && let Err(error) = interface.set_enum("accent-color", accent)
            {
                glib::g_warning!(LOG_DOMAIN, "cannot set the accent colour: {error}");
            }
        });
    }
    let show = move |interface: &gio::Settings| {
        let accent = usize::try_from(interface.enum_("accent-color")).unwrap_or(usize::MAX);
        if let Some(swatch) = swatches.get(accent) {
            showing.set(true);
            swatch.set_active(true);
            showing.set(false);
        }
    };
    show(interface);
    interface.connect_changed(Some("accent-color"), move |interface, _| show(interface));
}

fn bind_themes(builder: &gtk::Builder, interface: &gio::Settings) {
    let icons = themes::folders("icons");
    for (row, key, found) in [
        ("icon_theme", "icon-theme", themes::icon_themes(&icons)),
        (
            "cursor_theme",
            "cursor-theme",
            themes::cursor_themes(&icons),
        ),
        (
            "gtk_theme",
            "gtk-theme",
            themes::gtk_themes(&themes::folders("themes")),
        ),
    ] {
        let row: adw::ComboRow = object(builder, row);
        let labels = row
            .model()
            .and_downcast::<gtk::StringList>()
            .expect("a combo row of strings");
        for theme in &found {
            labels.append(&theme.name);
        }
        let values = found
            .iter()
            .map(|Theme { id, .. }| id.to_variant())
            .collect();
        bind_choices(&row, interface, key, values, None);
    }
    bind_choices(
        &object(builder, "cursor_size"),
        interface,
        "cursor-size",
        CURSOR_SIZES.map(|size| size.to_variant()).into(),
        Some(|size| format!("{} Pixels", size.get::<i32>().unwrap_or_default())),
    );
}

fn bind_fonts(builder: &gtk::Builder, interface: &gio::Settings) {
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

fn bind_background(builder: &gtk::Builder, page: &gtk::Widget, settings: gio::Settings) {
    let background = Rc::new(Background {
        picture: object(builder, "picture"),
        row: object(builder, "picture_row"),
        remove: object(builder, "remove_picture"),
        position: object(builder, "picture_position"),
        loading: Cell::new(0),
        settings,
    });
    let remover = Rc::downgrade(&background);
    background.remove.connect_clicked(move |_| {
        if let Some(background) = remover.upgrade() {
            background.set_picture("");
        }
    });
    let shower: Weak<Background> = Rc::downgrade(&background);
    background
        .settings
        .connect_changed(Some("picture-uri"), move |_, _| {
            if let Some(background) = shower.upgrade() {
                background.show();
            }
        });
    background.show();
    bind_choices(
        &background.position,
        &background.settings,
        "picture-options",
        [
            "zoom",
            "centered",
            "scaled",
            "stretched",
            "wallpaper",
            "spanned",
        ]
        .map(ToVariant::to_variant)
        .into(),
        // The one value left out, which hides the picture.
        Some(|_| "None".to_owned()),
    );
    // The compositor reads the color as #rrggbb and nothing else.
    background
        .settings
        .bind(
            "primary-color",
            &object::<gtk::ColorDialogButton>(builder, "background_color"),
            "rgba",
        )
        .mapping(|color, _| {
            gtk::gdk::RGBA::parse(color.str()?)
                .ok()
                .map(|rgba| rgba.to_value())
        })
        .set_mapping(|rgba, _| {
            let rgba = rgba.get::<gtk::gdk::RGBA>().ok()?;
            let channel = |value: f32| (value * 255.0).round() as u8;
            Some(
                format!(
                    "#{:02x}{:02x}{:02x}",
                    channel(rgba.red()),
                    channel(rgba.green()),
                    channel(rgba.blue())
                )
                .to_variant(),
            )
        })
        .build();
    // The button keeps the rest for as long as the page is shown.
    let parent = page.downgrade();
    object::<gtk::Button>(builder, "choose_picture").connect_clicked(move |_| {
        if let Some(parent) = parent.upgrade() {
            background.choose(&parent);
        }
    });
}

fn thumbnail(uri: &str) -> Result<gtk::gdk::Texture, glib::Error> {
    use gtk::gdk_pixbuf::Pixbuf;

    let file = gio::File::for_uri(uri);
    let Some(path) = file.path() else {
        return gtk::gdk::Texture::from_file(&file);
    };
    let (_, width, height) = Pixbuf::file_info(&path).ok_or_else(|| {
        glib::Error::new(
            gio::IOErrorEnum::InvalidData,
            "not a picture gdk-pixbuf reads",
        )
    })?;
    let scale = f64::from(THUMBNAIL) / f64::from(width.min(height).max(1));
    let pixbuf = if scale < 1.0 {
        let side = |length: i32| (f64::from(length) * scale).ceil() as i32;
        Pixbuf::from_file_at_scale(&path, side(width), side(height), true)?
    } else {
        Pixbuf::from_file(&path)?
    };
    // Photos straight off a camera are often stored sideways.
    let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
    let format = if pixbuf.has_alpha() {
        gtk::gdk::MemoryFormat::R8g8b8a8
    } else {
        gtk::gdk::MemoryFormat::R8g8b8
    };
    Ok(gtk::gdk::MemoryTexture::new(
        pixbuf.width(),
        pixbuf.height(),
        format,
        &pixbuf.read_pixel_bytes(),
        usize::try_from(pixbuf.rowstride()).unwrap_or_default(),
    )
    .upcast())
}

impl Background {
    fn show(self: &Rc<Self>) {
        let generation = self.loading.get().wrapping_add(1);
        self.loading.set(generation);
        let uri = self.settings.string("picture-uri").to_string();
        self.remove.set_visible(!uri.is_empty());
        self.position.set_sensitive(!uri.is_empty());
        if uri.is_empty() {
            self.row.set_subtitle("None");
            self.picture.set_paintable(None::<&gtk::gdk::Paintable>);
            return;
        }
        let file = gio::File::for_uri(&uri);
        self.row.set_subtitle(
            &file
                .basename()
                .map(|name| name.display().to_string())
                .unwrap_or_default(),
        );
        // A wallpaper is a big picture to decode, too big for the main loop.
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let decoded = gio::spawn_blocking(move || thumbnail(&uri)).await;
            let Some(background) = this.upgrade() else {
                return;
            };
            if background.loading.get() != generation {
                return;
            }
            match decoded {
                Ok(Ok(texture)) => background.picture.set_paintable(Some(&texture)),
                Ok(Err(error)) => {
                    glib::g_warning!(LOG_DOMAIN, "cannot show the wallpaper: {error}");
                    background
                        .picture
                        .set_paintable(None::<&gtk::gdk::Paintable>);
                }
                Err(_) => {}
            }
        });
    }

    fn choose(self: &Rc<Self>, parent: &gtk::Widget) {
        let pictures = gtk::FileFilter::new();
        pictures.set_name(Some("Pictures"));
        pictures.add_mime_type("image/*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&pictures);
        let dialog = gtk::FileDialog::builder()
            .title("Choose a Picture")
            .filters(&filters)
            .default_filter(&pictures)
            .build();
        if let Some(folder) = glib::user_special_dir(glib::UserDirectory::Pictures) {
            dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
        }
        let window = parent.root().and_downcast::<gtk::Window>();
        let this = Rc::downgrade(self);
        dialog.open(window.as_ref(), gio::Cancellable::NONE, move |chosen| {
            if let (Ok(file), Some(background)) = (chosen, this.upgrade()) {
                background.set_picture(&file.uri());
            }
        });
    }

    fn set_picture(&self, uri: &str) {
        for key in ["picture-uri", "picture-uri-dark"] {
            write(&self.settings, key, &uri.to_variant());
        }
        if !uri.is_empty() && self.settings.string("picture-options") == "none" {
            write(&self.settings, "picture-options", &"zoom".to_variant());
        }
    }
}

fn bind_windows(builder: &gtk::Builder, wm: &gio::Settings) {
    let set: adw::ComboRow = object(builder, "button_set");
    let side: adw::ComboRow = object(builder, "button_side");
    let showing = Rc::new(Cell::new(false));
    // The rows offer three sets of buttons on either side. A layout written
    // elsewhere shows as the set it comes closest to, and is only rewritten
    // when one of the rows is changed.
    let show = {
        let (set, side, showing) = (set.downgrade(), side.downgrade(), Rc::clone(&showing));
        move |wm: &gio::Settings| {
            let (Some(set), Some(side)) = (set.upgrade(), side.upgrade()) else {
                return;
            };
            let layout = wm.string("button-layout");
            let left = match (layout.find("close"), layout.find(':')) {
                (Some(close), Some(colon)) => close < colon,
                (Some(_), None) => true,
                (None, _) => false,
            };
            let buttons = if layout.contains("maximize") {
                2
            } else {
                u32::from(layout.contains("minimize"))
            };
            showing.set(true);
            set.set_selected(buttons);
            side.set_selected(u32::from(left));
            showing.set(false);
        }
    };
    show(wm);
    wm.connect_changed(Some("button-layout"), move |wm, _| show(wm));
    for row in [&set, &side] {
        let (wm, showing) = (wm.clone(), Rc::clone(&showing));
        let (set, side) = (set.downgrade(), side.downgrade());
        row.connect_selected_notify(move |_| {
            let (Some(set), Some(side)) = (set.upgrade(), side.upgrade()) else {
                return;
            };
            let Some(buttons) = (!showing.get())
                .then(|| RIGHT_BUTTONS.get(set.selected() as usize))
                .flatten()
            else {
                return;
            };
            // The application menu is for apps that draw their own titlebar.
            let layout = if side.selected() == 1 {
                format!("{}:appmenu", LEFT_BUTTONS[set.selected() as usize])
            } else {
                format!("appmenu:{buttons}")
            };
            write(&wm, "button-layout", &layout.to_variant());
        });
    }
    bind_font(wm, "titlebar-font", &object(builder, "title_font"));
}
