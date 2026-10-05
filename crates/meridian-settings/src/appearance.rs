//! Style, accent color, wallpaper and the shell's glass, and on subpages
//! themes, fonts, window decorations and animations. The widgets show what
//! `GSettings` holds and write to it; the compositor, the shell and the apps
//! pick the changes up from there.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, VecDeque},
    rc::Rc,
};

use adw::prelude::*;
use gtk::gdk;
use meridian_i18n::{gettext, gettext_f, ngettext_f};

use crate::{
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

const DECODERS: u32 = 3;

pub fn page() -> gtk::Widget {
    Thumb::ensure_type();
    let builder = builder("appearance");
    let page: adw::NavigationView = object(&builder, "page");
    let interface = installed_settings("org.gnome.desktop.interface");
    let appearance = installed_settings("org.meridian.appearance");
    let wm = installed_settings("org.gnome.desktop.wm.preferences");
    match &interface {
        Some(interface) => bind_style(&builder, interface, appearance.as_ref()),
        None => {
            for hidden in ["style_section", "themes_row", "fonts_row"] {
                object::<gtk::Widget>(&builder, hidden).set_visible(false);
            }
        }
    }
    match installed_settings("org.gnome.desktop.background") {
        Some(settings) => Background::bind(&builder, page.upcast_ref(), settings),
        None => object::<gtk::Widget>(&builder, "background_section").set_visible(false),
    }
    bind_shell(&builder, appearance.as_ref());
    if let Some(interface) = &interface {
        let themed = interface.clone();
        subpage(&page, &object(&builder, "themes_row"), move || {
            themes_page(&themed)
        });
        let fonts = interface.clone();
        subpage(&page, &object(&builder, "fonts_row"), move || {
            fonts_page(&fonts)
        });
    }
    subpage(&page, &object(&builder, "windows_row"), move || {
        windows_page(interface.as_ref(), appearance.as_ref(), wm.as_ref())
    });
    page.upcast()
}

fn subpage(
    navigation: &adw::NavigationView,
    row: &adw::ActionRow,
    make: impl Fn() -> adw::NavigationPage + 'static,
) {
    let page: OnceCell<adw::NavigationPage> = OnceCell::new();
    let navigation = navigation.downgrade();
    row.connect_activated(move |_| {
        if let Some(navigation) = navigation.upgrade() {
            navigation.push(page.get_or_init(&make));
        }
    });
}

fn has_key(settings: &gio::Settings, key: &str) -> bool {
    settings
        .settings_schema()
        .is_some_and(|schema| schema.has_key(key))
}

fn bind_style(
    builder: &gtk::Builder,
    interface: &gio::Settings,
    appearance: Option<&gio::Settings>,
) {
    bind_style_choice(builder, interface);
    bind_schedule(builder, appearance);
    bind_accent(builder, interface, appearance);
}

fn bind_accent(
    builder: &gtk::Builder,
    interface: &gio::Settings,
    appearance: Option<&gio::Settings>,
) {
    if !has_key(interface, "accent-color") {
        object::<gtk::Widget>(builder, "accent_row").set_visible(false);
        return;
    }
    let swatches: Rc<Vec<gtk::ToggleButton>> = Rc::new(
        ACCENTS
            .iter()
            .map(|accent| object(builder, accent))
            .collect(),
    );
    let wallpaper: gtk::ToggleButton = object(builder, "wallpaper_accent");
    let appearance = appearance
        .filter(|appearance| has_key(appearance, "accent-from-wallpaper"))
        .cloned();
    let showing = Rc::new(Cell::new(false));
    for (index, swatch) in swatches.iter().enumerate() {
        let (interface, appearance, showing) =
            (interface.clone(), appearance.clone(), Rc::clone(&showing));
        let accent = i32::try_from(index).unwrap_or_default();
        swatch.connect_toggled(move |swatch| {
            if showing.get() || !swatch.is_active() {
                return;
            }
            // Turned off first: meanwhile the shell keeps accent-color at
            // the one nearest to the wallpaper's.
            if let Some(appearance) = &appearance {
                write(appearance, "accent-from-wallpaper", &false.to_variant());
            }
            if let Err(error) = interface.set_enum("accent-color", accent) {
                tracing::warn!("cannot set the accent colour: {error}");
            }
        });
    }
    wallpaper.set_visible(appearance.is_some());
    let colors = gtk::CssProvider::new();
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &colors,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    let show: Rc<dyn Fn()> = {
        let (interface, appearance) = (interface.clone(), appearance.clone());
        let (wallpaper, showing) = (wallpaper.downgrade(), Rc::clone(&showing));
        Rc::new(move || {
            let Some(wallpaper) = wallpaper.upgrade() else {
                return;
            };
            if let Some(appearance) = &appearance {
                let taken: (String, String) = appearance
                    .value("wallpaper-accent")
                    .get()
                    .unwrap_or_default();
                colors.load_from_string(&wallpaper_swatch_css(&taken));
            }
            let from_wallpaper = appearance
                .as_ref()
                .is_some_and(|appearance| appearance.boolean("accent-from-wallpaper"));
            let accent = usize::try_from(interface.enum_("accent-color")).unwrap_or(usize::MAX);
            showing.set(true);
            if from_wallpaper {
                wallpaper.set_active(true);
            } else if let Some(swatch) = swatches.get(accent) {
                swatch.set_active(true);
            }
            showing.set(false);
            wallpaper.set_icon_name(if from_wallpaper {
                "object-select-symbolic"
            } else {
                "preferences-desktop-wallpaper-symbolic"
            });
        })
    };
    show();
    let changed = Rc::clone(&show);
    interface.connect_changed(Some("accent-color"), move |_, _| changed());
    let Some(appearance) = appearance else {
        return;
    };
    appearance.connect_changed(None, move |_, key| {
        if matches!(key, "accent-from-wallpaper" | "wallpaper-accent") {
            show();
        }
    });
    wallpaper.connect_toggled(move |wallpaper| {
        if !showing.get() && wallpaper.is_active() {
            write(&appearance, "accent-from-wallpaper", &true.to_variant());
        }
    });
}

fn wallpaper_swatch_css((light, dark): &(String, String)) -> String {
    match (meridian_accent::parse(light), meridian_accent::parse(dark)) {
        (Some(light), Some(dark)) => format!(
            ".accent-swatch.wallpaper {{ background: linear-gradient(135deg, {} 50%, {} 50%); \
             color: {}; }}",
            meridian_accent::hex(light),
            meridian_accent::hex(dark),
            meridian_accent::foreground(light)
        ),
        _ => String::new(),
    }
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
            // Shut while it is on as well; turned on, it opens to set the
            // hours.
            schedule.set_expanded(false);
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
            // The hours, seen while it is shut.
            let shown = schedule.downgrade();
            let show_hours = move |appearance: &gio::Settings| {
                let Some(schedule) = shown.upgrade() else {
                    return;
                };
                let time = |key| {
                    let minutes = appearance.uint(key);
                    format!("{:02}:{:02}", minutes / 60, minutes % 60)
                };
                schedule.set_subtitle(&if appearance.boolean("dark-style-scheduled") {
                    gettext_f(
                        "From {from} until {until}",
                        &[
                            ("from", &time("dark-style-from")),
                            ("until", &time("dark-style-until")),
                        ],
                    )
                } else {
                    String::new()
                });
            };
            show_hours(appearance);
            appearance.connect_changed(None, move |appearance, key| {
                if key.starts_with("dark-style-") {
                    show_hours(appearance);
                }
            });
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

fn bind_shell(builder: &gtk::Builder, appearance: Option<&gio::Settings>) {
    let Some(appearance) = appearance else {
        object::<gtk::Widget>(builder, "shell_group").set_visible(false);
        return;
    };
    for key in ["glass", "shell-dark"] {
        appearance
            .bind(
                key,
                &object::<adw::SwitchRow>(builder, &key.replace('-', "_")),
                "active",
            )
            .build();
    }
    appearance
        .bind(
            "glass-clarity",
            &object::<gtk::Scale>(builder, "glass_clarity").adjustment(),
            "value",
        )
        .build();
    let glass: adw::SwitchRow = object(builder, "glass");
    let clarity: gtk::Widget = object(builder, "glass_clarity_row");
    let tint: adw::SwitchRow = object(builder, "glass_tint");
    let strength: gtk::Widget = object(builder, "glass_tint_strength_row");
    if has_key(appearance, "glass-tint") {
        appearance.bind("glass-tint", &tint, "active").build();
        appearance
            .bind(
                "glass-tint-strength",
                &object::<gtk::Scale>(builder, "glass_tint_strength").adjustment(),
                "value",
            )
            .build();
    } else {
        tint.set_visible(false);
        strength.set_visible(false);
    }
    let show = {
        let (glass, tint) = (glass.downgrade(), tint.downgrade());
        move || {
            let (Some(glass), Some(tint)) = (glass.upgrade(), tint.upgrade()) else {
                return;
            };
            clarity.set_sensitive(glass.is_active());
            tint.set_sensitive(glass.is_active());
            strength.set_sensitive(glass.is_active() && tint.is_active());
        }
    };
    show();
    let shown = show.clone();
    glass.connect_active_notify(move |_| shown());
    tint.connect_active_notify(move |_| show());
}

fn themes_page(interface: &gio::Settings) -> adw::NavigationPage {
    let builder = builder("appearance-themes");
    bind_choices(
        &object(&builder, "cursor_size"),
        interface,
        "cursor-size",
        CURSOR_SIZES.map(|size| size.to_variant()).into(),
        Some(|size| {
            let size = size.get::<i32>().unwrap_or_default();
            ngettext_f(
                "{size} Pixel",
                "{size} Pixels",
                size.unsigned_abs(),
                &[("size", &size.to_string())],
            )
        }),
    );
    let rows: [(adw::ComboRow, &'static str); 3] = [
        (object(&builder, "icon_theme"), "icon-theme"),
        (object(&builder, "cursor_theme"), "cursor-theme"),
        (object(&builder, "gtk_theme"), "gtk-theme"),
    ];
    let interface = interface.clone();
    glib::spawn_future_local(async move {
        let found = gio::spawn_blocking(|| {
            let icons = themes::folders("icons");
            [
                themes::icon_themes(&icons),
                themes::cursor_themes(&icons),
                themes::gtk_themes(&themes::folders("themes")),
            ]
        })
        .await;
        let Ok(found) = found else {
            return;
        };
        for ((row, key), found) in rows.into_iter().zip(found) {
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
            bind_choices(&row, &interface, key, values, None);
            row.set_sensitive(true);
        }
    });
    object(&builder, "page")
}

fn fonts_page(interface: &gio::Settings) -> adw::NavigationPage {
    let builder = builder("appearance-fonts");
    for (key, button) in [
        ("font-name", "interface_font"),
        ("document-font-name", "document_font"),
        ("monospace-font-name", "monospace_font"),
    ] {
        bind_font(interface, key, &object(&builder, button));
    }
    bind_choices(
        &object(&builder, "font_hinting"),
        interface,
        "font-hinting",
        ["none", "slight", "medium", "full"]
            .map(ToVariant::to_variant)
            .into(),
        None,
    );
    bind_choices(
        &object(&builder, "font_antialiasing"),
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
            &object::<adw::SpinRow>(&builder, "text_scaling"),
            "value",
        )
        .build();
    object(&builder, "page")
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

fn windows_page(
    interface: Option<&gio::Settings>,
    appearance: Option<&gio::Settings>,
    wm: Option<&gio::Settings>,
) -> adw::NavigationPage {
    let builder = builder("appearance-windows");
    match wm {
        Some(wm) => bind_windows(&builder, wm),
        None => object::<gtk::Widget>(&builder, "windows_group").set_visible(false),
    }
    let Some(interface) = interface else {
        object::<gtk::Widget>(&builder, "motion_group").set_visible(false);
        return object(&builder, "page");
    };
    let animations: adw::SwitchRow = object(&builder, "animations");
    interface
        .bind("enable-animations", &animations, "active")
        .build();
    let speed: gtk::Widget = object(&builder, "animation_speed_row");
    let effect: adw::ComboRow = object(&builder, "minimize_effect");
    if let Some(appearance) = appearance {
        bind_speed(&builder, appearance);
        bind_choices(
            &effect,
            appearance,
            "minimize-effect",
            vec!["scale".to_variant(), "magic-lamp".to_variant()],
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
    }
    object(&builder, "page")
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

struct Background {
    settings: gio::Settings,
    grid: gtk::FlowBox,
    add: gtk::FlowBoxChild,
    position: adw::ComboRow,
    time: adw::ToggleGroup,
    light_preview: Thumb,
    dark_preview: Thumb,
    listed: RefCell<Vec<Wallpaper>>,
    tiles: RefCell<Vec<Tile>>,
    /// Counts the listings asked for, so that an older one is dropped.
    listing: Cell<u64>,
    thumbnails: RefCell<HashMap<String, gdk::Texture>>,
    wanted: RefCell<VecDeque<String>>,
    decoding: Cell<u32>,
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
            listed: RefCell::default(),
            tiles: RefCell::default(),
            listing: Cell::new(0),
            thumbnails: RefCell::default(),
            wanted: RefCell::default(),
            decoding: Cell::new(0),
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
        background.accept_drops();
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
                    background.show_listed();
                }
                "picture-uri" | "picture-uri-dark" | "primary-color" => background.show_chosen(),
                _ => {}
            }
        });
        background.show_chosen();
        background.list();
        bind_placement(builder, &background.position, &background.settings);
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
        let listing = self.listing.get() + 1;
        self.listing.set(listing);
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let listed = gio::spawn_blocking(|| {
                let mut listed = wallpapers::installed();
                listed.extend(wallpapers::added());
                listed
            })
            .await;
            let (Some(background), Ok(listed)) = (this.upgrade(), listed) else {
                return;
            };
            if background.listing.get() == listing {
                background.listed.replace(listed);
                background.show_listed();
            }
        });
    }

    fn show_listed(self: &Rc<Self>) {
        for tile in self.tiles.take() {
            self.grid.remove(&tile.child);
        }
        let mut listed = self.listed.borrow().clone();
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
                .tooltip_text(gettext("Remove Picture"))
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
        while self.decoding.get() < DECODERS && !self.wanted.borrow().is_empty() {
            self.decoding.set(self.decoding.get() + 1);
            let this = Rc::downgrade(self);
            glib::spawn_future_local(async move {
                while let Some(uri) = this
                    .upgrade()
                    .and_then(|background| background.wanted.borrow_mut().pop_front())
                {
                    let decoding = uri.clone();
                    let decoded =
                        gio::spawn_blocking(move || wallpapers::thumbnail(&decoding)).await;
                    let Some(background) = this.upgrade() else {
                        return;
                    };
                    match decoded {
                        Ok(Ok(texture)) => background.show_thumbnail(&uri, &texture),
                        Ok(Err(error)) => {
                            tracing::warn!("cannot show the picture {uri}: {error}");
                        }
                        Err(_) => {}
                    }
                }
                if let Some(background) = this.upgrade() {
                    background.decoding.set(background.decoding.get() - 1);
                }
            });
        }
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

    fn accept_drops(self: &Rc<Self>) {
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let this = Rc::downgrade(self);
        drop.connect_drop(move |_, value, _, _| {
            let (Some(background), Ok(files)) = (this.upgrade(), value.get::<gdk::FileList>())
            else {
                return false;
            };
            let pictures: Vec<gio::File> = files.files().into_iter().filter(is_picture).collect();
            if pictures.is_empty() {
                return false;
            }
            background.add(&pictures);
            true
        });
        self.grid.add_controller(drop);
    }

    fn choose(self: &Rc<Self>, parent: &gtk::Widget) {
        let pictures = gtk::FileFilter::new();
        pictures.set_name(Some(&gettext("Pictures")));
        pictures.add_mime_type("image/*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&pictures);
        let dialog = gtk::FileDialog::builder()
            .title(gettext("Add Pictures"))
            .filters(&filters)
            .default_filter(&pictures)
            .build();
        if let Some(folder) = glib::user_special_dir(glib::UserDirectory::Pictures) {
            dialog.set_initial_folder(Some(&gio::File::for_path(folder)));
        }
        let window = parent.root().and_downcast::<gtk::Window>();
        let this = Rc::downgrade(self);
        dialog.open_multiple(window.as_ref(), gio::Cancellable::NONE, move |chosen| {
            if let (Ok(chosen), Some(background)) = (chosen, this.upgrade()) {
                let chosen: Vec<gio::File> = chosen.iter::<gio::File>().flatten().collect();
                background.add(&chosen);
            }
        });
    }

    /// Copies pictures among those added, so that they stay when those
    /// chosen are moved or deleted, and sets the first.
    fn add(self: &Rc<Self>, files: &[gio::File]) {
        let paths: Vec<_> = files.iter().filter_map(gio::File::path).collect();
        let this = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let copied = gio::spawn_blocking(move || {
                let folder = wallpapers::added_folder();
                paths
                    .into_iter()
                    .map(|path| {
                        if path.parent() == Some(folder.as_path()) {
                            return Ok(path);
                        }
                        std::fs::create_dir_all(&folder)?;
                        let copy = wallpapers::copy_name(&path);
                        std::fs::copy(&path, &copy).map(|_| copy)
                    })
                    .collect::<Vec<std::io::Result<_>>>()
            })
            .await;
            let (Some(background), Ok(copied)) = (this.upgrade(), copied) else {
                return;
            };
            let mut first = None;
            for copy in copied {
                match copy {
                    Ok(copy) => {
                        let uri = gio::File::for_path(copy).uri().to_string();
                        let added = Wallpaper::single(&uri, true);
                        let mut listed = background.listed.borrow_mut();
                        if !listed.contains(&added) {
                            listed.push(added);
                        }
                        first.get_or_insert(uri);
                    }
                    Err(error) => tracing::warn!("cannot add a picture: {error}"),
                }
            }
            let Some(first) = first else {
                return;
            };
            background.show_listed();
            background.set_picture(&first, &first);
        });
    }

    fn remove(self: &Rc<Self>, uri: &str) {
        if let Err(error) = gio::File::for_uri(uri).delete(gio::Cancellable::NONE) {
            tracing::warn!("cannot remove the picture {uri}: {error}");
            return;
        }
        self.listed
            .borrow_mut()
            .retain(|wallpaper| wallpaper.light != uri);
        let (light, dark) = self.set();
        if light == uri || dark == uri {
            let kept = |set: String| if set == uri { String::new() } else { set };
            let (light, dark) = (kept(light), kept(dark));
            match (light.is_empty(), dark.is_empty()) {
                (true, false) => self.set_picture(&dark, &dark),
                (false, true) => self.set_picture(&light, &light),
                _ => self.set_picture(&light, &dark),
            }
        }
        self.show_listed();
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

fn bind_placement(builder: &gtk::Builder, position: &adw::ComboRow, settings: &gio::Settings) {
    bind_choices(
        position,
        settings,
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
        Some(|_| gettext("None")),
    );
    // The compositor reads the color as #rrggbb and nothing else.
    settings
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

fn is_picture(file: &gio::File) -> bool {
    let (kind, _) = gio::content_type_guess(file.path(), None);
    gio::content_type_is_mime_type(&kind, "image/*")
}

fn add_tile() -> gtk::FlowBoxChild {
    let label = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    label.append(&gtk::Image::from_icon_name("list-add-symbolic"));
    label.append(&gtk::Label::new(Some(&gettext("Add Picture…"))));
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
