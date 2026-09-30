//! Style, accent color, wallpaper, themes, fonts and window decorations.
//! The widgets show what `GSettings` holds and write to it; the compositor
//! and the apps pick the changes up from there.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    rc::Rc,
};

use adw::prelude::*;
use gtk::gdk;

use crate::{
    LOG_DOMAIN,
    rows::{bind_choices, bind_time, builder, installed_settings, object, write},
    themes::{self, Theme},
    wallpapers::{self, Thumb, Wallpaper},
};

const ACCENTS: [&str; 9] = [
    "blue", "teal", "green", "yellow", "orange", "red", "pink", "purple", "slate",
];

const CURSOR_SIZES: [i32; 5] = [24, 32, 48, 64, 96];

const RIGHT_BUTTONS: [&str; 3] = ["close", "minimize,close", "minimize,maximize,close"];
const LEFT_BUTTONS: [&str; 3] = ["close", "close,minimize", "close,minimize,maximize"];

pub fn page() -> gtk::Widget {
    Thumb::ensure_type();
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
            for group in [
                "style_section",
                "themes_group",
                "fonts_group",
                "motion_group",
            ] {
                object::<gtk::Widget>(&builder, group).set_visible(false);
            }
        }
    }
    match installed_settings("org.gnome.desktop.background") {
        Some(settings) => Background::bind(&builder, &page, settings),
        None => object::<gtk::Widget>(&builder, "background_section").set_visible(false),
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
    bind_style_choice(builder, interface);
    bind_schedule(builder, appearance);
    let animations: adw::SwitchRow = object(builder, "animations");
    interface
        .bind("enable-animations", &animations, "active")
        .build();
    let speed: gtk::Widget = object(builder, "animation_speed_row");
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
        bind_clarity(builder, appearance);
        bind_speed(builder, appearance);
        bind_choices(
            &effect,
            appearance,
            "minimize-effect",
            vec!["scale".to_variant(), "magic-lamp".to_variant()],
            None,
        );
        bind_choices(
            &object(builder, "launcher"),
            appearance,
            "launcher",
            vec!["menu".to_variant(), "full-screen".to_variant()],
            None,
        );
        for row in [&speed, effect.upcast_ref()] {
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

fn bind_speed(builder: &gtk::Builder, appearance: &gio::Settings) {
    appearance
        .bind(
            "animation-speed",
            &object::<gtk::Scale>(builder, "animation_speed").adjustment(),
            "value",
        )
        .mapping(|speed, _| Some(speed.get::<f64>()?.max(0.01).log2().to_value()))
        .set_mapping(|doublings, _| {
            let speed = 2_f64.powf(doublings.get::<f64>().ok()?);
            Some(((speed * 100.0).round() / 100.0).to_variant())
        })
        .build();
}

fn bind_clarity(builder: &gtk::Builder, appearance: &gio::Settings) {
    appearance
        .bind(
            "glass-clarity",
            &object::<gtk::Scale>(builder, "glass_clarity").adjustment(),
            "value",
        )
        .build();
    object::<adw::SwitchRow>(builder, "glass")
        .bind_property(
            "active",
            &object::<gtk::Widget>(builder, "glass_clarity_row"),
            "sensitive",
        )
        .sync_create()
        .build();
}

fn bind_schedule(builder: &gtk::Builder, appearance: Option<&gio::Settings>) {
    let schedule: adw::ExpanderRow = object(builder, "dark_schedule");
    match appearance.filter(|appearance| {
        appearance
            .settings_schema()
            .is_some_and(|schema| schema.has_key("dark-style-scheduled"))
    }) {
        Some(appearance) => {
            appearance
                .bind("dark-style-scheduled", &schedule, "enable-expansion")
                .build();
            for (key, hour, minute) in [
                ("dark-style-from", "from_hour", "from_minute"),
                ("dark-style-until", "until_hour", "until_minute"),
            ] {
                bind_time(
                    appearance,
                    key,
                    &object(builder, hour),
                    &object(builder, minute),
                );
            }
        }
        None => schedule.set_visible(false),
    }
}

fn bind_style_choice(builder: &gtk::Builder, interface: &gio::Settings) {
    let light: gtk::ToggleButton = object(builder, "light_style");
    let dark: gtk::ToggleButton = object(builder, "dark_style");
    let showing = Rc::new(Cell::new(false));
    let show = {
        let (light, dark, showing) = (light.downgrade(), dark.downgrade(), Rc::clone(&showing));
        move |interface: &gio::Settings| {
            let (Some(light), Some(dark)) = (light.upgrade(), dark.upgrade()) else {
                return;
            };
            let is_dark = interface.string("color-scheme") == "prefer-dark";
            showing.set(true);
            dark.set_active(is_dark);
            light.set_active(!is_dark);
            showing.set(false);
        }
    };
    show(interface);
    interface.connect_changed(Some("color-scheme"), move |interface, _| show(interface));
    for (button, scheme) in [(light, "default"), (dark, "prefer-dark")] {
        let (interface, showing) = (interface.clone(), Rc::clone(&showing));
        button.connect_toggled(move |button| {
            let is_dark = interface.string("color-scheme") == "prefer-dark";
            if !showing.get() && button.is_active() && is_dark != (scheme == "prefer-dark") {
                write(&interface, "color-scheme", &scheme.to_variant());
            }
        });
    }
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

struct Background {
    settings: gio::Settings,
    grid: gtk::FlowBox,
    add: gtk::FlowBoxChild,
    position: adw::ComboRow,
    time: adw::ToggleGroup,
    light_preview: Thumb,
    dark_preview: Thumb,
    tiles: RefCell<Vec<Tile>>,
    thumbnails: RefCell<HashMap<String, gdk::Texture>>,
    wanted: RefCell<VecDeque<String>>,
    decoding: Cell<bool>,
    set_elsewhere: Cell<bool>,
}

struct Tile {
    wallpaper: Wallpaper,
    child: gtk::FlowBoxChild,
    thumb: Thumb,
}

impl Background {
    fn bind(builder: &gtk::Builder, page: &gtk::Widget, settings: gio::Settings) {
        let grid: gtk::FlowBox = object(builder, "wallpapers");
        let add = add_tile();
        grid.append(&add);
        let background = Rc::new(Self {
            settings,
            grid,
            add,
            position: object(builder, "picture_position"),
            time: object(builder, "wallpaper_time"),
            light_preview: object(builder, "light_preview"),
            dark_preview: object(builder, "dark_preview"),
            tiles: RefCell::default(),
            thumbnails: RefCell::default(),
            wanted: RefCell::default(),
            decoding: Cell::new(false),
            set_elsewhere: Cell::new(false),
        });
        // The grid keeps the rest for as long as the page is shown.
        let kept = Rc::clone(&background);
        let parent = page.downgrade();
        background.grid.connect_child_activated(move |_, child| {
            let (background, Some(parent)) = (&kept, parent.upgrade()) else {
                return;
            };
            if *child == background.add {
                background.choose(&parent);
                return;
            }
            let chosen = background
                .tiles
                .borrow()
                .iter()
                .find(|tile| tile.child == *child)
                .map(|tile| tile.wallpaper.clone());
            if let Some(wallpaper) = chosen {
                background.set_wallpaper(&wallpaper);
            }
        });
        let this = Rc::downgrade(&background);
        background.time.connect_active_name_notify(move |_| {
            this.upgrade().inspect(Background::show_chosen);
        });
        let this = Rc::downgrade(&background);
        background.settings.connect_changed(None, move |_, key| {
            let Some(background) = this.upgrade() else {
                return;
            };
            match key {
                "picture-uri" | "picture-uri-dark"
                    if background.set_elsewhere.get() || !background.is_listed() =>
                {
                    background.list();
                }
                "picture-uri" | "picture-uri-dark" | "primary-color" => background.show_chosen(),
                _ => {}
            }
        });
        background.list();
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
                gdk::RGBA::parse(color.str()?)
                    .ok()
                    .map(|rgba| rgba.to_value())
            })
            .set_mapping(|rgba, _| {
                let rgba = rgba.get::<gdk::RGBA>().ok()?;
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
    }

    fn set_wallpaper(&self, wallpaper: &Wallpaper) {
        let (light, dark) = self.set();
        match self.time.active_name().as_deref() {
            Some("day") => self.set_picture(&wallpaper.light, &dark),
            Some("night") => self.set_picture(&light, &wallpaper.dark),
            _ => self.set_picture(&wallpaper.light, &wallpaper.dark),
        }
    }

    fn set(&self) -> (String, String) {
        let light = self.settings.string("picture-uri").to_string();
        let dark = self.settings.string("picture-uri-dark").to_string();
        let dark = if dark.is_empty() { light.clone() } else { dark };
        (light, dark)
    }

    fn is_set(&self, wallpaper: &Wallpaper) -> bool {
        self.set() == (wallpaper.light.clone(), wallpaper.dark.clone())
    }

    fn is_listed(&self) -> bool {
        self.settings.string("picture-uri").is_empty()
            || self
                .tiles
                .borrow()
                .iter()
                .any(|tile| self.is_set(&tile.wallpaper))
    }

    fn list(self: &Rc<Self>) {
        for tile in self.tiles.take() {
            self.grid.remove(&tile.child);
        }
        let mut listed = wallpapers::installed();
        listed.extend(wallpapers::added());
        let (light, dark) = self.set();
        let set_elsewhere =
            !light.is_empty() && !listed.iter().any(|wallpaper| self.is_set(wallpaper));
        self.set_elsewhere.set(set_elsewhere);
        if set_elsewhere {
            listed.insert(
                0,
                Wallpaper {
                    dark,
                    ..Wallpaper::single(&light, false)
                },
            );
        }
        let tiles: Vec<Tile> = listed
            .into_iter()
            .map(|wallpaper| self.tile(wallpaper))
            .collect();
        for (index, tile) in tiles.iter().enumerate() {
            self.grid
                .insert(&tile.child, i32::try_from(index).unwrap_or(-1));
        }
        self.tiles.replace(tiles);
        self.show_chosen();
    }

    fn tile(self: &Rc<Self>, wallpaper: Wallpaper) -> Tile {
        let thumb = Thumb::default();
        thumb.set_pair(wallpaper.light != wallpaper.dark);
        let overlay = gtk::Overlay::builder()
            .child(&thumb)
            .overflow(gtk::Overflow::Hidden)
            .build();
        if wallpaper.added {
            let remove = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Remove Picture")
                .halign(gtk::Align::End)
                .valign(gtk::Align::Start)
                .margin_top(6)
                .margin_end(6)
                .css_classes(["osd", "circular"])
                .build();
            let (this, uri) = (Rc::downgrade(self), wallpaper.light.clone());
            remove.connect_clicked(move |_| {
                if let Some(background) = this.upgrade() {
                    background.remove(&uri);
                }
            });
            overlay.add_overlay(&remove);
        }
        let child = gtk::FlowBoxChild::builder()
            .child(&overlay)
            .tooltip_text(&wallpaper.name)
            .build();
        Tile {
            wallpaper,
            child,
            thumb,
        }
    }

    fn show_chosen(self: &Rc<Self>) {
        let (light, dark) = self.set();
        self.position.set_sensitive(!light.is_empty());
        let fill = gdk::RGBA::parse(self.settings.string("primary-color").as_str()).ok();
        for (preview, uri) in [(&self.light_preview, &light), (&self.dark_preview, &dark)] {
            preview.set_fill(fill);
            preview.set_light(self.thumbnails.borrow().get(uri.as_str()));
        }
        let mut wanted: Vec<String> = [light, dark]
            .into_iter()
            .filter(|uri| !uri.is_empty())
            .collect();
        let set = self.set();
        let time = self.time.active_name();
        for tile in self.tiles.borrow().iter() {
            let chosen = match time.as_deref() {
                Some("day") => tile.wallpaper.light == set.0,
                Some("night") => tile.wallpaper.dark == set.1,
                _ => self.is_set(&tile.wallpaper),
            };
            if chosen {
                tile.child.add_css_class("chosen");
            } else {
                tile.child.remove_css_class("chosen");
            }
            let thumbnails = self.thumbnails.borrow();
            tile.thumb
                .set_light(thumbnails.get(tile.wallpaper.light.as_str()));
            tile.thumb
                .set_dark(thumbnails.get(tile.wallpaper.dark.as_str()));
            wanted.extend([tile.wallpaper.light.clone(), tile.wallpaper.dark.clone()]);
        }
        {
            let thumbnails = self.thumbnails.borrow();
            let mut queue = self.wanted.borrow_mut();
            queue.clear();
            for uri in wanted {
                if !thumbnails.contains_key(&uri) && !queue.contains(&uri) {
                    queue.push_back(uri);
                }
            }
        }
        self.decode();
    }

    fn decode(self: &Rc<Self>) {
        if self.decoding.replace(true) {
            return;
        }
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Some(uri) = this
                .upgrade()
                .and_then(|background| background.wanted.borrow_mut().pop_front())
            {
                let decoding = uri.clone();
                let decoded = gio::spawn_blocking(move || wallpapers::thumbnail(&decoding)).await;
                let Some(background) = this.upgrade() else {
                    return;
                };
                match decoded {
                    Ok(Ok(texture)) => background.show_thumbnail(&uri, &texture),
                    Ok(Err(error)) => {
                        glib::g_warning!(LOG_DOMAIN, "cannot show the picture {uri}: {error}");
                    }
                    Err(_) => {}
                }
            }
            if let Some(background) = this.upgrade() {
                background.decoding.set(false);
            }
        });
    }

    fn show_thumbnail(&self, uri: &str, texture: &gdk::Texture) {
        self.thumbnails
            .borrow_mut()
            .insert(uri.to_owned(), texture.clone());
        let (light, dark) = self.set();
        for (preview, set) in [(&self.light_preview, light), (&self.dark_preview, dark)] {
            if set == uri {
                preview.set_light(Some(texture));
            }
        }
        for tile in self.tiles.borrow().iter() {
            if tile.wallpaper.light == uri {
                tile.thumb.set_light(Some(texture));
            }
            if tile.wallpaper.dark == uri {
                tile.thumb.set_dark(Some(texture));
            }
        }
    }

    fn choose(self: &Rc<Self>, parent: &gtk::Widget) {
        let pictures = gtk::FileFilter::new();
        pictures.set_name(Some("Pictures"));
        pictures.add_mime_type("image/*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&pictures);
        let dialog = gtk::FileDialog::builder()
            .title("Add a Picture")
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
                background.add(&file);
            }
        });
    }

    /// Copies a picture among those added, so that it stays when the one
    /// chosen is moved or deleted, and sets it.
    fn add(self: &Rc<Self>, file: &gio::File) {
        let Some(path) = file.path() else {
            return;
        };
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let copied = gio::spawn_blocking(move || {
                let folder = wallpapers::added_folder();
                if path.parent() == Some(folder.as_path()) {
                    return Ok(path);
                }
                std::fs::create_dir_all(&folder)?;
                let copy = wallpapers::copy_name(&path);
                std::fs::copy(&path, &copy).map(|_| copy)
            })
            .await;
            let Some(background) = this.upgrade() else {
                return;
            };
            match copied {
                Ok(Ok(copy)) => {
                    let uri = gio::File::for_path(copy).uri();
                    background.set_picture(&uri, &uri);
                    background.list();
                }
                Ok(Err(error)) => {
                    glib::g_warning!(LOG_DOMAIN, "cannot add the picture: {error}");
                }
                Err(_) => {}
            }
        });
    }

    fn remove(self: &Rc<Self>, uri: &str) {
        if let Err(error) = gio::File::for_uri(uri).delete(gio::Cancellable::NONE) {
            glib::g_warning!(LOG_DOMAIN, "cannot remove the picture {uri}: {error}");
        }
        if self.set().0 == uri {
            self.set_picture("", "");
        }
        self.list();
    }

    /// Sets both pictures as one change, so that no one sees the light
    /// picture paired with the dark one before.
    fn set_picture(&self, light: &str, dark: &str) {
        let Some(schema) = self.settings.schema_id() else {
            return;
        };
        let change = gio::Settings::new(&schema);
        change.delay();
        write(&change, "picture-uri", &light.to_variant());
        write(&change, "picture-uri-dark", &dark.to_variant());
        if !light.is_empty() && change.string("picture-options") == "none" {
            write(&change, "picture-options", &"zoom".to_variant());
        }
        change.apply();
    }
}

fn add_tile() -> gtk::FlowBoxChild {
    let label = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    label.append(&gtk::Image::from_icon_name("list-add-symbolic"));
    label.append(&gtk::Label::new(Some("Add Picture…")));
    let space = Thumb::default();
    space.add_css_class("add");
    let overlay = gtk::Overlay::builder().child(&space).build();
    overlay.add_overlay(&label);
    gtk::FlowBoxChild::builder().child(&overlay).build()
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
