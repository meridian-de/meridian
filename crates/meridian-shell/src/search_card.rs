//! Search: a card a fifth of the way down the display, only a field until
//! something is typed, then growing down over what that finds, one to a
//! row: a sum, apps, open windows, the pages of Settings and what the
//! session can be asked to do. Enter or a click opens the row chosen. It
//! comes by itself on Meridian's shortcut and from the bar, holding the
//! keyboard, and over the overview, which draws no text and so hands it
//! every key typed there, in order; what the compositor needs to know of
//! that, that there is text and that it has ended, it is told over the
//! control socket. Over a Mobile display it is a sheet over the whole
//! display instead, its field at the bottom (`sheet`).

mod sheet;

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_noop};
use meridian_pages::{Needs, Page};
use meridian_toolkit::{
    Align, Anchor, App, Axis, Component, Context, Font, Insets, KeyboardInteractivity, Keysym,
    Layer, LayerOptions, MenuItem, Output, Paint, Sender, Spring, Surface, View, Widget,
    WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion, column, empty, entry,
    icon, label, layer, lazy_grid, menu, menu_at, overlay, row, scroll,
    style::{Choices, Tier},
};

use crate::{
    Shell,
    app_grid::Pull,
    apps::{self, AppChoice},
    calculator, motion,
    search::{SESSION_ACTIONS, Searchable, Usage, find_apps, finds, remember_started, suggested},
    session,
};

/// The app action meridian runs on its shortcut, and the bar on a click;
/// its name among the overlays too.
pub const ACTION: &str = "search";
const PULL: &str = "search-pull";
const WIDTH: f32 = 680.0;
const TOP: f32 = 0.22;
const MAX_APPS: usize = 10;
const MAX_WINDOWS: usize = 6;
const MAX_PAGES: usize = 5;
/// Of the card: how round it is; of its field, how tall, how far from its
/// sides, the gap after its symbol, and its font.
const RADIUS: f32 = 28.0;
const FIELD: f32 = 54.0;
const FIELD_SIDES: f32 = 20.0;
const FIELD_SPACING: f32 = 14.0;
const FIELD_FONT: Font = Font::BODY.size(14.3);
const FIELD_SYMBOL: f32 = 16.0;
const FIELD_SYMBOL_OPACITY: f32 = 0.7;
const LINE: f32 = 0.1;
const ROWS_PADDING: f32 = 8.0;
const ROW: f32 = 44.0;
const ROW_RADIUS: f32 = 20.0;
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
    App(gio_unix::DesktopAppInfo),
    Sum(String),
    Window(u32),
    Page(&'static str),
    Action(&'static str),
}

struct Hit {
    opens: Opens,
    title: String,
    kind: &'static str,
    icon: gio::Icon,
}

impl Hit {
    fn symbolic(&self) -> bool {
        matches!(
            self.opens,
            Opens::Sum(_) | Opens::Page(_) | Opens::Action(_)
        )
    }

    fn app(&self) -> Option<&gio_unix::DesktopAppInfo> {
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
        glib::spawn_future_local(async move {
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

pub struct SearchCard {
    app: App<Card>,
}

impl SearchCard {
    /// Takes the app action `search`, and the compositor's for the
    /// overview: `overview-search-begin` with the name of the display,
    /// `overview-search-key` with each key, and `overview-search-end`.
    pub fn install(shell: &Rc<Shell>, application: &gio::Application) -> Rc<Self> {
        let outputs = shell.display.outputs();
        let search = Rc::new(Self {
            app: App::new(&shell.display, |sender| Card {
                sender,
                shell: Rc::clone(shell),
                application: application.clone(),
                settings: motion::settings_if_installed("org.meridian.dock"),
                mobile: crate::mobile::settings(),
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
                suggested: Vec::new(),
                listed: false,
                selected: 0,
                sight: 0,
                menu: None,
                pulled: false,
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

    fn take_actions(self: &Rc<Self>, application: &gio::Application) {
        let toggle = gio::SimpleAction::new(ACTION, None);
        let weak = Rc::downgrade(self);
        toggle.connect_activate(move |_, _| {
            if let Some(search) = weak.upgrade() {
                search.toggle();
            }
        });
        application.add_action(&toggle);
        let begin = gio::SimpleAction::new("overview-search-begin", Some(glib::VariantTy::STRING));
        let sender = self.app.sender();
        begin.connect_activate(move |_, output| {
            if let Some(output) = output.and_then(glib::Variant::get::<String>) {
                sender.send(Message::Begin(output));
            }
        });
        application.add_action(&begin);
        let key = gio::SimpleAction::new("overview-search-key", Some(glib::VariantTy::STRING));
        let sender = self.app.sender();
        key.connect_activate(move |_, key| {
            if let Some(key) = key.and_then(glib::Variant::get::<String>) {
                sender.send(Message::Key(key));
            }
        });
        application.add_action(&key);
        let end = gio::SimpleAction::new("overview-search-end", None);
        let sender = self.app.sender();
        end.connect_activate(move |_, _| sender.send(Message::End));
        application.add_action(&end);
        let pull = gio::SimpleAction::new(PULL, Some(glib::VariantTy::STRING));
        let sender = self.app.sender();
        pull.connect_activate(move |_, word| {
            if let Some(pull) = word.and_then(|word| word.str()).and_then(Pull::parse) {
                sender.send(Message::Pull(pull));
            }
        });
        application.add_action(&pull);
    }

    fn toggle(&self) {
        match self.app.with(|card| (card.way, card.shown)) {
            (Way::Alone, _) => self.app.sender().send(Message::Close),
            (Way::Overview, true) => {}
            _ => {
                let sender = self.app.sender();
                glib::spawn_future_local(async move {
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
    Close,
    Begin(String),
    Key(String),
    End,
    Typed(String),
    Move(isize),
    Choose,
    Chose(usize),
    Suggested(usize),
    Menu(usize, f32, f32),
    AppChose(usize, AppChoice),
    MenuClosed,
    Drawn(u64),
    Stale,
    Outputs(Vec<Output>),
    Pull(Pull),
    NotSlid(Option<String>),
}

struct Card {
    sender: Sender<Message>,
    shell: Rc<Shell>,
    application: gio::Application,
    settings: Option<gio::Settings>,
    mobile: Option<gio::Settings>,
    apps: Vec<(String, gio_unix::DesktopAppInfo, Searchable)>,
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
    suggested: Vec<gio_unix::DesktopAppInfo>,
    /// The rows are on the card: something was typed since it showed.
    listed: bool,
    selected: usize,
    sight: u64,
    menu: Option<(usize, f32, f32)>,
    pulled: bool,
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
    }

    fn closed(&mut self) {
        if self.way != Way::Alone {
            return;
        }
        self.shell.overlays.closed(ACTION);
        self.way = Way::Closed;
        self.vanish();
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
        self.find();
        self.suggest();
    }

    fn suggest(&mut self) {
        let columns = sheet::columns(&self.shell);
        let usage = Usage::read(self.settings.as_ref());
        let ids = suggested(
            self.apps.iter().map(|(id, _, _)| id.as_str()),
            &usage,
            columns,
        );
        self.suggested = ids
            .into_iter()
            .filter_map(|id| self.apps.iter().find(|(kept, _, _)| kept == id))
            .map(|(_, app, _)| app.clone())
            .collect();
    }

    fn start_suggested(&mut self, index: usize) {
        let Some(app) = self.suggested.get(index).cloned() else {
            return;
        };
        self.start(&app);
        self.done();
    }

    fn start(&self, app: &gio_unix::DesktopAppInfo) {
        if self.display().is_some_and(|display| display.mobile) {
            apps::bring_up(&self.shell, app);
        } else {
            apps::launch(app, false);
        }
        if let Some(settings) = &self.settings {
            remember_started(settings, app);
        }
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
        self.apps = gio::AppInfo::all()
            .into_iter()
            .filter(gio::prelude::AppInfoExt::should_show)
            .filter_map(|app| app.downcast::<gio_unix::DesktopAppInfo>().ok())
            .filter_map(|app| Searchable::of(&app).map(|(id, searchable)| (id, app, searchable)))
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
        let settings = self.settings.as_ref();
        if finds(settings, "launcher-calculator")
            && let Some(value) = calculator::evaluate(&text)
        {
            let result = calculator::written(value);
            hits.push(Hit {
                title: format!("= {result}"),
                kind: gettext_noop("Enter copies it"),
                icon: themed("accessories-calculator-symbolic"),
                opens: Opens::Sum(result),
            });
        }
        let found = find_apps(
            self.apps
                .iter()
                .map(|(id, _, searchable)| (id.as_str(), searchable)),
            &text,
            &Usage::read(settings),
        );
        hits.extend(
            found
                .into_iter()
                .take(MAX_APPS)
                .filter_map(|id| self.apps.iter().find(|(kept, _, _)| kept == id))
                .map(|(_, app, _)| Hit {
                    title: gio::prelude::AppInfoExt::name(app).to_string(),
                    kind: gettext_noop("Application"),
                    icon: gio::prelude::AppInfoExt::icon(app)
                        .unwrap_or_else(|| themed("application-x-executable")),
                    opens: Opens::App(app.clone()),
                }),
        );
        if finds(settings, "launcher-windows") {
            hits.extend(self.windows_found(&text));
        }
        if finds(settings, "launcher-settings") {
            hits.extend(
                meridian_pages::PAGES
                    .iter()
                    .filter(|page| self.lists(page) && page.matches(&text))
                    .take(MAX_PAGES)
                    .map(|page| Hit {
                        title: gettext(page.title),
                        kind: gettext_noop("Settings"),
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
                    title: gettext(action.title),
                    kind: gettext_noop("Action"),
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
                    icon: app
                        .as_ref()
                        .and_then(gio::prelude::AppInfoExt::icon)
                        .unwrap_or_else(|| themed("application-x-executable")),
                    title: if window.title.is_empty() {
                        app.map_or(window.app_id, |app| {
                            gio::prelude::AppInfoExt::name(&app).to_string()
                        })
                    } else {
                        window.title
                    },
                    kind: gettext_noop("Window"),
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
                gio::prelude::ActionGroupExt::activate_action(&self.application, action, None);
            }
        }
        self.done();
    }

    fn app_chose(&mut self, index: usize, choice: &AppChoice) {
        self.menu = None;
        let Some(app) = self.hits.get(index).and_then(Hit::app).cloned() else {
            return;
        };
        let started = match choice {
            AppChoice::Pin(pinned) => {
                if let Some(id) = gio::prelude::AppInfoExt::id(&app) {
                    let mobile = self.mobile_settings();
                    crate::mobile::dock_app(self.settings.as_ref(), mobile.as_ref(), &id, *pinned);
                }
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
            if let Some(settings) = &self.settings {
                remember_started(settings, &app);
            }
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

    fn mobile_settings(&self) -> Option<gio::Settings> {
        self.display()
            .filter(|display| display.mobile)
            .and_then(|_| crate::mobile::settings())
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

    fn field(&self) -> View<Message> {
        row![
            icon("system-search-symbolic", FIELD_SYMBOL)
                .opacity(FIELD_SYMBOL_OPACITY)
                .align(Align::Center, Align::Center),
            entry(&self.text)
                .font(FIELD_FONT)
                .placeholder(gettext("Search"))
                .no_focus_ring()
                .autofocus()
                .on_input(|text| Message::Typed(text.clone()))
                .on_key(|keystroke| {
                    if !keystroke.pressed {
                        return None;
                    }
                    match keystroke.keysym {
                        Keysym::Escape => Some(Message::Close),
                        Keysym::Down | Keysym::Tab => Some(Message::Move(1)),
                        Keysym::Up | Keysym::ISO_Left_Tab => Some(Message::Move(-1)),
                        Keysym::Return | Keysym::KP_Enter => Some(Message::Choose),
                        _ => None,
                    }
                })
                .expand_width()
                .align(Align::Fill, Align::Center),
        ]
        .spacing(FIELD_SPACING)
        .min_size(0.0, FIELD)
        .margin(Insets {
            left: FIELD_SIDES,
            right: FIELD_SIDES,
            ..Insets::default()
        })
        .key("field")
        .into()
    }

    fn parts(&self, width: f32, grows_to: Option<f32>) -> Vec<View<Message>> {
        let mut parts = vec![self.field()];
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

    fn card(&self, width: f32) -> View<Message> {
        let parts = self.parts(width, Some(LIST_HEIGHT));
        // Cut to the card inside it, which would cut off its own shadow.
        let inside = column(parts).radius(RADIUS).clip().animate(Spring::SWIFT);
        overlay![inside]
            .min_size(width, 0.0)
            .radius(RADIUS)
            .part(Tier::Card)
            .animate(Spring::SWIFT)
    }

    fn placed_card(&self, overview: bool) -> View<Message> {
        #[expect(
            clippy::cast_precision_loss,
            reason = "sizes of displays are well within f32"
        )]
        let (width, top) = self.display().map_or((WIDTH, 0.0), |output| {
            (
                WIDTH.min(output.width as f32),
                (output.height as f32 * TOP).round(),
            )
        });
        let card = self.card(width);
        let card = if overview {
            card.input_region()
        } else {
            card.absorbs_presses()
        };
        card.align(Align::Center, Align::Start).margin(Insets {
            top,
            ..Insets::default()
        })
    }

    fn results(&self, width: f32, grows_to: Option<f32>) -> View<Message> {
        let list: View<Message> = if self.hits.is_empty() {
            label(gettext("Nothing found"))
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
        let mobile = self.mobile_settings();
        let pinned = gio::prelude::AppInfoExt::id(app)
            .filter(|_| self.settings.is_some() || mobile.is_some())
            .map(|id| {
                crate::mobile::docked(self.settings.as_ref(), mobile.as_ref())
                    .contains(&id.to_string())
            });
        let sections = apps::app_menu_items(
            app,
            vec![MenuItem::new(gettext("Open"), Message::Chose(at))],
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
            Message::Open(output) => self.open_by_itself(output),
            Message::Close => self.close(),
            Message::Begin(output) => self.begin(output),
            Message::Key(key) => self.key(&key),
            Message::End => self.dismiss(),
            Message::Typed(text) => self.typed(text),
            Message::Move(by) => self.move_by(by),
            Message::Choose => self.choose(self.selected),
            Message::Chose(index) => self.choose(index),
            Message::Suggested(index) => self.start_suggested(index),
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
                namespace: "search".to_owned(),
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

fn themed(name: &str) -> gio::Icon {
    gio::ThemedIcon::new(name).upcast()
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
        overlay![apps::icon_view(&hit.icon, size).align(Align::Center, Align::Center)]
            .min_size(ICON, 0.0),
        row(named).spacing(SANDBOX_MARK_SPACING).expand_width(),
        label(gettext(hit.kind))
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
        .radius(ROW_RADIUS)
        .list_item(chosen)
        .on_press(Message::Chose(at));
    if hit.app().is_some() {
        row.on_secondary_press(move |x, y| Message::Menu(at, x, y))
    } else {
        row
    }
}
