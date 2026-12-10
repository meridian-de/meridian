//! A program applet drawn by Meridian's toolkit: the menu and the card the
//! program describes, in the shell's own look, and what is done with them
//! told to the program.

use meridian_locale::tr;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use meridian_toolkit::{
    Align, Display, Font, Insets, IntoView, KeptPicture, MenuItem, Paint, Segment, Sender, Timer,
    Trace, View, Widget, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, column, empty,
    fitted, icon, label, menu, overlay, paint, path, picture, progress, row, slider, spinner,
    style::{DIM, Tier},
    submenu,
    surface::WidgetMaterial,
    switch,
};
use serde_json::{Value, json};

use super::{Level, Program};
use crate::graph;

/// Around what an applet's card holds, inside the card, and how wide it is
/// at least.
const CARD_PADDING: f32 = 12.0;
const CARD_LEAST: f32 = 260.0;
const CARD_SPACING: f32 = 8.0;
const BUTTONS_SPACING: f32 = 8.0;
const LIST_SPACING: f32 = 2.0;
const ROW_SPACING: f32 = 12.0;
const ROW_ICON: f32 = 16.0;
const HEADING_ROW_ICON: f32 = 32.0;
/// A value at the end of a row, its figures as wide as each other so that
/// those of rows one under another line up.
const VALUE_FONT: Font = Font::HEADING.tabular();
const GRAPH_HEIGHT: f32 = 40.0;
const GUIDE_WIDTH: f32 = 1.0;
const GUIDE_OPACITY: f32 = 0.4;
const TITLE_BUTTON: f32 = 28.0;
const TITLE_BUTTON_ICON: f32 = 16.0;
const BUTTON: f32 = 34.0;
const BUTTON_PADDING: Insets = Insets {
    top: 5.0,
    right: 17.0,
    bottom: 5.0,
    left: 17.0,
};
const ITEM_PADDING: Insets = Insets {
    top: 6.0,
    right: 10.0,
    bottom: 6.0,
    left: 10.0,
};
const ITEM_RADIUS: f32 = 10.0;
const LINE: f32 = 0.15;
const GAUGE_TRACK: f32 = 0.25;
/// Hold duration after releasing a slider before showing incoming values
/// from the program, which can lag behind.
const SLID_KEPT: Duration = Duration::from_millis(500);

const RESTART: &str = "restart";

/// What a program applet hears.
#[derive(Debug, Clone)]
pub enum Event {
    /// What the program shows changed.
    Changed,
    /// A picture on the card was read, or could not be.
    Read,
    Menu(Picked),
    /// What is done on the card, to the part of an id.
    Switched(String, bool),
    Slid(String, f64, bool),
    Pressed(String),
    Picked(String, String),
    /// A button or an item the shell opens something for pressed.
    Open(Opened),
    /// A slider let go of a while ago shows what the program tells.
    Settled,
    /// The wheel turned over it, by whole notches rightward and down.
    Scrolled(f32, f32),
    /// A notification it posted was clicked: its card is to open, or its
    /// menu, as a press would.
    Show,
}

/// What is done with a menu described as a program describes its own.
#[derive(Debug, Clone)]
pub enum Picked {
    /// The submenu shown in the menu's place, by where each item opening
    /// one on the way to it is in its menu; none for the menu itself.
    Submenu(Vec<usize>),
    /// The item of an id chosen, a check item turned on or off.
    Chose(String, Option<bool>),
    /// An item the shell opens something for chosen.
    Open(Opened),
}

/// What the shell opens for a button or an item, in place of telling the
/// program it was pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    Uri(String),
    /// Settings, at the applet's own.
    Settings,
}

impl Opened {
    fn of(described: &Value) -> Option<Self> {
        if text(described, "action") == "settings" {
            return Some(Self::Settings);
        }
        described
            .get("uri")
            .and_then(Value::as_str)
            .map(|uri| Self::Uri(uri.to_owned()))
    }
}

/// What a program applet opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Popup {
    Card,
    Menu,
}

struct Slid {
    value: f64,
    held: bool,
    at: Instant,
}

/// A program applet as a component shows it, for one whose messages wrap
/// its events.
pub struct Applet<M> {
    program: Rc<Program>,
    display: Display,
    sender: Sender<M>,
    wrap: Rc<dyn Fn(Event) -> M>,
    open: Option<Popup>,
    submenu: Vec<usize>,
    sliding: HashMap<String, Slid>,
    settling: Option<Timer>,
    pictures: HashMap<PathBuf, KeptPicture>,
}

impl<M: Clone + 'static> Applet<M> {
    pub fn new(
        program: Rc<Program>,
        display: &Display,
        sender: &Sender<M>,
        wrap: impl Fn(Event) -> M + 'static,
    ) -> Self {
        let wrap: Rc<dyn Fn(Event) -> M> = Rc::new(wrap);
        let (told, changed) = (sender.clone(), Rc::clone(&wrap));
        program.connect_changed(move || told.send(changed(Event::Changed)));
        let (told, shown) = (sender.clone(), Rc::clone(&wrap));
        program.connect_opening(move || told.send(shown(Event::Show)));
        let mut applet = Self {
            program,
            display: display.clone(),
            sender: sender.clone(),
            wrap,
            open: None,
            submenu: Vec::new(),
            sliding: HashMap::new(),
            settling: None,
            pictures: HashMap::new(),
        };
        applet.keep_pictures();
        applet
    }

    pub fn program(&self) -> &Rc<Program> {
        &self.program
    }

    /// A press of `button` on it, 1 the primary, 2 the middle, 3 the
    /// secondary: what it opens, or none when the program was told of it.
    pub fn press(&self, button: u32) -> Option<Popup> {
        let (card, menu) = {
            let state = self.program.state();
            let broken = state.broken.is_some();
            (
                state.card.is_some() && !broken,
                broken || !state.menu.is_empty(),
            )
        };
        match button {
            1 if card => Some(Popup::Card),
            1 | 3 if menu => Some(Popup::Menu),
            _ => {
                self.program
                    .send(&json!({"event": "click", "button": button}));
                None
            }
        }
    }

    /// `popup` opened; the program follows its card.
    pub fn opened(&mut self, popup: Popup) {
        self.open = Some(popup);
        self.submenu.clear();
        if popup == Popup::Card {
            self.program.card_shown(true);
        }
    }

    pub fn closed(&mut self) {
        if self.open.take() == Some(Popup::Card) {
            self.program.card_shown(false);
        }
        self.submenu.clear();
        self.sliding.clear();
        self.settling = None;
    }

    /// Takes in `event`: false when what is open has nothing left to show,
    /// or an item chosen from the menu closes it.
    pub fn update(&mut self, event: Event) -> bool {
        match event {
            Event::Changed => self.keep_pictures(),
            Event::Read | Event::Settled => {
                self.sliding
                    .retain(|_, slid| slid.held || slid.at.elapsed() < SLID_KEPT);
            }
            Event::Menu(Picked::Submenu(path)) => self.submenu = path,
            Event::Menu(Picked::Chose(id, _)) if self.program.state().broken.is_some() => {
                if id == RESTART {
                    self.program.restart();
                }
                return false;
            }
            Event::Menu(Picked::Chose(id, checked)) => {
                let mut told = json!({"event": "menu", "id": id});
                if let Some(checked) = checked {
                    told["checked"] = json!(checked);
                }
                self.program.send(&told);
                return false;
            }
            Event::Switched(id, active) => self.tell_card(&id, json!({"active": active})),
            Event::Slid(id, value, held) => self.slid(id, value, held),
            Event::Pressed(id) => self.tell_card(&id, json!({})),
            Event::Picked(id, item) => self.tell_card(&id, json!({"item": item})),
            Event::Open(opened) | Event::Menu(Picked::Open(opened)) => {
                match opened {
                    Opened::Uri(uri) => crate::apps::open_uri(&uri),
                    Opened::Settings => crate::apps::open_applet_settings(
                        self.program.place(),
                        self.program.instance(),
                    ),
                }
                return false;
            }
            Event::Scrolled(dx, dy) => {
                self.program
                    .send(&json!({"event": "scroll", "dx": dx, "dy": dy}));
            }
            // The bar or the dock showing it opens what a press would.
            Event::Show => {}
        }
        let state = self.program.state();
        match self.open {
            Some(Popup::Card) => state.card.is_some() && state.broken.is_none(),
            Some(Popup::Menu) => state.broken.is_some() || !state.menu.is_empty(),
            None => true,
        }
    }

    /// What is open, on its card.
    pub fn popup(&self) -> Option<View<M>> {
        match self.open? {
            Popup::Card => Some(applet_card(self.card()?)),
            Popup::Menu => {
                let wrap = Rc::clone(&self.wrap);
                let state = self.program.state();
                // While broken, what went wrong and a way to start it again,
                // the items it described going nowhere.
                let broken = state.broken.as_ref().map(|error| {
                    let said = if error.is_empty() {
                        tr!("it-stopped-working")
                    } else {
                        error.clone()
                    };
                    vec![
                        json!({"label": said, "enabled": false}),
                        json!({"separator": true}),
                        json!({"id": RESTART, "label": tr!("restart")}),
                    ]
                });
                Some(described_menu(
                    broken.as_deref().unwrap_or(&state.menu),
                    &self.submenu,
                    None,
                    &move |picked| wrap(Event::Menu(picked)),
                ))
            }
        }
    }

    fn tell_card(&self, id: &str, mut told: Value) {
        told["event"] = json!("card");
        told["id"] = json!(id);
        self.program.send(&told);
    }

    fn slid(&mut self, id: String, value: f64, held: bool) {
        let moved = self
            .sliding
            .get(&id)
            .is_none_or(|slid| (slid.value - value).abs() > f64::EPSILON);
        if moved {
            self.tell_card(&id, json!({"value": value}));
        }
        if !held {
            self.settling = Some(self.sender.after(SLID_KEPT, (self.wrap)(Event::Settled)));
        }
        self.sliding.insert(
            id,
            Slid {
                value,
                held,
                at: Instant::now(),
            },
        );
    }

    fn keep_pictures(&mut self) {
        let paths: Vec<PathBuf> = self
            .program
            .state()
            .card
            .iter()
            .flat_map(parts)
            .filter(|part| text(part, "type") == "image")
            .map(|part| PathBuf::from(text(part, "path")))
            .filter(|path| path.is_absolute())
            .collect();
        self.pictures.retain(|path, _| paths.contains(path));
        for path in paths {
            if self.pictures.contains_key(&path) {
                continue;
            }
            let (sender, wrap) = (self.sender.clone(), Rc::clone(&self.wrap));
            let kept = self
                .display
                .read_picture(&path, move |_| sender.send(wrap(Event::Read)));
            self.pictures.insert(path, kept);
        }
    }

    fn card(&self) -> Option<View<M>> {
        let state = self.program.state();
        let card = state.card.as_ref()?;
        let mut shown: Vec<View<_>> = Vec::new();
        let title = card.get("title").and_then(Value::as_str);
        let busy = card.get("busy").and_then(Value::as_bool) == Some(true);
        let buttons = card
            .get("title_buttons")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        if busy || !buttons.is_empty() {
            let mut heading: Vec<View<_>> = vec![
                label(title.unwrap_or_default())
                    .font(Font::HEADING)
                    .expand_width()
                    .align(Align::Start, Align::Center)
                    .into(),
            ];
            if busy {
                heading.push(spinner().align(Align::Center, Align::Center));
            }
            heading.extend(buttons.iter().map(|button| self.title_button(button)));
            shown.push(row(heading).spacing(BUTTONS_SPACING).key("title").into());
        } else if let Some(title) = title {
            shown.push(
                label(title)
                    .font(Font::HEADING)
                    .align(Align::Start, Align::Center)
                    .key("title")
                    .into(),
            );
        }
        for (at, part) in parts(card).enumerate() {
            if let Some(mut part_shown) = self.part(part) {
                if let Some(tip) = part.get("tooltip").and_then(Value::as_str) {
                    part_shown = part_shown.tooltip(tip);
                }
                if let Some(alt) = part.get("alt").and_then(Value::as_str) {
                    part_shown = part_shown.accessible_name(alt);
                }
                shown.push(part_shown.key((at, text(part, "type"), text(part, "id"))));
            }
        }
        Some(
            column(shown)
                .spacing(CARD_SPACING)
                .min_size(CARD_LEAST, 0.0)
                .into(),
        )
    }

    fn part(&self, part: &Value) -> Option<View<M>> {
        let id = text(part, "id").to_owned();
        Some(match text(part, "type") {
            "row" => self.row(part),
            "slider" => self.slider(part)?,
            "progress" => progress(
                level(part).map_or(paint::ACCENT, Level::fill),
                number(part, "value", 0.0) as f32,
            ),
            "graph" => graph_of(part),
            "image" => self.image(Path::new(text(part, "path"))),
            "buttons" => row(part
                .get("buttons")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|described| {
                    let pressed =
                        self.pressed(described, Event::Pressed(text(described, "id").to_owned()));
                    button(text(described, "label"), pressed)
                }))
            .spacing(BUTTONS_SPACING)
            .homogeneous()
            .into(),
            "separator" => empty()
                .min_size(0.0, 1.0)
                .background(Paint::Foreground(LINE)),
            "list" => column(
                part.get("items")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|item| {
                        let picked = self
                            .pressed(item, Event::Picked(id.clone(), text(item, "id").to_owned()));
                        overlay![
                            words(text(item, "title"), Font::BODY, text(item, "subtitle"))
                                .margin(ITEM_PADDING),
                        ]
                        .radius(ITEM_RADIUS)
                        .flat_control()
                        .on_press(picked)
                    }),
            )
            .spacing(LIST_SPACING)
            .into(),
            kind if kind == "label" || part.get("text").is_some() => {
                let mut shown = label(text(part, "text"))
                    .wrap()
                    .align(Align::Start, Align::Center);
                if let Some(level) = level(part) {
                    shown = shown.foreground(level.text());
                }
                match text(part, "style") {
                    "title" => shown.font(Font::HEADING).into(),
                    "dim" => shown.opacity(DIM).into(),
                    _ => shown.into(),
                }
            }
            _ => return None,
        })
    }

    fn row(&self, part: &Value) -> View<M> {
        let id = text(part, "id");
        let heading = part.get("heading").and_then(Value::as_bool) == Some(true);
        let (icon_size, title_font) = if heading {
            (HEADING_ROW_ICON, Font::HEADING)
        } else {
            (ROW_ICON, Font::BODY)
        };
        let mut shown = Vec::new();
        match text(part, "icon") {
            "" => {}
            path if path.starts_with('/') => {
                shown.push(
                    picture(path)
                        .min_size(icon_size, icon_size)
                        .align(Align::Center, Align::Center),
                );
            }
            name => shown.push(
                icon(name, icon_size)
                    .align(Align::Center, Align::Center)
                    .into(),
            ),
        }
        shown.push(words(text(part, "title"), title_font, text(part, "subtitle")).expand_width());
        if let Some(value) = part.get("value").and_then(Value::as_str) {
            let mut value = label(value)
                .font(VALUE_FONT)
                .align(Align::End, Align::Center);
            if let Some(level) = level(part) {
                value = value.foreground(level.text());
            }
            shown.push(value.into());
        }
        if let Some(active) = part.get("switch").and_then(Value::as_bool) {
            shown.push(
                switch(active).on_press((self.wrap)(Event::Switched(id.to_owned(), !active))),
            );
        } else if let Some(words) = part.get("button").and_then(Value::as_str) {
            shown.push(
                button(words, self.pressed(part, Event::Pressed(id.to_owned())))
                    .align(Align::End, Align::Center),
            );
        }
        row(shown).spacing(ROW_SPACING).into()
    }

    fn slider(&self, part: &Value) -> Option<View<M>> {
        let id = text(part, "id").to_owned();
        let spec = SliderSpec::parse(part, self.sliding.get(&id).map(|slid| slid.value))?;
        let wrap = Rc::clone(&self.wrap);
        Some(slider(spec.share, move |share, held| {
            wrap(Event::Slid(id.clone(), spec.value_at(share), held))
        }))
    }

    fn image(&self, path: &Path) -> View<M> {
        let Some((width, height)) = self.display.picture_size(path) else {
            return empty();
        };
        let shown = (width as f32).min(CARD_LEAST);
        let tall = shown * height as f32 / (width as f32).max(1.0);
        picture(path)
            .min_size(shown, tall)
            .align(Align::Center, Align::Center)
    }

    fn title_button(&self, button: &Value) -> View<M> {
        let shown = overlay![
            icon(text(button, "icon"), TITLE_BUTTON_ICON).align(Align::Center, Align::Center)
        ]
        .min_size(TITLE_BUTTON, TITLE_BUTTON)
        .radius(meridian_toolkit::style::control_radius(TITLE_BUTTON))
        .flat_control()
        .align(Align::Center, Align::Center)
        .on_press(self.pressed(button, Event::Pressed(text(button, "id").to_owned())));
        match button.get("tooltip").and_then(Value::as_str) {
            Some(tip) => shown.tooltip(tip).into(),
            None => shown.into(),
        }
    }

    fn pressed(&self, described: &Value, told: Event) -> M {
        (self.wrap)(Opened::of(described).map_or(told, Event::Open))
    }
}

/// The menu `items` describe, or the submenu at `shown` in its place, what
/// is done with them told as `picked` makes it; at most `max_width` wide
/// when given.
pub fn described_menu<M: Clone + 'static>(
    items: &[Value],
    shown: &[usize],
    max_width: Option<f32>,
    picked: &dyn Fn(Picked) -> M,
) -> View<M> {
    let mut items = items;
    let mut title = None;
    let mut path = Vec::new();
    for &at in shown {
        let Some(inner) = items
            .get(at)
            .and_then(|item| item.get("submenu"))
            .and_then(Value::as_array)
        else {
            break;
        };
        title = Some(text(&items[at], "label").to_owned());
        items = inner;
        path.push(at);
    }
    let mut sections = described_sections(items, &path, picked);
    if let Some(width) = max_width {
        sections = fitted(width, sections);
    }
    let shown = match title {
        Some(title) => {
            let back = picked(Picked::Submenu(path[..path.len() - 1].to_vec()));
            submenu(title, back, sections)
        }
        None => menu(sections),
    };
    match max_width {
        Some(width) => shown.max_width(width),
        None => shown,
    }
}

fn described_sections<M>(
    items: &[Value],
    path: &[usize],
    picked: &dyn Fn(Picked) -> M,
) -> Vec<Vec<MenuItem<M>>> {
    let mut sections = vec![Vec::new()];
    for (at, item) in items.iter().enumerate() {
        if item.get("separator").and_then(Value::as_bool) == Some(true) {
            sections.push(Vec::new());
            continue;
        }
        let label = text(item, "label");
        let entry = if item.get("submenu").is_some_and(Value::is_array) {
            let mut inner = path.to_vec();
            inner.push(at);
            MenuItem::new(label, picked(Picked::Submenu(inner))).opens_submenu()
        } else if let Some(opened) = Opened::of(item) {
            MenuItem::new(label, picked(Picked::Open(opened)))
        } else {
            let id = text(item, "id").to_owned();
            match item.get("checked").and_then(Value::as_bool) {
                Some(checked) => {
                    MenuItem::new(label, picked(Picked::Chose(id, Some(!checked)))).checked(checked)
                }
                None => MenuItem::new(label, picked(Picked::Chose(id, None))),
            }
        };
        let sensitive = item.get("enabled").and_then(Value::as_bool) != Some(false);
        if let Some(section) = sections.last_mut() {
            section.push(entry.enabled(sensitive));
        }
    }
    sections
}

/// `content` on a card as an applet's card is, from a bar or a dock, shaped
/// as the Control Center's.
pub fn applet_card<M: 'static>(content: impl IntoView<M>) -> View<M> {
    overlay![content.into().margin(Insets::all(CARD_PADDING))]
        .radius(crate::bar::control_center::CARD_RADIUS)
        .part(Tier::Menu)
        .into()
}

/// The meter a program draws under its icon, `width` across: how full in
/// the signal it names, else in the color of the text, over a dim track.
pub fn gauge<M: 'static>(gauge: super::Gauge, width: f32, height: f32) -> View<M> {
    let paint = gauge.level.map_or(Paint::Foreground(1.0), Level::text);
    let bar = |share: f32| {
        empty()
            .min_size(width * share, height)
            .radius(meridian_toolkit::style::control_radius(height))
    };
    overlay![
        bar(1.0).background(Paint::Foreground(GAUGE_TRACK)),
        bar(gauge.share)
            .background(paint)
            .align(Align::Start, Align::Center),
    ]
    .min_size(width, height)
    .into()
}

fn button<M: 'static>(words: &str, pressed: M) -> View<M> {
    overlay![
        label(words)
            .font(Font::HEADING)
            .ellipsize()
            .align(Align::Center, Align::Center)
            .margin(BUTTON_PADDING)
    ]
    .min_size(0.0, BUTTON)
    .radius(meridian_toolkit::style::control_radius(BUTTON))
    .control(true)
    .on_press(pressed)
    .into()
}

fn graph_of<M: 'static>(part: &Value) -> View<M> {
    let values: Vec<f64> = part
        .get("values")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .collect();
    let ceiling = part
        .get("max")
        .and_then(Value::as_f64)
        .filter(|most| *most > 0.0)
        .or_else(|| Some(values.iter().copied().fold(0.0, f64::max)).filter(|most| *most > 0.0))
        .unwrap_or(1.0);
    let color = level(part).map_or(paint::ACCENT_TEXT, Level::text);
    let shown = graph::view(&values, ceiling, values.len(), GRAPH_HEIGHT, color);
    let Some(guide) = part
        .get("guide")
        .and_then(Value::as_f64)
        .filter(|guide| (0.0..=ceiling).contains(guide))
    else {
        return shown;
    };
    let across = 1.0 - (guide / ceiling) as f32;
    overlay![
        shown,
        path(
            vec![Segment::Move(0.0, across), Segment::Line(1.0, across)],
            Trace::Line(GUIDE_WIDTH, Paint::Foreground(GUIDE_OPACITY)),
        ),
    ]
    .into()
}

fn level(part: &Value) -> Option<Level> {
    Level::of(part.get("level"))
}

fn words<M>(title: &str, font: Font, subtitle: &str) -> View<M> {
    let mut lines = vec![
        label(title)
            .font(font)
            .wrap()
            .align(Align::Start, Align::Center),
    ];
    if !subtitle.is_empty() {
        lines.push(
            label(subtitle)
                .font(Font::SMALL)
                .wrap()
                .opacity(DIM)
                .align(Align::Start, Align::Center),
        );
    }
    column(lines).align(Align::Fill, Align::Center).into()
}

fn parts(card: &Value) -> impl Iterator<Item = &Value> {
    card.get("widgets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn text<'a>(part: &'a Value, key: &str) -> &'a str {
    part.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn number(part: &Value, key: &str, fallback: f64) -> f64 {
    part.get(key).and_then(Value::as_f64).unwrap_or(fallback)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct SliderSpec {
    least: f64,
    most: f64,
    span: f64,
    step: f64,
    share: f32,
}

impl SliderSpec {
    fn parse(part: &Value, sliding: Option<f64>) -> Option<Self> {
        let least = number(part, "min", 0.0);
        let most = number(part, "max", 1.0);
        let step = number(part, "step", 0.01);
        let span = most - least;
        let value = sliding.unwrap_or_else(|| number(part, "value", 0.0));
        if !(least.is_finite()
            && most.is_finite()
            && span.is_finite()
            && least < most
            && step.is_finite()
            && step >= 0.0
            && value.is_finite())
        {
            return None;
        }
        let share = ((value - least) / span).clamp(0.0, 1.0) as f32;
        Some(Self {
            least,
            most,
            span,
            step,
            share,
        })
    }

    fn value_at(self, share: f32) -> f64 {
        let share = if share.is_finite() {
            f64::from(share).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let raw = self.least + share * self.span;
        let value = if self.step > 0.0 {
            self.least + ((raw - self.least) / self.step).round() * self.step
        } else {
            raw
        };
        if value.is_finite() {
            value.clamp(self.least, self.most)
        } else {
            raw.clamp(self.least, self.most)
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::SliderSpec;

    #[test]
    fn slider_spec_drops_inverted_empty_negative_step_or_non_finite_ranges() {
        for invalid in [
            json!({"type": "slider", "id": "x", "min": 2}),
            json!({"type": "slider", "id": "x", "min": 1, "max": 1}),
            json!({"type": "slider", "id": "x", "min": 0, "max": 1, "step": -0.1}),
            json!({"type": "slider", "id": "x", "min": -1e308, "max": 1e308}),
        ] {
            assert!(
                SliderSpec::parse(&invalid, None).is_none(),
                "should drop {invalid}"
            );
        }
        let valid = json!({"type": "slider", "id": "x", "min": 0, "max": 1});
        assert!(SliderSpec::parse(&valid, Some(f64::NAN)).is_none());
        assert!(SliderSpec::parse(&valid, Some(f64::INFINITY)).is_none());
    }

    #[test]
    fn slider_spec_quantizes_and_clamps_valid_ranges() {
        let part = json!({
            "type": "slider",
            "id": "vol",
            "min": 10.0,
            "max": 20.0,
            "step": 2.5,
            "value": 15.0
        });
        let spec = SliderSpec::parse(&part, None).expect("valid slider");
        assert!((spec.share - 0.5).abs() < 1e-6);
        assert!((spec.value_at(0.3) - 12.5).abs() < 1e-6);
        assert!((spec.value_at(1.5) - 20.0).abs() < 1e-6);
        assert!((spec.value_at(f32::NAN) - 10.0).abs() < 1e-6);

        let continuous = json!({"type": "slider", "id": "c", "step": 0.0, "value": 5.0});
        let spec = SliderSpec::parse(&continuous, None).expect("continuous slider");
        assert!((spec.share - 1.0).abs() < 1e-6);
        assert!((spec.value_at(0.25) - 0.25).abs() < 1e-6);
    }
}
