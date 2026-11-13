//! Style, accent color, wallpaper, the shell's glass, window decorations and
//! animations. The rows show what `GSettings` holds and write to it; the
//! compositor, the shell and the apps pick the changes up from there.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    rc::Rc,
};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f};
use meridian_themes::Wallpaper;
use meridian_toolkit::{
    Align, BoxShadow, CarryPhase, Dropped, HEADING_FONT, Paint, Placed, Sender, Sides, Steps, View,
    action_row, boxed_list,
    canvas::Point,
    color_chooser, color_of, column, combo_row, empty, expander_row, hex, icon, label, overlay,
    parse_hex, picture, preferences_group, preferences_page, row, slider, spin_button,
    style::{DISABLED, Style},
};

use crate::{
    chooser,
    dark_choice::DarkChoice,
    rows::{Choice, choices, installed_settings, spin, switch, text_button, time, write},
    wallpapers,
    window::{Message as Shown, Page, Toast, Ui},
};

const ACCENTS: [(&str, &str, u32); 9] = [
    ("blue", meridian_i18n::gettext_noop("Blue"), 0x3584e4),
    ("teal", meridian_i18n::gettext_noop("Teal"), 0x2190a4),
    ("green", meridian_i18n::gettext_noop("Green"), 0x3a944a),
    ("yellow", meridian_i18n::gettext_noop("Yellow"), 0xc88800),
    ("orange", meridian_i18n::gettext_noop("Orange"), 0xed5b00),
    ("red", meridian_i18n::gettext_noop("Red"), 0xe62d42),
    ("pink", meridian_i18n::gettext_noop("Pink"), 0xd56199),
    ("purple", meridian_i18n::gettext_noop("Purple"), 0x9141ac),
    ("slate", meridian_i18n::gettext_noop("Slate"), 0x6f8396),
];
const SWATCH: f32 = 24.0;
const SWATCH_SPACING: f32 = 6.0;
const ACCENT_ENDS: f32 = 15.0;

const RIGHT_BUTTONS: [&str; 3] = ["close", "minimize,close", "minimize,maximize,close"];
const LEFT_BUTTONS: [&str; 3] = ["close", "close,minimize", "close,minimize,maximize"];
const KEPT_BUTTONS: &str = "kept-button-layout";

const SCHEDULE: &str = "dark-schedule";
const SPEED: &str = "animation-speed";
const DRAFT: &str = "background-color";

const DECODERS: usize = 3;

const SCALE: f32 = 200.0;

/// How wide the content of the page is before it is laid out; the least a
/// wallpaper's tile is, and how far apart tiles are; the style cards.
const CONTENT: f32 = 554.0;
const TILE_LEAST: f32 = 140.0;
const TILE_SPACING: f32 = 12.0;
const FEW_LINES: usize = 2;
const PINNED_HEIGHT: f32 = 52.0;
const CARD_SPACING: f32 = 18.0;
const WINDOW: (f32, f32) = (76.0, 52.0);
const WINDOW_HEADER: f32 = 10.0;
const OUTLINE: f32 = 3.0;
const OUTLINE_OFFSET: f32 = 2.0;

#[derive(Clone)]
pub enum Message {
    Width(f32),
    Style(bool),
    Accent(usize),
    WallpaperAccent,
    Listed(u64, Rc<[Wallpaper]>),
    Thumbnail(String, Option<PathBuf>),
    Wallpaper(Wallpaper),
    Add,
    Added(Rc<[PathBuf]>),
    Remove(String),
    /// The pictures set back as they were before the last removal.
    Undo,
    /// The picture removed, at this URI, put in the trash.
    Forget(String),
    All(bool),
    Differs,
    Shown(bool),
    ChooseColor(Chosen),
    Color(u32),
    CloseColor,
    Buttons(Option<usize>, Option<bool>),
    PagePlaced(Placed),
    BackgroundPlaced(Placed),
}

/// What a color chosen in the dialog goes to: the background, or the start
/// or end of a border's gradient that `key` holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chosen {
    Background,
    Border { key: &'static str, end: bool },
}

fn gradient(settings: &gio::Settings, key: &str) -> (String, String, u32) {
    settings.value(key).get().unwrap_or_default()
}

struct Removed {
    uri: String,
    set: (String, String),
}

struct Appearance {
    sender: Sender<Shown>,
    interface: Option<gio::Settings>,
    appearance: Option<gio::Settings>,
    background: Option<gio::Settings>,
    wm: Option<gio::Settings>,
    mobile: Option<gio::Settings>,
    width: f32,
    listed: Option<Rc<[Wallpaper]>>,
    listing: u64,
    thumbnails: HashMap<String, Option<PathBuf>>,
    wanted: Rc<RefCell<VecDeque<String>>>,
    decoding: Rc<RefCell<HashSet<String>>>,
    decoders: Rc<RefCell<usize>>,
    dark: DarkChoice,
    choosing_color: Option<Chosen>,
    removed: Option<Removed>,
    all: bool,
    page_at: Option<Placed>,
    background_at: Option<Placed>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let page = Appearance {
        sender: sender.clone(),
        interface: installed_settings(sender, "org.gnome.desktop.interface"),
        appearance: installed_settings(sender, "org.meridian.appearance"),
        background: installed_settings(sender, "org.gnome.desktop.background"),
        wm: installed_settings(sender, "org.gnome.desktop.wm.preferences"),
        mobile: installed_settings(sender, "org.meridian.mobile"),
        width: CONTENT,
        listed: None,
        listing: 0,
        thumbnails: HashMap::new(),
        wanted: Rc::default(),
        decoding: Rc::default(),
        decoders: Rc::default(),
        dark: DarkChoice::default(),
        choosing_color: None,
        removed: None,
        all: false,
        page_at: None,
        background_at: None,
    };
    page.list(1);
    Box::new(Appearance { listing: 1, ..page })
}

fn has_key(settings: &gio::Settings, key: &str) -> bool {
    settings
        .settings_schema()
        .is_some_and(|schema| schema.has_key(key))
}

impl Appearance {
    fn list(&self, listing: u64) {
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let listed = gio::spawn_blocking(|| {
                let mut listed = meridian_themes::added();
                listed.reverse();
                listed.extend(meridian_themes::installed());
                listed
            })
            .await;
            if let Ok(listed) = listed {
                sender.send(Shown::Appearance(Message::Listed(listing, listed.into())));
            }
        });
    }

    fn set(&self) -> (String, String) {
        let Some(background) = &self.background else {
            return (String::new(), String::new());
        };
        let light = background.string("picture-uri").to_string();
        let dark = background.string("picture-uri-dark").to_string();
        let dark = if dark.is_empty() { light.clone() } else { dark };
        (light, dark)
    }

    fn covered_by(&self, wallpapers: &[Wallpaper]) -> bool {
        let (light, dark) = self.set();
        wallpapers
            .iter()
            .any(|wallpaper| wallpaper.light == light && wallpaper.dark == dark)
            || (wallpapers.iter().any(|wallpaper| wallpaper.light == light)
                && wallpapers.iter().any(|wallpaper| wallpaper.dark == dark))
    }

    fn shown(&self) -> Vec<Wallpaper> {
        let removed = self.removed.as_ref().map(|removed| removed.uri.as_str());
        let mut shown: Vec<Wallpaper> = self
            .listed
            .iter()
            .flat_map(|listed| listed.iter())
            .filter(|wallpaper| Some(wallpaper.light.as_str()) != removed)
            .cloned()
            .collect();
        let (light, dark) = self.set();
        if !light.is_empty() && !self.covered_by(&shown) {
            shown.insert(
                0,
                Wallpaper {
                    dark,
                    ..Wallpaper::single(&light, false)
                },
            );
        }
        shown
    }

    fn differ(&self) -> bool {
        let (light, dark) = self.set();
        let Some(listed) = &self.listed else {
            return false;
        };
        light != dark
            && !listed
                .iter()
                .any(|wallpaper| wallpaper.light == light && wallpaper.dark == dark)
    }

    fn set_picture(&self, light: &str, dark: &str) {
        if let Some(background) = &self.background {
            wallpapers::set(background, light, dark);
        }
    }

    fn merge(&self, dark_in_use: bool) {
        let (light, dark) = self.set();
        let kept = if dark_in_use { dark } else { light };
        let wallpaper = self
            .listed
            .iter()
            .flat_map(|listed| listed.iter())
            .find(|wallpaper| {
                let half = if dark_in_use {
                    &wallpaper.dark
                } else {
                    &wallpaper.light
                };
                *half == kept
            });
        match wallpaper {
            Some(wallpaper) => self.set_picture(&wallpaper.light, &wallpaper.dark),
            None => self.set_picture(&kept, &kept),
        }
    }

    fn want_thumbnails(&mut self) {
        let (light, dark) = self.set();
        let mut wanted: Vec<String> = vec![light, dark];
        for wallpaper in self.shown() {
            wanted.extend([wallpaper.light, wallpaper.dark]);
        }
        {
            let decoding = self.decoding.borrow();
            let mut queue = self.wanted.borrow_mut();
            queue.clear();
            for uri in wanted {
                if !uri.is_empty()
                    && !self.thumbnails.contains_key(&uri)
                    && !decoding.contains(&uri)
                    && !queue.contains(&uri)
                {
                    queue.push_back(uri);
                }
            }
        }
        while *self.decoders.borrow() < DECODERS && !self.wanted.borrow().is_empty() {
            *self.decoders.borrow_mut() += 1;
            let (wanted, decoding, decoders, sender) = (
                Rc::clone(&self.wanted),
                Rc::clone(&self.decoding),
                Rc::clone(&self.decoders),
                self.sender.clone(),
            );
            glib::spawn_future_local(async move {
                loop {
                    let Some(uri) = wanted.borrow_mut().pop_front() else {
                        break;
                    };
                    decoding.borrow_mut().insert(uri.clone());
                    let made = match wallpapers::thumbnail(&uri).await {
                        Ok(path) => Some(path),
                        Err(error) => {
                            tracing::warn!("cannot show the picture {uri}: {error}");
                            None
                        }
                    };
                    decoding.borrow_mut().remove(&uri);
                    sender.send(Shown::Appearance(Message::Thumbnail(uri, made)));
                }
                *decoders.borrow_mut() -= 1;
            });
        }
    }

    fn add(&self, paths: Vec<PathBuf>) {
        let (sender, background) = (self.sender.clone(), self.background.clone());
        glib::spawn_future_local(async move {
            let copied = gio::spawn_blocking(move || {
                paths
                    .iter()
                    .map(|path| meridian_themes::add(path))
                    .collect::<Vec<_>>()
            })
            .await;
            let Ok(copied) = copied else {
                return;
            };
            let mut first = None;
            for copy in copied {
                match copy {
                    Ok(copy) => {
                        first.get_or_insert(gio::File::for_path(copy).uri().to_string());
                    }
                    Err(error) => tracing::warn!("cannot add a picture: {error}"),
                }
            }
            if let (Some(first), Some(background)) = (first, background) {
                wallpapers::set(&background, &first, &first);
            }
            sender.send(Shown::Appearance(Message::Added(Rc::from([]))));
        });
    }

    fn remove(&mut self, uri: &str) {
        self.forget();
        let Some(background) = &self.background else {
            return;
        };
        let set = (
            background.string("picture-uri").to_string(),
            background.string("picture-uri-dark").to_string(),
        );
        let (light, dark) = self.set();
        match (light == uri, dark == uri) {
            (true, true) => wallpapers::reset(background),
            (true, false) => self.set_picture(&dark, &dark),
            (false, true) => self.set_picture(&light, &light),
            (false, false) => {}
        }
        self.removed = Some(Removed {
            uri: uri.to_owned(),
            set,
        });
        self.sender.send(Shown::ToastWith(Rc::new(Toast {
            text: gettext("Picture removed"),
            action: Some((gettext("Undo"), Shown::Appearance(Message::Undo))),
            gone: Some(Shown::Appearance(Message::Forget(uri.to_owned()))),
        })));
    }

    fn forget(&mut self) {
        let Some(removed) = self.removed.take() else {
            return;
        };
        if let Err(error) = gio::File::for_uri(&removed.uri).trash(gio::Cancellable::NONE) {
            tracing::warn!(
                "cannot move the picture {} to the trash: {error}",
                removed.uri
            );
        }
        self.listing += 1;
        self.list(self.listing);
    }

    fn undo(&mut self) {
        if let Some(Removed {
            set: (light, dark), ..
        }) = self.removed.take()
        {
            self.set_picture(&light, &dark);
        }
    }

    fn tiles(&self) -> (usize, f32) {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a few columns"
        )]
        let columns = (((self.width + TILE_SPACING) / (TILE_LEAST + TILE_SPACING)).floor()
            as usize)
            .clamp(2, 8);
        #[expect(clippy::cast_precision_loss, reason = "a few columns")]
        let count = columns as f32;
        let tile = (self.width - TILE_SPACING * (count - 1.0)) / count;
        (columns, (tile * 10.0 / 16.0).floor())
    }

    fn thumbnail(&self, uri: &str) -> Option<View<Shown>> {
        let path = self.thumbnails.get(uri)?.as_ref()?;
        Some(picture(path.clone()))
    }

    fn thumb(&self, light: &str, dark: &str, fill: Option<[f32; 4]>) -> View<Shown> {
        let mut layers = vec![match fill {
            Some(fill) => empty().fill(fill),
            None => empty().fill(Paint::Current(0.1)),
        }];
        layers.extend(self.thumbnail(light));
        if light != dark
            && let Some(dark) = self.thumbnail(dark)
        {
            layers.push(row([empty(), overlay([dark]).clip()]).homogeneous());
        }
        overlay(layers).clip()
    }

    fn style_group(&self, style: &Style, interface: &gio::Settings) -> View<Shown> {
        let dark_in_use = interface.string("color-scheme") == "prefer-dark";
        let (light, dark) = self.set();
        let fill = self
            .background
            .as_ref()
            .and_then(|background| parse_hex(&background.string("primary-color")))
            .map(color_of);
        let card_height = ((self.width - CARD_SPACING) / 2.0 * 10.0 / 16.0).floor();
        let card = |is_dark: bool, uri: &str, title: String| {
            let (header, body) = if is_dark {
                (0x2e2e32, 0x222226)
            } else {
                (0xebebed, 0xfafafb)
            };
            let window = column([
                empty().least(0.0, WINDOW_HEADER).fill(color_of(header)),
                empty()
                    .least(0.0, WINDOW.1 - WINDOW_HEADER)
                    .fill(color_of(body)),
            ])
            .least(WINDOW.0, 0.0)
            .radius(6.0)
            .clip()
            .box_shadow(BoxShadow {
                offset: Point { x: 0.0, y: 1.0 },
                blur: 4.0,
                spread: 0.0,
                color: [0.0, 0.0, 0.0, 0.35],
                inset: false,
            })
            .align(Align::Center, Align::Center);
            let preview = overlay([self.thumb(uri, uri, fill), window])
                .least(0.0, card_height)
                .radius(10.0)
                .clip();
            let preview = outlined(style, preview, 10.0, 0.0, is_dark == dark_in_use);
            column([preview, label(title).align(Align::Center, Align::Center)])
                .spacing(8.0)
                .on_press(Shown::Appearance(Message::Style(is_dark)))
                .expand(true, false)
                .key(("style", is_dark))
        };
        let cards = row([
            card(false, &light, gettext("Light")),
            card(true, &dark, gettext("Dark")),
        ])
        .homogeneous()
        .spacing(CARD_SPACING);
        preferences_group(gettext("Style"), "", None, [cards]).key("style")
    }

    fn schedule_and_accent(
        &self,
        ui: &Ui,
        style: &Style,
        interface: &gio::Settings,
    ) -> View<Shown> {
        let mut rows = Vec::new();
        if let Some(appearance) = self
            .appearance
            .as_ref()
            .filter(|appearance| has_key(appearance, "dark-style-scheduled"))
        {
            let scheduled = appearance.boolean("dark-style-scheduled");
            let hour = |key| {
                let minutes = appearance.uint(key);
                format!("{:02}:{:02}", minutes / 60, minutes % 60)
            };
            let subtitle = if scheduled {
                gettext_f(
                    "From {from} until {until}",
                    &[
                        ("from", &hour("dark-style-from")),
                        ("until", &hour("dark-style-until")),
                    ],
                )
            } else {
                String::new()
            };
            let expanded = ui.is_expanded(SCHEDULE);
            let enable = if scheduled {
                Shown::Write(
                    appearance.clone(),
                    "dark-style-scheduled",
                    false.to_variant(),
                )
            } else {
                Shown::Both(Rc::from([
                    Shown::Write(
                        appearance.clone(),
                        "dark-style-scheduled",
                        true.to_variant(),
                    ),
                    Shown::Expand(SCHEDULE.to_owned(), true),
                ]))
            };
            rows.push(
                expander_row(
                    style,
                    gettext("Dark Style on a Schedule"),
                    subtitle,
                    [],
                    expanded,
                    Shown::Expand(SCHEDULE.to_owned(), !expanded),
                    Some((scheduled, enable)),
                    [
                        action_row(
                            style,
                            gettext("From"),
                            "",
                            [],
                            [time(ui, appearance, "dark-style-from")],
                            None,
                        ),
                        action_row(
                            style,
                            gettext("Until"),
                            "",
                            [],
                            [time(ui, appearance, "dark-style-until")],
                            None,
                        ),
                    ],
                )
                .key(SCHEDULE),
            );
        }
        if has_key(interface, "accent-color") {
            rows.push(self.accent_row(style, interface));
        }
        preferences_group("", "", None, [boxed_list(style, false, None, rows)]).key("schedule")
    }

    fn accent_row(&self, style: &Style, interface: &gio::Settings) -> View<Shown> {
        let wallpaper = self
            .appearance
            .as_ref()
            .filter(|appearance| has_key(appearance, "accent-from-wallpaper"));
        let from_wallpaper =
            wallpaper.is_some_and(|appearance| appearance.boolean("accent-from-wallpaper"));
        let chosen = usize::try_from(interface.enum_("accent-color")).ok();
        let tick = |on: bool, foreground: [f32; 4]| {
            icon("object-select-symbolic", 16.0)
                .foreground(foreground)
                .opacity(if on { 1.0 } else { 0.0 })
                .align(Align::Center, Align::Center)
        };
        let white = [1.0, 1.0, 1.0, 1.0];
        let mut swatches: Vec<View<Shown>> = ACCENTS
            .iter()
            .enumerate()
            .map(|(at, &(name, title, color))| {
                overlay([tick(!from_wallpaper && chosen == Some(at), white)])
                    .least(SWATCH, SWATCH)
                    .radius(SWATCH / 2.0)
                    .fill(color_of(color))
                    .tooltip(gettext(title))
                    .on_press(Shown::Appearance(Message::Accent(at)))
                    .key(name)
            })
            .collect();
        if let Some(appearance) = wallpaper {
            let (light, dark): (String, String) = appearance
                .value("wallpaper-accent")
                .get()
                .unwrap_or_default();
            let colors = meridian_accent::parse(&light).zip(meridian_accent::parse(&dark));
            let inside = match colors {
                Some((light, dark)) => {
                    row([empty().fill(color_of(light)), empty().fill(color_of(dark))]).homogeneous()
                }
                None => empty().fill(Paint::Current(0.1)),
            };
            let foreground = colors.map_or(style.dialog.foreground, |(light, _)| {
                meridian_accent::foreground_rgba(light)
            });
            let marked = if from_wallpaper {
                tick(true, foreground)
            } else {
                icon("preferences-desktop-wallpaper-symbolic", 16.0)
                    .foreground(foreground)
                    .align(Align::Center, Align::Center)
            };
            swatches.push(
                overlay([inside, marked])
                    .least(SWATCH, SWATCH)
                    .radius(SWATCH / 2.0)
                    .clip()
                    .tooltip(gettext("From Wallpaper"))
                    .on_press(Shown::Appearance(Message::WallpaperAccent))
                    .key("wallpaper"),
            );
        }
        column([
            label(gettext("Accent Color")).align(Align::Start, Align::Center),
            row(swatches)
                .spacing(SWATCH_SPACING)
                .align(Align::Start, Align::Center),
        ])
        .spacing(12.0)
        .margin(Sides {
            top: ACCENT_ENDS,
            right: 12.0,
            bottom: ACCENT_ENDS,
            left: 12.0,
        })
        .key("accent")
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn background_groups(&self, ui: &Ui, style: &Style, background: &gio::Settings) -> View<Shown> {
        let (light, dark) = self.set();
        let differ = self.differ();
        let editing_dark = self.dark.editing_dark(differ);
        let (columns, height) = self.tiles();
        let is_chosen = |wallpaper: &Wallpaper| match editing_dark {
            Some(false) => wallpaper.light == light,
            Some(true) => wallpaper.dark == dark,
            None => wallpaper.light == light && wallpaper.dark == dark,
        };
        let mut shown = self.shown();
        // The tile adding pictures takes one place of the first lines.
        let few = columns * FEW_LINES - 1;
        let more = shown.len() > few;
        if more && !self.all {
            // What is chosen keeps a place, the last of those shown.
            if let Some(chosen) = shown.iter().position(is_chosen).filter(|&at| at >= few) {
                shown.swap(few - 1, chosen);
            }
            shown.truncate(few);
        }
        let add = overlay([column([
            icon("list-add-symbolic", 16.0).align(Align::Center, Align::Center),
            label(gettext("Add Picture…")).align(Align::Center, Align::Center),
        ])
        .spacing(6.0)
        .align(Align::Center, Align::Center)])
        .least(0.0, height)
        .radius(8.0)
        .border(2.0, Paint::Current(0.25))
        .hovered_fill(Paint::Current(0.05))
        .on_press(Shown::Appearance(Message::Add))
        .key("add");
        let tiles = std::iter::once(add).chain(shown.into_iter().map(|wallpaper| {
            let chosen = is_chosen(&wallpaper);
            let mut layers = vec![self.thumb(&wallpaper.light, &wallpaper.dark, None)];
            if wallpaper.added {
                layers.push(
                    overlay(
                        [icon("user-trash-symbolic", 16.0).align(Align::Center, Align::Center)],
                    )
                    .least(34.0, 34.0)
                    .radius(17.0)
                    .fill([0.0, 0.0, 0.0, 0.65])
                    .foreground([1.0, 1.0, 1.0, 1.0])
                    .hovered_fill([0.0, 0.0, 0.0, 0.75])
                    .tooltip(gettext("Remove Picture"))
                    .on_press(Shown::Appearance(Message::Remove(wallpaper.light.clone())))
                    .align(Align::End, Align::Start)
                    .margin(Sides {
                        top: 6.0,
                        right: 6.0,
                        ..Sides::default()
                    })
                    .key("remove"),
                );
            }
            let tile = overlay(layers)
                .least(0.0, height)
                .radius(8.0)
                .clip()
                .tooltip(wallpaper.name.clone())
                .on_press(Shown::Appearance(Message::Wallpaper(wallpaper.clone())));
            outlined(style, tile, 8.0, OUTLINE_OFFSET, chosen)
                .key((wallpaper.light, wallpaper.dark))
        }));
        // Lines of as many tiles as fit, the last filled out with room, so
        // that each tile is as wide.
        let mut lines = Vec::new();
        let mut tiles = tiles.peekable();
        while tiles.peek().is_some() {
            let mut line: Vec<View<Shown>> = tiles.by_ref().take(columns).collect();
            line.resize_with(columns, empty);
            lines.push(row(line).homogeneous().spacing(TILE_SPACING));
        }
        let tiles = column(lines)
            .spacing(TILE_SPACING)
            .on_sized(|width, _| Shown::Appearance(Message::Width(width)))
            .on_carried(|carry| match carry.phase {
                CarryPhase::Dropped(Dropped::Files(uris)) => {
                    let paths: Vec<PathBuf> = uris
                        .iter()
                        .filter_map(|uri| gio::File::for_uri(uri).path())
                        .filter(|path| is_picture(path))
                        .collect();
                    (!paths.is_empty()).then(|| Shown::Appearance(Message::Added(paths.into())))
                }
                CarryPhase::Dropped(_) => None,
                _ => Some(Shown::Refresh),
            })
            .key("wallpapers");
        let all = more.then(|| {
            let text = if self.all {
                gettext("Show Fewer")
            } else {
                gettext("Show All")
            };
            text_button(text)
                .on_press(Shown::Appearance(Message::All(!self.all)))
                .align(Align::Center, Align::Center)
                .key("all")
        });
        let pictures = preferences_group(
            gettext("Background"),
            "",
            self.styles(style, differ),
            std::iter::once(tiles).chain(all),
        )
        .on_placed(|placed| Shown::Appearance(Message::BackgroundPlaced(placed)))
        .key("background");
        let position = choices(
            ui,
            style,
            background,
            "picture-options",
            gettext("Picture Position"),
            "",
            vec![
                Choice::new("zoom", gettext("Zoom")),
                Choice::new("centered", gettext("Centered")),
                Choice::new("scaled", gettext("Scaled")),
                Choice::new("stretched", gettext("Stretched")),
                Choice::new("wallpaper", gettext("Tiled")),
                Choice::new("spanned", gettext("Spanned")),
            ],
            // The one value left out, which hides the picture.
            Some(|_| gettext("None")),
        );
        let position = if light.is_empty() {
            position.sensitive(false).opacity(DISABLED)
        } else {
            position
        };
        let color = parse_hex(&background.string("primary-color"));
        let swatch = empty()
            .least(24.0, 24.0)
            .radius(6.0)
            .fill(color.map_or([0.0; 4], color_of))
            .border(1.0, Paint::Current(0.15))
            .align(Align::Center, Align::Center);
        let rows = vec![
            self.dark
                .row(style, differ, Shown::Appearance(Message::Differs))
                .key("differs"),
            position,
            action_row(
                style,
                gettext("Color"),
                gettext("Around a picture that does not fill the display, or without one"),
                [],
                [swatch],
                Some(Shown::Appearance(Message::ChooseColor(Chosen::Background))),
            )
            .key("color"),
        ];
        column([
            pictures,
            preferences_group("", "", None, [boxed_list(style, false, None, rows)])
                .key("placement"),
        ])
        .spacing(12.0)
        .key("background-section")
    }

    fn styles(&self, style: &Style, differ: bool) -> Option<View<Shown>> {
        self.dark.styles(
            style,
            differ,
            [
                gettext("The picture of the light style"),
                gettext("The picture of the dark style"),
            ],
            |dark| Shown::Appearance(Message::Shown(dark)),
        )
    }

    /// The Background group's header kept at the top of the page while
    /// its own is scrolled away and its tiles are still in sight, so that
    /// which style they change stays in sight too.
    fn pinned_header(&self, style: &Style) -> Option<View<Shown>> {
        let (page, group) = (self.page_at?, self.background_at?);
        if group.y >= page.y || group.y + group.height <= page.y + PINNED_HEIGHT {
            return None;
        }
        let toggle = self.styles(style, self.differ())?;
        let header = row([
            label(gettext("Background"))
                .font(HEADING_FONT)
                .align(Align::Start, Align::Center)
                .expand(true, false),
            toggle.align(Align::End, Align::Center),
        ])
        .margin(Sides {
            left: group.x - page.x,
            right: page.x + page.width - group.x - group.width,
            ..Sides::default()
        })
        .least(0.0, PINNED_HEIGHT - 1.0);
        Some(
            column([header, empty().least(0.0, 1.0).fill(Paint::Current(0.1))])
                .fill(style.dialog.background)
                .align(Align::Fill, Align::Start),
        )
    }

    fn shell_group(ui: &Ui, style: &Style, appearance: &gio::Settings) -> View<Shown> {
        let glass = appearance.boolean("glass");
        let dimmed = |row: View<Shown>, on: bool| {
            if on {
                row
            } else {
                row.sensitive(false).opacity(DISABLED)
            }
        };
        let mut rows = vec![
            switch(
                style,
                appearance,
                "glass",
                gettext("Glass"),
                gettext(
                    "What is behind the dock, the menus and the top bar's islands shows through them",
                ),
            ),
            dimmed(
                share(
                    ui,
                    style,
                    appearance,
                    "glass-clarity",
                    gettext("Clarity"),
                    gettext("From frosted to as clear as keeps text readable"),
                ),
                glass,
            ),
        ];
        if has_key(appearance, "glass-tint") {
            let tint = appearance.boolean("glass-tint");
            rows.push(dimmed(
                switch(
                    style,
                    appearance,
                    "glass-tint",
                    gettext("Tint with Accent"),
                    gettext("Glass leans slightly to the accent color"),
                ),
                glass,
            ));
            rows.push(dimmed(
                share(
                    ui,
                    style,
                    appearance,
                    "glass-tint-strength",
                    gettext("Tint Strength"),
                    gettext("From just seen to slight"),
                ),
                glass && tint,
            ));
        }
        rows.push(switch(
            style,
            appearance,
            "shell-dark",
            gettext("Always Dark"),
            gettext("The dock, the top bar and its menus stay dark in the light style too"),
        ));
        preferences_group(
            gettext("Shell"),
            "",
            None,
            [boxed_list(style, false, None, rows)],
        )
        .key("shell")
    }

    fn kept_aside(&self) -> Option<&gio::Settings> {
        self.mobile.as_ref().filter(|mobile| {
            has_key(mobile, KEPT_BUTTONS) && !mobile.string(KEPT_BUTTONS).is_empty()
        })
    }

    fn windows_group(&self, ui: &Ui, style: &Style, wm: &gio::Settings) -> View<Shown> {
        // The rows offer three sets of buttons on either side. A layout
        // written elsewhere shows as the set it comes closest to, and is
        // only rewritten when one of the rows is changed.
        let layout = self.kept_aside().map_or_else(
            || wm.string("button-layout"),
            |mobile| mobile.string(KEPT_BUTTONS),
        );
        let left = match (layout.find("close"), layout.find(':')) {
            (Some(close), Some(colon)) => close < colon,
            (Some(_), None) => true,
            (None, _) => false,
        };
        let buttons = if layout.contains("maximize") {
            2
        } else {
            usize::from(layout.contains("minimize"))
        };
        let mut rows = vec![
            combo_row(
                style,
                gettext("Titlebar Buttons"),
                "",
                &[
                    gettext("Close Only"),
                    gettext("Minimize and Close"),
                    gettext("Minimize, Maximize and Close"),
                ],
                buttons,
                ui.is_open("button-set"),
                Shown::Open("button-set".to_owned()),
                move |at| {
                    Shown::Both(Rc::from([
                        Shown::Dismiss,
                        Shown::Appearance(Message::Buttons(Some(at), Some(left))),
                    ]))
                },
                Shown::Dismiss,
            )
            .key("button-set"),
            combo_row(
                style,
                gettext("Button Placement"),
                "",
                &[gettext("Right"), gettext("Left")],
                usize::from(left),
                ui.is_open("button-side"),
                Shown::Open("button-side".to_owned()),
                move |at| {
                    Shown::Both(Rc::from([
                        Shown::Dismiss,
                        Shown::Appearance(Message::Buttons(Some(buttons), Some(at == 1))),
                    ]))
                },
                Shown::Dismiss,
            )
            .key("button-side"),
        ];
        rows.extend(self.borders_row(ui, style));
        preferences_group(
            gettext("Windows"),
            "",
            None,
            [boxed_list(style, false, None, rows)],
        )
        .key("windows")
    }

    fn borders_row(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        const BORDERS: &str = "window-borders";
        let appearance = self
            .appearance
            .as_ref()
            .filter(|appearance| has_key(appearance, BORDERS))?;
        let on = appearance.boolean(BORDERS);
        let expanded = ui.is_expanded(BORDERS);
        let enable = if on {
            Shown::Write(appearance.clone(), BORDERS, false.to_variant())
        } else {
            Shown::Both(Rc::from([
                Shown::Write(appearance.clone(), BORDERS, true.to_variant()),
                Shown::Expand(BORDERS.to_owned(), true),
            ]))
        };
        let own = !appearance.boolean("window-border-default");
        let colors = |key, title: String| {
            let row = gradient_row(ui, style, appearance, key, title);
            if own {
                row
            } else {
                row.sensitive(false).opacity(DISABLED)
            }
        };
        Some(
            expander_row(
                style,
                gettext("Window Borders"),
                "",
                [],
                expanded,
                Shown::Expand(BORDERS.to_owned(), !expanded),
                Some((on, enable)),
                [
                    switch(
                        style,
                        appearance,
                        "window-border-default",
                        gettext("Default Colors"),
                        String::new(),
                    ),
                    spin(
                        ui,
                        style,
                        appearance,
                        "window-border-width",
                        gettext("Width"),
                        "",
                        Steps::new(1.0, 4.0, 1.0),
                    ),
                    colors("window-border-focused", gettext("Focused Window")),
                    colors("window-border-others", gettext("Other Windows")),
                ],
            )
            .key(BORDERS),
        )
    }

    fn motion_group(&self, ui: &Ui, style: &Style, interface: &gio::Settings) -> View<Shown> {
        let animated = interface.boolean("enable-animations");
        let mut rows = vec![switch(
            style,
            interface,
            "enable-animations",
            gettext("Animations"),
            gettext("Windows open, close and change size with short animations"),
        )];
        if let Some(appearance) = &self.appearance {
            let dimmed = |row: View<Shown>| {
                if animated {
                    row
                } else {
                    row.sensitive(false).opacity(DISABLED)
                }
            };
            // On a scale of doublings: half the usual speed at one end,
            // twice it at the other, and the usual in the middle.
            let doublings = appearance.double(SPEED).max(0.01).log2();
            #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
            let share = f64::midpoint(doublings, 1.0).clamp(0.0, 1.0) as f32;
            let written = appearance.clone();
            rows.push(dimmed(
                action_row(
                    style,
                    gettext("Animation Speed"),
                    gettext("From half as fast to twice as fast"),
                    [],
                    [slider(style, share, ui.is_held(SPEED), move |share, held| {
                        let speed = 2_f64.powf(f64::from(share) * 2.0 - 1.0);
                        let speed = (speed * 100.0).round() / 100.0;
                        Shown::Slide(written.clone(), SPEED, speed.to_variant(), held)
                    })
                    .least(SCALE, 0.0)],
                    None,
                )
                .key(SPEED),
            ));
            rows.push(dimmed(choices(
                ui,
                style,
                appearance,
                "minimize-effect",
                gettext("Minimize Effect"),
                "",
                vec![
                    Choice::new("scale", gettext("Scale")),
                    Choice::new("magic-lamp", gettext("Magic Lamp")),
                ],
                None,
            )));
        }
        preferences_group(
            gettext("Animations"),
            "",
            None,
            [boxed_list(style, false, None, rows)],
        )
        .key("motion")
    }
}

impl Page for Appearance {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::Appearance(message) => message,
            Shown::Refresh => {
                self.want_thumbnails();
                return;
            }
            Shown::Escape if self.choosing_color.is_some() => &Message::CloseColor,
            _ => return,
        };
        match message {
            &Message::Width(width) => {
                if width > 0.0 {
                    self.width = width;
                }
            }
            &Message::Style(dark) => {
                if let Some(interface) = &self.interface {
                    let scheme = if dark { "prefer-dark" } else { "default" };
                    if interface.string("color-scheme") != scheme {
                        write(interface, "color-scheme", &scheme.to_variant());
                    }
                }
            }
            &Message::Accent(at) => {
                // Turned off first: meanwhile the shell keeps accent-color
                // at the one nearest to the wallpaper's.
                if let Some(appearance) = self
                    .appearance
                    .as_ref()
                    .filter(|appearance| has_key(appearance, "accent-from-wallpaper"))
                {
                    write(appearance, "accent-from-wallpaper", &false.to_variant());
                }
                if let Some(interface) = &self.interface
                    && let Err(error) =
                        interface.set_enum("accent-color", i32::try_from(at).unwrap_or_default())
                {
                    tracing::warn!("cannot set the accent colour: {error}");
                }
            }
            Message::WallpaperAccent => {
                if let Some(appearance) = &self.appearance {
                    write(appearance, "accent-from-wallpaper", &true.to_variant());
                }
            }
            Message::Listed(listing, listed) => {
                if *listing == self.listing {
                    self.listed = Some(Rc::clone(listed));
                    self.want_thumbnails();
                }
            }
            Message::Thumbnail(uri, path) => {
                self.thumbnails.insert(uri.clone(), path.clone());
            }
            Message::Wallpaper(wallpaper) => {
                let (light, dark) = self.set();
                match self.dark.editing_dark(self.differ()) {
                    Some(false) => self.set_picture(&wallpaper.light, &dark),
                    Some(true) => self.set_picture(&light, &wallpaper.dark),
                    None => self.set_picture(&wallpaper.light, &wallpaper.dark),
                }
            }
            Message::Add => {
                let sender = self.sender.clone();
                glib::spawn_future_local(async move {
                    let chosen = chooser::choose(chooser::Asked {
                        title: &gettext("Add Pictures"),
                        folder: false,
                        multiple: true,
                        filters: &[(&gettext("Pictures"), &["image/*"])],
                    })
                    .await;
                    match chosen {
                        Ok(paths) if !paths.is_empty() => {
                            sender.send(Shown::Appearance(Message::Added(paths.into())));
                        }
                        Ok(_) => {}
                        Err(error) => tracing::warn!("no pictures chosen: {error}"),
                    }
                });
            }
            Message::Added(paths) => {
                if paths.is_empty() {
                    self.listing += 1;
                    self.list(self.listing);
                } else {
                    self.add(paths.to_vec());
                }
            }
            Message::Remove(uri) => self.remove(uri),
            Message::Undo => self.undo(),
            Message::Forget(uri) => {
                if self
                    .removed
                    .as_ref()
                    .is_some_and(|removed| removed.uri == *uri)
                {
                    self.forget();
                }
            }
            &Message::All(all) => self.all = all,
            &Message::PagePlaced(placed) => self.page_at = Some(placed),
            &Message::BackgroundPlaced(placed) => self.background_at = Some(placed),
            Message::Differs => {
                if let Some(dark_in_use) = self.dark.flip(self.differ()) {
                    self.merge(dark_in_use);
                }
            }
            &Message::Shown(dark) => self.dark.show(dark),
            &Message::ChooseColor(chosen) => self.choosing_color = Some(chosen),
            &Message::Color(color) => match self.choosing_color.take() {
                // The compositor reads the color as #rrggbb and nothing else.
                Some(Chosen::Background) => {
                    if let Some(background) = &self.background {
                        write(background, "primary-color", &hex(color).to_variant());
                    }
                }
                Some(Chosen::Border { key, end }) => {
                    if let Some(appearance) = &self.appearance {
                        let (mut start, mut finish, angle) = gradient(appearance, key);
                        *(if end { &mut finish } else { &mut start }) = hex(color);
                        write(appearance, key, &(start, finish, angle).to_variant());
                    }
                }
                None => {}
            },
            Message::CloseColor => self.choosing_color = None,
            &Message::Buttons(set, left) => {
                let (Some(wm), Some(set), Some(left)) = (&self.wm, set, left) else {
                    return;
                };
                let Some(buttons) = RIGHT_BUTTONS.get(set) else {
                    return;
                };
                // The application menu is for apps that draw their own
                // titlebar.
                let layout = if left {
                    format!("{}:appmenu", LEFT_BUTTONS[set])
                } else {
                    format!("appmenu:{buttons}")
                };
                match self.kept_aside() {
                    Some(mobile) => write(mobile, KEPT_BUTTONS, &layout.to_variant()),
                    None => write(wm, "button-layout", &layout.to_variant()),
                }
            }
        }
    }

    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let mut sections = Vec::new();
        if let Some(interface) = &self.interface {
            sections.push(
                column([
                    self.style_group(style, interface),
                    self.schedule_and_accent(ui, style, interface),
                ])
                .spacing(12.0)
                .key("style-section"),
            );
        }
        if let Some(background) = &self.background {
            sections.push(self.background_groups(ui, style, background));
        }
        if let Some(appearance) = &self.appearance {
            sections.push(Self::shell_group(ui, style, appearance));
        }
        if let Some(wm) = &self.wm {
            sections.push(self.windows_group(ui, style, wm));
        }
        if let Some(interface) = &self.interface {
            sections.push(self.motion_group(ui, style, interface));
        }
        let page = preferences_page(sections)
            .on_placed(|placed| Shown::Appearance(Message::PagePlaced(placed)));
        overlay([
            page.key("page"),
            self.pinned_header(style)
                .unwrap_or_else(empty)
                .key("pinned"),
        ])
    }

    fn showing(&mut self, shown: bool) {
        if !shown {
            self.forget();
        }
    }

    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        let current = match self.choosing_color? {
            Chosen::Background => self
                .background
                .as_ref()
                .and_then(|background| parse_hex(&background.string("primary-color"))),
            Chosen::Border { key, end } => self.appearance.as_ref().and_then(|appearance| {
                let (start, finish, _) = gradient(appearance, key);
                parse_hex(if end { &finish } else { &start })
            }),
        };
        let text = ui
            .draft(DRAFT)
            .map_or_else(|| current.map(hex).unwrap_or_default(), str::to_owned);
        Some(color_chooser(
            style,
            gettext("Choose a Color"),
            current,
            &text,
            |text| Shown::Draft(DRAFT.to_owned(), text),
            |color| {
                Shown::Both(Rc::from([
                    Shown::Undraft(DRAFT.to_owned()),
                    Shown::Appearance(Message::Color(color)),
                ]))
            },
            Shown::Appearance(Message::CloseColor),
        ))
    }
}

fn gradient_row(
    ui: &Ui,
    style: &Style,
    settings: &gio::Settings,
    key: &'static str,
    title: String,
) -> View<Shown> {
    let (start, end, angle) = gradient(settings, key);
    let swatch = |text: &str, end: bool| {
        empty()
            .least(24.0, 24.0)
            .radius(12.0)
            .fill(parse_hex(text).map_or([0.0; 4], color_of))
            .border(1.0, Paint::Current(0.15))
            .accessible_name(if end {
                gettext("End Color")
            } else {
                gettext("Start Color")
            })
            .on_press(Shown::Appearance(Message::ChooseColor(Chosen::Border {
                key,
                end,
            })))
            .align(Align::Center, Align::Center)
            .key(("swatch", end))
    };
    let id = format!("{key}:angle");
    let text = ui
        .draft(&id)
        .map_or_else(|| angle.to_string(), str::to_owned);
    let (written, edited) = (settings.clone(), id.clone());
    let angle = spin_button(
        &text,
        f64::from(angle),
        Steps::new(0.0, 359.0, 15.0).wrapping(),
        move |text| Shown::Draft(edited.clone(), text),
        move |angle| {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "an angle within its steps"
            )]
            let angle = angle.round() as u32;
            let (start, end, _) = gradient(&written, key);
            Shown::Both(Rc::from([
                Shown::Write(written.clone(), key, (start, end, angle).to_variant()),
                Shown::Undraft(id.clone()),
            ]))
        },
    )
    .accessible_name(gettext("Angle"))
    .align(Align::Center, Align::Center)
    .key("angle");
    action_row(
        style,
        title,
        "",
        [],
        [swatch(&start, false), swatch(&end, true), angle],
        None,
    )
    .key(key)
}

fn outlined(
    style: &Style,
    view: View<Shown>,
    radius: f32,
    offset: f32,
    chosen: bool,
) -> View<Shown> {
    let out = OUTLINE + offset;
    let ring = if chosen {
        empty()
            .radius(radius + out)
            .border(OUTLINE, style.accent.background)
    } else {
        empty()
    };
    overlay([ring, view.margin(Sides::all(out))]).margin(Sides::all(-out))
}

fn share(
    ui: &Ui,
    style: &Style,
    settings: &gio::Settings,
    key: &'static str,
    title: String,
    subtitle: String,
) -> View<Shown> {
    #[expect(clippy::cast_possible_truncation, reason = "a share of a slider")]
    let share = settings.double(key).clamp(0.0, 1.0) as f32;
    let written = settings.clone();
    action_row(
        style,
        title,
        subtitle,
        [],
        [slider(style, share, ui.is_held(key), move |share, held| {
            Shown::Slide(written.clone(), key, f64::from(share).to_variant(), held)
        })
        .least(SCALE, 0.0)],
        None,
    )
    .key(key)
}

fn is_picture(path: &std::path::Path) -> bool {
    let (kind, _) = gio::content_type_guess(Some(path), None);
    gio::content_type_is_mime_type(&kind, "image/*")
}
