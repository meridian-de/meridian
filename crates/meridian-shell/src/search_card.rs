//! Search and the apps: one card, centered between the bar and the dock.
//! Opened as Search it is only a field until something is typed, then
//! grows down over what that finds, one to a row: a sum, apps, open
//! windows, the pages of Settings and what the session can be asked to do.
//! Enter or a click opens the row chosen. Opened to browse the apps it is
//! as tall as three quarters of its width from the start, the apps in
//! sections under the field (`browse`), and typing shows the rows in their
//! place. Search comes by itself on Meridian's shortcut and from the bar,
//! holding the keyboard, and over the overview, which draws no text and so
//! hands it every key typed there, in order; what the compositor needs to
//! know of that, that there is text and that it has ended, it is told over
//! the control socket. The apps come on their own shortcut, from the dock
//! and by fingers up in the overview. Over a Mobile display it is a sheet
//! over the whole display instead, its field at the bottom (`sheet`).

pub(crate) mod browse;
mod sections;
mod sheet;

use meridian_i18n::{tr, tr_noop};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

use meridian_config::groups;
use meridian_desktop::DesktopEntry;
use meridian_pages::{Needs, Page};
use meridian_toolkit::{
    Align, Anchor, Axis, Component, Context, Font, Insets, KeyboardInteractivity, Keysym, Layer,
    LayerOptions, MenuItem, Output, Paint, Running, Sender, Side, Spring, Surface, View, Widget,
    WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion, column,
    empty, entry, icon, label, layer, lazy_grid, menu, menu_at, overlay, row, scroll,
    style::{Choices, Tier},
};

use self::{
    browse::Chosen,
    sections::{Section, Shelf},
};
use crate::{
    Shell,
    app_grid::Pull,
    apps::{self, AppChoice, Face},
    calculator, config,
    edge::Edge,
    search::{SESSION_ACTIONS, Searchable, Usage, find_apps, remember_started},
    session,
};

/// The app action meridian runs on its shortcut, and the bar on a click;
/// its name among the overlays too.
pub const ACTION: &str = "search";
const BROWSE: &str = "show-apps";
const PULL: &str = "search-pull";
const APPS_PULL: &str = "apps-pull";
const APPS: &str = "apps";
#[expect(clippy::cast_precision_loss, reason = "a few columns")]
const WIDTH: f32 = browse::COLUMNS as f32 * browse::TILE_WIDTH + 2.0 * browse::SIDES;
const TALL: f32 = 0.75;
const MARGIN: f32 = 24.0;
const POWER: f32 = 36.0;
const POWER_SYMBOL: f32 = 16.0;
const POWER_GAP: f32 = 4.0;
const MAX_APPS: usize = 10;
const MAX_WINDOWS: usize = 6;
const MAX_PAGES: usize = 5;
/// Of the card: how round it is; of its field, how tall, how far from its
/// sides, the gap after its symbol, and its font.
const RADIUS: f32 = 18.5;
const FIELD: f32 = 54.0;
const FIELD_SIDES: f32 = 20.0;
const FIELD_SPACING: f32 = 14.0;
const FIELD_FONT: Font = Font::BODY.size(14.3);
const FIELD_SYMBOL: f32 = 16.0;
const FIELD_SYMBOL_OPACITY: f32 = 0.7;
const LINE: f32 = 0.1;
const ROWS_PADDING: f32 = 8.0;
/// Of a row: how tall, and how far its content is from its sides. Its
/// corners bend over as far as the card's less the padding.
const ROW: f32 = 44.0;
const ROW_SIDES: f32 = 12.0;
const ROW_SPACING: f32 = 12.0;
/// How tall the list gets before it scrolls: eight rows and the room
/// around them.
const LIST_HEIGHT: f32 = 8.0 * ROW + 2.0 * ROWS_PADDING;
const ICON: f32 = 28.0;
const SYMBOL: f32 = 18.0;
/// The mark of an app that runs sandboxed, right after its name.
const SANDBOX_MARK: &str = "package-x-generic-symbolic";
const SANDBOX_MARK_SIZE: f32 = 12.0;
const SANDBOX_MARK_SPACING: f32 = 6.0;
const KIND_FONT: Font = Font::BODY.size(9.17);
const KIND_OPACITY: f32 = 0.7;
const NONE_OPACITY: f32 = 0.6;

enum Opens {
    App(DesktopEntry),
    Sum(String),
    Window(u32),
    Page(&'static str),
    Action(&'static str),
}

struct Hit {
    opens: Opens,
    title: String,
    kind: &'static str,
    icon: Face,
}

impl Hit {
    fn symbolic(&self) -> bool {
        matches!(
            self.opens,
            Opens::Sum(_) | Opens::Page(_) | Opens::Action(_)
        )
    }

    fn app(&self) -> Option<&DesktopEntry> {
        match &self.opens {
            Opens::App(app) => Some(app),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Closed,
    Alone,
    Overview,
}

#[derive(Default)]
struct Reports {
    queue: RefCell<VecDeque<&'static str>>,
    last: Cell<Option<&'static str>>,
    running: Cell<bool>,
}

impl Reports {
    fn tell(self: &Rc<Self>, word: &'static str) {
        if self.last.replace(Some(word)) == Some(word) {
            return;
        }
        self.queue.borrow_mut().push_back(word);
        if self.running.replace(true) {
            return;
        }
        // One after the other, so that they reach it in the order they were
        // made.
        let reports = Rc::clone(self);
        meridian_loop::spawn(async move {
            loop {
                let next = reports.queue.borrow_mut().pop_front();
                let Some(word) = next else {
                    break;
                };
                if let Err(error) = session::ask_meridian(&["overview-search", word]).await {
                    tracing::warn!("could not tell meridian {word}: {error}");
                }
            }
            reports.running.set(false);
        });
    }

    fn forget(&self) {
        self.last.set(None);
    }
}

type ShownListener = Box<dyn Fn(bool)>;

pub struct SearchCard {
    app: Running<Card>,
    shown_listener: Rc<RefCell<Option<ShownListener>>>,
}

impl SearchCard {
    /// Takes the app action `search`, and the compositor's for the
    /// overview: `overview-search-begin` with the name of the display,
    /// `overview-search-key` with each key, and `overview-search-end`.
    pub fn install(shell: &Rc<Shell>, application: &crate::actions::Actions) -> Rc<Self> {
        let outputs = shell.display.outputs();
        let shown_listener: Rc<RefCell<Option<ShownListener>>> = Rc::default();
        let told = Rc::clone(&shown_listener);
        let search = Rc::new(Self {
            shown_listener,
            app: Running::new(&shell.display, |sender| Card {
                sender,
                shell: Rc::clone(shell),
                application: application.clone(),
                apps: Vec::new(),
                stale: true,
                outputs,
                reports: Rc::default(),
                way: Way::Closed,
                output: None,
                shown: false,
                opened: 0,
                drawn: false,
                text: String::new(),
                hits: Rc::default(),
                listed: false,
                selected: 0,
                sight: 0,
                menu: None,
                pulled: false,
                browsing: false,
                shelves: Vec::new(),
                chip: None,
                tile: None,
                tile_menu: None,
                power: false,
                dock: None,
                over_dock: false,
                shown_listener: told,
            }),
        });
        let sender = search.app.sender();
        shell
            .apps
            .connect_changed(move || sender.send(Message::Stale));
        let sender = search.app.sender();
        shell
            .display
            .on_outputs(move |outputs| sender.send(Message::Outputs(outputs.to_vec())));
        search.take_actions(application);
        search
    }

    /// Runs `listener` as it opens to browse the apps, with whether the
    /// dock goes over it, and once it is gone, with false.
    pub fn connect_shown(&self, listener: impl Fn(bool) + 'static) {
        self.shown_listener.replace(Some(Box::new(listener)));
    }

    /// Opens it to browse the apps on the display named `output`, or the
    /// one the pointer is on; or closes it.
    pub fn browse(&self, output: Option<String>) {
        if self.app.with(|card| card.way == Way::Alone) {
            self.app.sender().send(Message::Close);
            return;
        }
        let sender = self.app.sender();
        match output {
            Some(output) => sender.send(Message::Browse(Some(output))),
            None => meridian_loop::spawn(async move {
                let connector = session::pointer_output().await.ok();
                sender.send(Message::Browse(connector));
            }),
        }
    }

    /// Closes it, opened by itself.
    pub fn close(&self) {
        if self.app.with(|card| card.way == Way::Alone) {
            self.app.sender().send(Message::Close);
        }
    }

    /// Keeps it clear of the dock along `edge`, whose plate reaches `depth`
    /// in from it.
    pub fn keep_clear_of_dock(&self, edge: Edge, depth: f32) {
        self.app.sender().send(Message::DockReaches(edge, depth));
    }

    fn take_actions(self: &Rc<Self>, application: &crate::actions::Actions) {
        let weak = Rc::downgrade(self);
        application.add(ACTION, None, move |_| {
            if let Some(search) = weak.upgrade() {
                search.toggle();
            }
        });
        let weak = Rc::downgrade(self);
        application.add(BROWSE, None, move |_| {
            if let Some(search) = weak.upgrade() {
                search.browse(None);
            }
        });
        let sender = self.app.sender();
        application.add(APPS_PULL, Some("s"), move |word| {
            let word = word.and_then(|word| String::try_from(word).ok());
            if let Some(pull) = word.as_deref().and_then(Pull::parse) {
                sender.send(Message::PullApps(pull));
            }
        });
        let sender = self.app.sender();
        application.add("overview-search-begin", Some("s"), move |output| {
            if let Some(output) = output.and_then(|output| String::try_from(output).ok()) {
                sender.send(Message::Begin(output));
            }
        });
        let sender = self.app.sender();
        application.add("overview-search-key", Some("s"), move |key| {
            if let Some(key) = key.and_then(|key| String::try_from(key).ok()) {
                sender.send(Message::Key(key));
            }
        });
        let sender = self.app.sender();
        application.add("overview-search-end", None, move |_| {
            sender.send(Message::End);
        });
        let sender = self.app.sender();
        application.add(PULL, Some("s"), move |word| {
            let word = word.and_then(|word| String::try_from(word).ok());
            if let Some(pull) = word.as_deref().and_then(Pull::parse) {
                sender.send(Message::Pull(pull));
            }
        });
    }

    fn toggle(&self) {
        match self.app.with(|card| (card.way, card.shown)) {
            (Way::Alone, _) => self.app.sender().send(Message::Close),
            (Way::Overview, true) => {}
            _ => {
                let sender = self.app.sender();
                meridian_loop::spawn(async move {
                    let connector = session::pointer_output().await.ok();
                    sender.send(Message::Open(connector));
                });
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Message {
    Open(Option<String>),
    Browse(Option<String>),
    Close,
    Begin(String),
    Key(String),
    End,
    Typed(String),
    Move(isize),
    Choose,
    Chose(usize),
    Menu(usize, f32, f32),
    AppChose(usize, AppChoice),
    MenuClosed,
    Drawn(u64),
    Stale,
    Outputs(Vec<Output>),
    Pull(Pull),
    NotSlid(Option<String>),
    PullApps(Pull),
    DockReaches(Edge, f32),
    Chip(Option<Section>),
    Step(Keysym),
    Start(String),
    TileMenu(String),
    TileMenuClosed,
    TileChose(String, AppChoice),
    Details(String),
    Power,
    PowerClosed,
    Session(&'static str),
}

struct Card {
    sender: Sender<Message>,
    shell: Rc<Shell>,
    application: crate::actions::Actions,
    apps: Vec<(String, DesktopEntry, Searchable)>,
    stale: bool,
    outputs: Vec<Output>,
    reports: Rc<Reports>,
    way: Way,
    output: Option<String>,
    shown: bool,
    opened: u64,
    drawn: bool,
    text: String,
    hits: Rc<Vec<Hit>>,
    /// The rows are on the card: something was typed since it showed.
    listed: bool,
    selected: usize,
    sight: u64,
    menu: Option<(usize, f32, f32)>,
    pulled: bool,
    browsing: bool,
    shelves: Vec<Shelf>,
    chip: Option<Section>,
    tile: Option<Chosen>,
    tile_menu: Option<String>,
    power: bool,
    dock: Option<(Edge, f32)>,
    over_dock: bool,
    shown_listener: Rc<RefCell<Option<ShownListener>>>,
}

struct Frame {
    width: f32,
    top: f32,
    height: f32,
    left: f32,
    right: f32,
    columns: usize,
    tile: f32,
}

impl Card {
    fn open(&mut self, output: Option<String>) {
        if self.shown {
            return;
        }
        let sender = self.sender.clone();
        self.shell
            .overlays
            .opening(ACTION, move || sender.send(Message::Close));
        self.way = Way::Alone;
        self.output = output;
        self.start_over();
        self.show();
        self.tell_dock();
    }

    fn browse(&mut self, output: Option<String>) {
        let mobile = self
            .outputs
            .iter()
            .find(|shown| output.as_ref().is_none_or(|name| *name == shown.name))
            .is_some_and(|shown| shown.mobile);
        if mobile {
            session::tell_meridian("home");
            return;
        }
        if self.way == Way::Overview {
            self.dismiss();
        }
        self.browsing = true;
        self.open(output);
    }

    fn closed(&mut self) {
        if self.way != Way::Alone {
            return;
        }
        self.shell.overlays.closed(ACTION);
        self.way = Way::Closed;
        self.vanish();
        self.tell_dock();
    }

    fn tell_dock(&mut self) {
        let over = self.way == Way::Alone && self.browsing && self.sheet_on().is_none();
        if std::mem::replace(&mut self.over_dock, over) == over {
            return;
        }
        if let Some(listener) = &*self.shown_listener.borrow() {
            listener(over);
        }
    }

    fn pulled_apps(&mut self, pull: Pull) {
        match pull {
            Pull::Open(output) => {
                if self.way != Way::Alone {
                    self.browse(Some(output));
                }
                self.pulled = true;
            }
            Pull::Kept => self.pulled = false,
            Pull::Shut => {
                self.pulled = false;
                self.closed();
            }
        }
    }

    fn begin(&mut self, output: String) {
        if self.way == Way::Alone {
            self.shell.overlays.closed(ACTION);
        }
        self.way = Way::Overview;
        self.output = Some(output);
        self.reports.forget();
        self.start_over();
        self.show();
    }

    fn dismiss(&mut self) {
        if self.way == Way::Overview {
            self.way = Way::Closed;
            self.vanish();
        }
    }

    fn start_over(&mut self) {
        if std::mem::take(&mut self.stale) {
            self.list_apps();
        }
        self.text.clear();
        self.chip = None;
        self.tile = None;
        self.tile_menu = None;
        self.power = false;
        self.find();
    }

    fn start_app(&mut self, id: &str) {
        self.tile_menu = None;
        if let Some(app) = self.app_by_id(id) {
            self.start(&app);
            self.done();
        }
    }

    fn app_by_id(&self, id: &str) -> Option<DesktopEntry> {
        self.apps
            .iter()
            .find(|(kept, _, _)| kept == id)
            .map(|(_, app, _)| app.clone())
    }

    fn tile_chose(&mut self, id: &str, choice: &AppChoice) {
        self.tile_menu = None;
        if let Some(app) = self.app_by_id(id) {
            self.app_did(&app, choice);
        }
    }

    fn show_details(&mut self, id: &str) {
        self.tile_menu = None;
        if let Some(app) = self.app_by_id(id) {
            apps::show_page(&app);
            self.done();
        }
    }

    fn session_action(&mut self, action: &str) {
        self.power = false;
        self.done();
        self.application.activate(action, None);
    }

    fn start(&self, app: &DesktopEntry) {
        if self.on_mobile() {
            apps::bring_up(&self.shell, app);
        } else {
            apps::launch(app, false);
        }
        remember_started(app);
    }

    fn show(&mut self) {
        if !self.shown {
            self.shown = true;
            self.opened += 1;
            self.drawn = false;
            self.listed = false;
            self.menu = None;
        }
    }

    fn vanish(&mut self) {
        self.shown = false;
        self.menu = None;
        self.tile_menu = None;
        self.power = false;
        self.browsing = false;
    }

    fn key(&mut self, key: &str) {
        if self.way != Way::Overview {
            return;
        }
        let emptied = !self.shown;
        match key {
            "Escape" if emptied => {
                // What the overview would do with it, had it not come here
                // as the text went.
                self.dismiss();
                session::tell_meridian("overview off");
            }
            "Escape" => {
                self.dismiss();
                self.reports.tell("ended");
            }
            _ if emptied && named(key) => {}
            "Return" => self.choose(self.selected),
            "Down" | "Tab" => self.move_by(1),
            "Up" | "ISO_Left_Tab" => self.move_by(-1),
            "BackSpace" => {
                let mut text = self.text.clone();
                text.pop();
                self.edit(text);
            }
            typed if typed.chars().count() == 1 => {
                let text = format!("{}{typed}", self.text);
                self.edit(text);
            }
            _ => {}
        }
    }

    fn edit(&mut self, text: String) {
        if text.is_empty() {
            self.typed(text);
            self.vanish();
            self.reports.tell("emptied");
        } else {
            self.show();
            self.typed(text);
            self.reports.tell("filled");
        }
    }

    fn typed(&mut self, text: String) {
        self.text = text;
        self.find();
        if !self.text.trim().is_empty() {
            self.listed = true;
        }
    }

    fn list_apps(&mut self) {
        let shown = apps::shown();
        self.shelves = sections::shelved(&shown);
        self.apps = shown
            .into_iter()
            .map(|app| {
                let searchable = Searchable::of(&app);
                (app.id().to_owned(), app, searchable)
            })
            .collect();
    }

    /// What the field's text finds, the first chosen; emptied, what it
    /// found stays to fold away. What the session can be asked to do comes
    /// last, so that Enter on a word half typed does not restart.
    fn find(&mut self) {
        let text = self.text.trim().to_lowercase();
        if text.is_empty() {
            return;
        }
        let mut hits = Vec::new();
        let finds = config::get::<groups::Search>();
        if finds.sums
            && let Some(value) = calculator::evaluate(&text)
        {
            let result = calculator::written(value);
            hits.push(Hit {
                title: format!("= {result}"),
                kind: tr_noop!("enter-copies-it"),
                icon: themed("accessories-calculator-symbolic"),
                opens: Opens::Sum(result),
            });
        }
        let found = find_apps(
            self.apps
                .iter()
                .map(|(id, _, searchable)| (id.as_str(), searchable)),
            &text,
            &Usage::read(),
        );
        hits.extend(
            found
                .into_iter()
                .take(MAX_APPS)
                .filter_map(|id| self.apps.iter().find(|(kept, _, _)| kept == id))
                .map(|(_, app, _)| Hit {
                    title: app.name(),
                    kind: tr_noop!("application"),
                    icon: apps::app_face(Some(app)),
                    opens: Opens::App(app.clone()),
                }),
        );
        if finds.open_windows {
            hits.extend(self.windows_found(&text));
        }
        if finds.settings_pages {
            hits.extend(
                meridian_pages::PAGES
                    .iter()
                    .filter(|page| self.lists(page) && page.matches(&text))
                    .take(MAX_PAGES)
                    .map(|page| Hit {
                        title: tr!(page.title),
                        kind: tr_noop!("settings-2"),
                        icon: themed(page.icon),
                        opens: Opens::Page(page.name),
                    }),
            );
        }
        hits.extend(
            SESSION_ACTIONS
                .iter()
                .filter(|action| action.matches(&text))
                .map(|action| Hit {
                    title: tr!(action.title),
                    kind: tr_noop!("action"),
                    icon: themed(action.icon),
                    opens: Opens::Action(action.name),
                }),
        );
        self.hits = Rc::new(hits);
        self.menu = None;
        self.select(0);
    }

    fn windows_found(&self, text: &str) -> Vec<Hit> {
        self.shell
            .wayland
            .windows()
            .into_iter()
            .filter(|window| {
                window.title.to_lowercase().contains(text)
                    || window.app_id.to_lowercase().contains(text)
            })
            .take(MAX_WINDOWS)
            .map(|window| {
                let app = self.shell.apps.for_app_id(&window.app_id);
                Hit {
                    icon: apps::app_face(app.as_ref()),
                    title: if window.title.is_empty() {
                        app.map_or(window.app_id, |app| app.name())
                    } else {
                        window.title
                    },
                    kind: tr_noop!("window"),
                    opens: Opens::Window(window.id),
                }
            })
            .collect()
    }

    fn finding(&self) -> bool {
        self.listed && !self.text.trim().is_empty()
    }

    fn select(&mut self, index: usize) {
        self.selected = index;
        self.sight += 1;
    }

    fn move_by(&mut self, by: isize) {
        let count = self.hits.len();
        if self.finding() && count > 0 {
            self.select(self.selected.saturating_add_signed(by).min(count - 1));
        }
    }

    fn choose(&mut self, index: usize) {
        if !self.finding() {
            if let Some(app) = self.chosen_app().filter(|_| self.browsing) {
                self.start(&app);
                self.done();
            }
            return;
        }
        let Some(hit) = self.hits.get(index) else {
            return;
        };
        match &hit.opens {
            Opens::App(app) => self.start(app),
            Opens::Sum(result) => self.shell.wayland.copy(result),
            Opens::Window(id) => self.shell.wayland.activate(*id),
            Opens::Page(page) => apps::open_settings_page(page),
            Opens::Action(action) => {
                self.application.activate(action, None);
            }
        }
        self.done();
    }

    fn app_chose(&mut self, index: usize, choice: &AppChoice) {
        self.menu = None;
        if let Some(app) = self.hits.get(index).and_then(Hit::app).cloned() {
            self.app_did(&app, choice);
        }
    }

    fn app_did(&mut self, app: &DesktopEntry, choice: &AppChoice) {
        let app = app.clone();
        let started = match choice {
            AppChoice::Pin(pinned) => {
                crate::mobile::dock_app(self.on_mobile(), app.id(), *pinned);
                false
            }
            AppChoice::NewWindow => {
                apps::launch(&app, true);
                true
            }
            AppChoice::Run(action) => {
                apps::run_action(&app, action);
                true
            }
        };
        if started {
            remember_started(&app);
            self.done();
        }
    }

    fn done(&mut self) {
        match self.way {
            Way::Alone => self.close(),
            Way::Overview => {
                self.dismiss();
                session::tell_meridian("overview off");
            }
            Way::Closed => {}
        }
    }

    fn on_mobile(&self) -> bool {
        self.display().is_some_and(|display| display.mobile)
    }

    fn lists(&self, page: &Page) -> bool {
        match page.needs() {
            Needs::Nothing => true,
            Needs::MobileDisplay => self.outputs.iter().any(|output| output.mobile),
            Needs::Modem => self.shell.modem.get(),
        }
    }

    fn display(&self) -> Option<&Output> {
        self.outputs
            .iter()
            .find(|output| Some(&output.name) == self.output.as_ref())
            .or_else(|| self.outputs.first())
    }

    fn field(&self, power: bool) -> View<Message> {
        let stepping = self.browsing && !self.finding();
        let mut parts: Vec<View<Message>> = vec![
            icon("system-search-symbolic", FIELD_SYMBOL)
                .opacity(FIELD_SYMBOL_OPACITY)
                .align(Align::Center, Align::Center)
                .into(),
            entry(&self.text)
                .font(FIELD_FONT)
                .placeholder(tr!("search"))
                .no_focus_ring()
                .autofocus()
                .on_input(|text| Message::Typed(text.clone()))
                .on_key(move |keystroke| {
                    if !keystroke.pressed {
                        return None;
                    }
                    match keystroke.keysym {
                        Keysym::Escape => Some(Message::Close),
                        key @ (Keysym::Left | Keysym::Right | Keysym::Up | Keysym::Down)
                            if stepping =>
                        {
                            Some(Message::Step(key))
                        }
                        Keysym::Down | Keysym::Tab => Some(Message::Move(1)),
                        Keysym::Up | Keysym::ISO_Left_Tab => Some(Message::Move(-1)),
                        Keysym::Return | Keysym::KP_Enter => Some(Message::Choose),
                        _ => None,
                    }
                })
                .expand_width()
                .align(Align::Fill, Align::Center)
                .into(),
        ];
        if power {
            parts.push(self.power_button());
        }
        let right = if power {
            (FIELD - POWER) / 2.0 - POWER_GAP
        } else {
            FIELD_SIDES
        };
        row(parts)
            .spacing(FIELD_SPACING)
            .min_size(0.0, FIELD)
            .margin(Insets {
                left: FIELD_SIDES,
                right,
                ..Insets::default()
            })
            .key("field")
            .into()
    }

    fn power_button(&self) -> View<Message> {
        let button = overlay![
            icon("system-shutdown-symbolic", POWER_SYMBOL).align(Align::Center, Align::Center)
        ]
        .min_size(POWER, POWER)
        .radius(POWER / 2.0)
        .flat_control()
        .focusable(false)
        .tooltip(tr!("power"))
        .on_press(Message::Power)
        .align(Align::Center, Align::Center);
        if !self.power {
            return button.into();
        }
        let item = |label: String, action| MenuItem::new(label, Message::Session(action));
        let sections = vec![
            vec![item(tr!("lock"), "lock"), item(tr!("sleep"), "suspend")],
            vec![item(tr!("log-out-3"), "log-out")],
            vec![
                item(tr!("restart-4"), "restart"),
                item(tr!("power-off-2"), "power-off"),
            ],
        ];
        let menu = menu(sections).on_key(|keystroke| {
            (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                .then_some(Message::PowerClosed)
        });
        button
            .popover(Side::Bottom, menu)
            .on_popover_dismissed(Message::PowerClosed)
            .into()
    }

    fn parts(&self, width: f32, grows_to: Option<f32>) -> Vec<View<Message>> {
        let mut parts = vec![self.field(grows_to.is_some())];
        if self.listed {
            let results = self.results(width, grows_to);
            // Emptied, or before the card is drawn, the rows fold away
            // into the field, as the card closes over them.
            let results = if self.drawn && self.finding() {
                results
            } else {
                results.visible_height(0.0)
            };
            if grows_to.is_some() {
                parts.push(results);
            } else {
                parts.insert(0, results);
            }
        }
        parts
    }

    fn card(&self, frame: &Frame) -> View<Message> {
        let inside = if self.browsing {
            self.browse_card(frame)
        } else {
            column(self.parts(frame.width, Some(LIST_HEIGHT))).into()
        };
        // Cut to the card inside it, which would cut off its own shadow.
        let inside = inside.radius(RADIUS).clip().animate(Spring::SWIFT);
        overlay![inside]
            .min_size(frame.width, 0.0)
            .radius(RADIUS)
            .part(Tier::Card)
            .animate(Spring::SWIFT)
            .into()
    }

    fn browse_card(&self, frame: &Frame) -> View<Message> {
        let line = || {
            empty()
                .min_size(0.0, 1.0)
                .background(Paint::Foreground(LINE))
        };
        let mut parts = vec![self.field(true)];
        if self.finding() {
            parts.push(self.results(frame.width, Some(f32::INFINITY)));
        } else {
            parts.push(self.chips());
            parts.push(line());
            parts.push(self.shelves_view(frame.columns, frame.tile));
        }
        column(parts)
            .min_size(frame.width, frame.height)
            .max_width(frame.width)
            .max_height(frame.height)
            .into()
    }

    /// Where the card goes on the display it is on: as wide as seven tiles
    /// where the display is as wide, and browsing three quarters as tall,
    /// centered in the room between the bar and the dock. Opened as Search
    /// its top is where it would be browsing, so that the field is in one
    /// place whichever way it opened.
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "sizes of displays and a few columns"
    )]
    fn frame(&self) -> Frame {
        let (width, height) = self.display().map_or((WIDTH, WIDTH), |output| {
            (output.width as f32, output.height as f32)
        });
        let (left, right, below) = match self.dock {
            Some((Edge::Left, depth)) => (depth, 0.0, 0.0),
            Some((Edge::Right, depth)) => (0.0, depth, 0.0),
            Some((_, depth)) => (0.0, 0.0, depth),
            None => (0.0, 0.0, 0.0),
        };
        let above = config::get::<groups::Panel>().height as f32;
        let across = (width - left - right - 2.0 * MARGIN).max(0.0);
        let card = WIDTH.min(across).max(0.0);
        let room = (height - above - below - 2.0 * MARGIN).max(FIELD);
        let tall = (card * TALL).round().clamp(FIELD, room);
        let columns = ((card - 2.0 * browse::SIDES) / browse::TILE_WIDTH)
            .floor()
            .clamp(1.0, browse::COLUMNS as f32);
        Frame {
            width: card,
            top: (above + MARGIN + (room - tall) / 2.0).floor(),
            height: tall,
            left,
            right,
            columns: columns as usize,
            tile: ((card - 2.0 * browse::SIDES) / columns).floor(),
        }
    }

    fn placed_card(&self, overview: bool) -> View<Message> {
        let frame = self.frame();
        let card = self.card(&frame);
        let card = if overview {
            card.input_region()
        } else {
            card.absorbs_presses()
        };
        card.align(Align::Center, Align::Start).margin(Insets {
            top: frame.top,
            left: frame.left,
            right: frame.right,
            ..Insets::default()
        })
    }

    fn results(&self, width: f32, grows_to: Option<f32>) -> View<Message> {
        let list: View<Message> = if self.hits.is_empty() {
            label(tr!("nothing-found"))
                .opacity(NONE_OPACITY)
                .min_size(0.0, ROW)
                .align(Align::Center, Align::Center)
                .into()
        } else {
            let (hits, selected) = (Rc::clone(&self.hits), self.selected);
            lazy_grid(
                1,
                hits.len(),
                (width - 2.0 * ROWS_PADDING, ROW),
                move |at| hit_row(&hits[at], at, at == selected),
            )
            .scroll_into_view(selected, selected, self.sight)
            .into()
        };
        let list = scroll(Axis::Down, overlay![list.margin(Insets::all(ROWS_PADDING))]);
        let line = empty()
            .min_size(0.0, 1.0)
            .background(Paint::Foreground(LINE));
        match grows_to {
            Some(most) => column![line, list.max_content_size(most)].into(),
            None => column![list.max_content_size(f32::INFINITY), line].into(),
        }
    }

    fn menu(&self) -> Option<View<Message>> {
        let (at, x, y) = self.menu?;
        let app = self.hits.get(at).and_then(Hit::app)?;
        let mobile = self.on_mobile();
        let pinned = Some(
            crate::mobile::docked(mobile)
                .iter()
                .any(|id| id == app.id()),
        );
        let sections = apps::app_menu_items(
            app,
            vec![MenuItem::new(tr!("open"), Message::Chose(at))],
            pinned,
            Vec::new(),
            move |choice| Message::AppChose(at, choice),
        );
        Some(menu_at((x, y), true, menu(sections), Message::MenuClosed))
    }
}

impl Component for Card {
    type Message = Message;

    fn choices(&self, session: Choices) -> Choices {
        session.for_shell()
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::Open(output) => {
                self.browsing = false;
                self.open_by_itself(output);
            }
            Message::Browse(output) => self.browse(output),
            Message::Close => self.close(),
            Message::Begin(output) => self.begin(output),
            Message::Key(key) => self.key(&key),
            Message::End => self.dismiss(),
            Message::Typed(text) => self.typed(text),
            Message::Move(by) => self.move_by(by),
            Message::Choose => self.choose(self.selected),
            Message::Chose(index) => self.choose(index),
            Message::Menu(index, x, y) => {
                self.select(index);
                self.menu = Some((index, x, y));
            }
            Message::AppChose(index, choice) => self.app_chose(index, &choice),
            Message::MenuClosed => self.menu = None,
            Message::Drawn(opened) => self.drawn |= opened == self.opened,
            Message::Stale => self.stale = true,
            Message::Outputs(outputs) => self.outputs = outputs,
            Message::Pull(pull) => self.pulled(pull),
            Message::NotSlid(output) => self.not_slid(output),
            Message::PullApps(pull) => self.pulled_apps(pull),
            Message::DockReaches(edge, depth) => self.dock = Some((edge, depth)),
            Message::Chip(chip) => self.choose_chip(chip),
            Message::Step(key) => self.step(key),
            Message::Start(id) => self.start_app(&id),
            Message::TileMenu(id) => {
                self.tile_menu = Some(id);
                self.power = false;
            }
            Message::TileMenuClosed => self.tile_menu = None,
            Message::TileChose(id, choice) => self.tile_chose(&id, &choice),
            Message::Details(id) => self.show_details(&id),
            Message::Power => {
                self.power = !self.power;
                self.tile_menu = None;
            }
            Message::PowerClosed => self.power = false,
            Message::Session(action) => self.session_action(action),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        if !self.shown {
            return Vec::new();
        }
        let overview = self.way == Way::Overview;
        let sheet = self.sheet_on();
        let mut layers = vec![match sheet {
            Some(_) => self.sheet().absorbs_presses(),
            None => self.placed_card(overview),
        }];
        layers.extend(self.menu());
        let root = overlay(layers);
        let root = if overview {
            root
        } else {
            root.on_press(Message::Close)
        };
        let surface = layer(
            ACTION,
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
                exclusive_zone: -1,
                keyboard: if overview {
                    KeyboardInteractivity::None
                } else {
                    KeyboardInteractivity::Exclusive
                },
                output: self.output.clone(),
                namespace: if self.browsing && sheet.is_none() {
                    APPS
                } else {
                    ACTION
                }
                .to_owned(),
                passive: overview,
                ..LayerOptions::default()
            },
            root,
        )
        .on_shown(Message::Drawn(self.opened));
        // Opened again as it fades out, a card is there at once in place of
        // the going one. A sheet has slid out of sight as it goes.
        vec![if sheet.is_some() {
            surface
        } else {
            surface.fading_out(Spring::SWIFT)
        }]
    }
}

fn named(key: &str) -> bool {
    key.chars().count() > 1
}

fn themed(name: &str) -> Face {
    Face::Named(name.to_owned())
}

fn hit_row(hit: &Hit, at: usize, chosen: bool) -> View<Message> {
    let size = if hit.symbolic() { SYMBOL } else { ICON };
    let mut named: Vec<View<_>> = vec![
        label(hit.title.clone())
            .ellipsize()
            .align(Align::Start, Align::Center)
            .into(),
    ];
    if hit.app().is_some_and(apps::sandboxed) {
        named.push(
            icon(SANDBOX_MARK, SANDBOX_MARK_SIZE)
                .opacity(KIND_OPACITY)
                .align(Align::Center, Align::Center)
                .into(),
        );
    }
    let content = row![
        overlay![hit.icon.view(size).align(Align::Center, Align::Center)].min_size(ICON, 0.0),
        row(named).spacing(SANDBOX_MARK_SPACING).expand_width(),
        label(tr!(hit.kind))
            .font(KIND_FONT)
            .opacity(KIND_OPACITY)
            .align(Align::End, Align::Center),
    ]
    .spacing(ROW_SPACING)
    .margin(Insets {
        left: ROW_SIDES,
        right: ROW_SIDES,
        ..Insets::default()
    });
    let row = overlay![content]
        .radius_within(RADIUS, ROWS_PADDING)
        .list_item(chosen)
        .on_press(Message::Chose(at));
    if hit.app().is_some() {
        row.on_secondary_press(move |x, y| Message::Menu(at, x, y))
            .into()
    } else {
        row.into()
    }
}
