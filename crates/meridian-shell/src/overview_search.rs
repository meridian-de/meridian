//! The search over the overview. The compositor draws no text, so it hands
//! this every key typed while the overview is open, in order; the field and
//! the results come in at the top of the display it names, apps as a row of
//! icons, and the pages of Settings and sums as rows under them. Enter
//! starts the one selected. What the compositor needs to know of it, that
//! there is text and that it has ended, it is told over the control socket.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::{
    Shell, apps, calculator,
    motion::{self, Fade},
    search::{SETTINGS_PAGES, Searchable, SettingsPage, Usage, find_apps, finds, remember_started},
    session,
};
use meridian_glass::{Corners, Tier};

const STYLE: &str = include_str!("overview_search.css");
const WIDTH: i32 = 640;
/// How wide a tile is: six of them, their gaps and the card's padding fit
/// in WIDTH.
const TILE_WIDTH: i32 = 96;
const TOP: i32 = 88;
const SHADOW_ROOM: i32 = 36;
const FADE_MSEC: u32 = 200;
const MAX_APPS: usize = 6;
const MAX_ROWS: usize = 5;
const ICON_SIZE: i32 = 56;

enum Item {
    App(gio_unix::DesktopAppInfo),
    Sum(String),
    Page(&'static SettingsPage),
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
                    glib::g_warning!(crate::LOG_DOMAIN, "could not tell meridian {word}: {error}");
                }
            }
            reports.running.set(false);
        });
    }

    fn forget(&self) {
        self.last.set(None);
    }
}

pub struct OverviewSearch {
    shell: Rc<Shell>,
    settings: Option<gio::Settings>,
    window: gtk::Window,
    field: gtk::Label,
    results: gtk::Box,
    tiles: gtk::Box,
    rows: gtk::Box,
    fade: Fade,
    active: Cell<bool>,
    shown: Cell<bool>,
    turn: Cell<u32>,
    text: RefCell<String>,
    apps: RefCell<Vec<(String, gio_unix::DesktopAppInfo, Searchable)>>,
    stale: Cell<bool>,
    items: RefCell<Vec<Item>>,
    widgets: RefCell<Vec<gtk::Widget>>,
    selected: Cell<usize>,
    reports: Rc<Reports>,
}

impl OverviewSearch {
    /// Takes the compositor's actions: `overview-search-begin` with the name
    /// of the display, `overview-search-key` with each key, and
    /// `overview-search-end`.
    pub fn install(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let window = gtk::Window::builder()
            .application(application)
            .title("Search")
            .css_classes(["overview-search"])
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("overview-search"));
        window.set_layer(Layer::Overlay);
        window.set_anchor(Edge::Top, true);
        window.set_margin(Edge::Top, TOP - SHADOW_ROOM);
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);

        let field = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::Start)
            .max_width_chars(1)
            .build();
        let field_box = gtk::Box::builder()
            .spacing(10)
            .css_classes(["overview-search-field"])
            .build();
        field_box.append(&gtk::Image::from_icon_name("system-search-symbolic"));
        field_box.append(&field);
        let tiles = gtk::Box::builder()
            .spacing(6)
            .halign(gtk::Align::Center)
            .build();
        let rows = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .build();
        let results = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .css_classes(["overview-search-results"])
            .visible(false)
            .build();
        results.append(&tiles);
        results.append(&rows);
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["overview-search-card"])
            .width_request(WIDTH)
            .hexpand(false)
            .halign(gtk::Align::Center)
            .margin_top(SHADOW_ROOM)
            .margin_bottom(SHADOW_ROOM)
            .margin_start(SHADOW_ROOM)
            .margin_end(SHADOW_ROOM)
            .build();
        card.append(&field_box);
        card.append(&results);
        window.set_child(Some(&card));
        window.set_default_size(WIDTH + 2 * SHADOW_ROOM, -1);
        keep_input_to(&window, &card);
        let fade = Fade::new(&card);
        fade.to(false, 0);
        shell.glass.make(&card, Corners::Radius(24), Tier::Card);
        shell.glass.make(&field_box, Corners::Pill, Tier::Inset);

        let search = Rc::new(Self {
            shell: Rc::clone(shell),
            settings: motion::settings_if_installed("org.meridian.dock"),
            window,
            field,
            results,
            tiles,
            rows,
            fade,
            active: Cell::new(false),
            shown: Cell::new(false),
            turn: Cell::new(0),
            text: RefCell::default(),
            apps: RefCell::default(),
            stale: Cell::new(true),
            items: RefCell::default(),
            widgets: RefCell::default(),
            selected: Cell::new(0),
            reports: Rc::default(),
        });
        search.connect(shell, application);
        search
    }

    fn connect(self: &Rc<Self>, shell: &Rc<Shell>, application: &adw::Application) {
        let weak = Rc::downgrade(self);
        shell.apps.connect_changed(move || {
            if let Some(search) = weak.upgrade() {
                search.stale.set(true);
            }
        });
        let begin = gio::SimpleAction::new("overview-search-begin", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(self);
        begin.connect_activate(move |_, output| {
            if let (Some(search), Some(output)) = (
                weak.upgrade(),
                output.and_then(glib::Variant::get::<String>),
            ) {
                search.begin(&output);
            }
        });
        application.add_action(&begin);
        let key = gio::SimpleAction::new("overview-search-key", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(self);
        key.connect_activate(move |_, key| {
            if let (Some(search), Some(key)) =
                (weak.upgrade(), key.and_then(glib::Variant::get::<String>))
            {
                search.key(&key);
            }
        });
        application.add_action(&key);
        let end = gio::SimpleAction::new("overview-search-end", None);
        let weak = Rc::downgrade(self);
        end.connect_activate(move |_, _| {
            if let Some(search) = weak.upgrade() {
                search.dismiss();
            }
        });
        application.add_action(&end);
    }

    fn begin(self: &Rc<Self>, output: &str) {
        self.active.set(true);
        self.reports.forget();
        self.text.borrow_mut().clear();
        if self.stale.replace(false) {
            self.list_apps();
        }
        self.find();
        self.render();
        let monitor = gdk::Display::default().and_then(|display| {
            display
                .monitors()
                .iter::<gdk::Monitor>()
                .flatten()
                .find(|monitor| monitor.connector().is_some_and(|name| name == output))
        });
        self.window.set_monitor(monitor.as_ref());
        self.show();
    }

    fn show(&self) {
        self.turn.set(self.turn.get().wrapping_add(1));
        if !self.window.is_visible() {
            self.fade.to(false, 0);
            self.window.present();
        }
        self.fade.to(true, FADE_MSEC);
        self.shown.set(true);
    }

    fn vanish(self: &Rc<Self>) {
        let turn = self.turn.get().wrapping_add(1);
        self.turn.set(turn);
        self.shown.set(false);
        self.fade.to(false, FADE_MSEC);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(
            Duration::from_millis(u64::from(motion::at_speed(FADE_MSEC)) + 30),
            move || {
                if let Some(search) = weak.upgrade()
                    && search.turn.get() == turn
                {
                    search.window.set_visible(false);
                }
            },
        );
    }

    fn dismiss(self: &Rc<Self>) {
        if self.active.replace(false) {
            self.vanish();
        }
    }

    fn key(self: &Rc<Self>, key: &str) {
        if !self.active.get() {
            return;
        }
        let emptied = !self.shown.get();
        let edited = match key {
            "Escape" if emptied => {
                // What the overview would do with it, had it not come here
                // as the text went.
                self.dismiss();
                session::tell_meridian("overview off");
                return;
            }
            "Escape" => {
                self.text.borrow_mut().clear();
                self.dismiss();
                self.reports.tell("ended");
                return;
            }
            _ if emptied && named(key) => return,
            "Return" => {
                self.choose();
                return;
            }
            "Left" | "ISO_Left_Tab" => {
                self.move_by(-1);
                false
            }
            "Right" | "Tab" => {
                self.move_by(1);
                false
            }
            "Down" => {
                self.move_down();
                false
            }
            "Up" => {
                self.move_up();
                false
            }
            "BackSpace" => {
                self.text.borrow_mut().pop();
                true
            }
            text if text.chars().count() == 1 => {
                self.text.borrow_mut().push_str(text);
                true
            }
            _ => return,
        };
        if edited {
            self.find();
            self.render();
            if self.text.borrow().is_empty() {
                self.vanish();
                self.reports.tell("emptied");
            } else {
                if emptied {
                    self.show();
                }
                self.reports.tell("filled");
            }
        }
    }

    fn list_apps(&self) {
        *self.apps.borrow_mut() = gio::AppInfo::all()
            .into_iter()
            .filter(gio::prelude::AppInfoExt::should_show)
            .filter_map(|app| app.downcast::<gio_unix::DesktopAppInfo>().ok())
            .filter_map(|app| Searchable::of(&app).map(|(id, searchable)| (id, app, searchable)))
            .collect();
    }

    fn find(&self) {
        let text = self.text.borrow().to_lowercase();
        let mut items = Vec::new();
        if !text.trim().is_empty() {
            let apps = self.apps.borrow();
            let usage = Usage::read(self.settings.as_ref());
            let found = find_apps(
                apps.iter()
                    .map(|(id, _, searchable)| (id.as_str(), searchable)),
                &text,
                &usage,
            );
            items.extend(found.into_iter().take(MAX_APPS).filter_map(|id| {
                apps.iter()
                    .find(|(kept, _, _)| kept == id)
                    .map(|(_, app, _)| Item::App(app.clone()))
            }));
            if finds(self.settings.as_ref(), "launcher-calculator")
                && let Some(value) = calculator::evaluate(&text)
            {
                items.push(Item::Sum(calculator::written(value)));
            }
            if finds(self.settings.as_ref(), "launcher-settings") {
                items.extend(
                    SETTINGS_PAGES
                        .iter()
                        .filter(|page| page.matches(&text))
                        .take(MAX_ROWS)
                        .map(Item::Page),
                );
            }
        }
        *self.items.borrow_mut() = items;
        self.selected.set(0);
    }

    fn render(self: &Rc<Self>) {
        let text = self.text.borrow().clone();
        if text.is_empty() {
            self.field.set_text("Search apps, settings and sums");
            self.field.add_css_class("overview-search-placeholder");
        } else {
            self.field.set_text(&text);
            self.field.remove_css_class("overview-search-placeholder");
        }
        while let Some(child) = self.tiles.first_child() {
            self.tiles.remove(&child);
        }
        while let Some(child) = self.rows.first_child() {
            self.rows.remove(&child);
        }
        let mut widgets = Vec::new();
        let items = self.items.borrow();
        for (index, item) in items.iter().enumerate() {
            let (widget, in_row) = match item {
                Item::App(app) => (tile(app), false),
                Item::Sum(result) => (
                    row(
                        "accessories-calculator-symbolic",
                        &format!("= {result}"),
                        "Enter copies it",
                    ),
                    true,
                ),
                Item::Page(page) => (row(page.icon, page.title, "Settings"), true),
            };
            let click = gtk::GestureClick::new();
            let weak = Rc::downgrade(self);
            click.connect_released(move |_, _, _, _| {
                if let Some(search) = weak.upgrade() {
                    search.selected.set(index);
                    search.choose();
                }
            });
            widget.add_controller(click);
            if in_row {
                self.rows.append(&widget);
            } else {
                self.tiles.append(&widget);
            }
            widgets.push(widget);
        }
        drop(items);
        self.results.set_visible(!text.is_empty());
        if !text.is_empty() && widgets.is_empty() {
            let none = gtk::Label::builder()
                .label("Nothing found")
                .css_classes(["overview-search-none"])
                .build();
            self.rows.append(&none);
        }
        *self.widgets.borrow_mut() = widgets;
        self.select(0);
        self.window.set_default_size(-1, -1);
        self.window.queue_resize();
    }

    fn select(&self, index: usize) {
        self.selected.set(index);
        for (at, widget) in self.widgets.borrow().iter().enumerate() {
            if at == index {
                widget.add_css_class("selected");
            } else {
                widget.remove_css_class("selected");
            }
        }
    }

    fn apps_found(&self) -> usize {
        self.items
            .borrow()
            .iter()
            .filter(|item| matches!(item, Item::App(_)))
            .count()
    }

    fn move_by(&self, by: isize) {
        let count = self.items.borrow().len();
        if count > 0 {
            self.select(self.selected.get().saturating_add_signed(by).min(count - 1));
        }
    }

    fn move_down(&self) {
        let (apps, count) = (self.apps_found(), self.items.borrow().len());
        if self.selected.get() < apps && apps < count {
            self.select(apps);
        } else {
            self.move_by(1);
        }
    }

    fn move_up(&self) {
        let apps = self.apps_found();
        let selected = self.selected.get();
        if selected > apps {
            self.select(selected - 1);
        } else if selected == apps && apps > 0 {
            self.select(0);
        }
    }

    fn choose(self: &Rc<Self>) {
        let display = WidgetExt::display(&self.window);
        let items = self.items.borrow();
        let Some(item) = items.get(self.selected.get()) else {
            return;
        };
        match item {
            Item::App(app) => {
                apps::launch(app, false, &display);
                if let Some(settings) = &self.settings {
                    remember_started(settings, app);
                }
            }
            Item::Sum(result) => self.shell.wayland.copy(result),
            Item::Page(page) => apps::open_settings_page(page.name, &display),
        }
        drop(items);
        self.dismiss();
        session::tell_meridian("overview off");
    }
}

type Bounds = (i32, i32, i32, i32);

/// Has `window` take the pointer only where `card` is, so that the room
/// round it for its shadow leaves clicks to the overview. Looked at after
/// each frame is drawn, which is once its layout is settled, and asking for
/// no frames of its own.
fn keep_input_to(window: &gtk::Window, card: &gtk::Box) {
    let card = card.clone();
    window.connect_realize(move |window| {
        let Some(clock) = window.frame_clock() else {
            return;
        };
        let (card, window) = (card.clone(), window.clone());
        let applied = std::cell::Cell::new(None::<Bounds>);
        clock.connect_after_paint(move |_| {
            let (Some(surface), Some(bounds)) = (window.surface(), card.compute_bounds(&window))
            else {
                return;
            };
            let rect = gtk::cairo::RectangleInt::new(
                bounds.x().floor() as i32,
                bounds.y().floor() as i32,
                bounds.width().ceil() as i32,
                bounds.height().ceil() as i32,
            );
            let key = (rect.x(), rect.y(), rect.width(), rect.height());
            if applied.replace(Some(key)) != Some(key) {
                surface.set_input_region(Some(&gtk::cairo::Region::create_rectangle(&rect)));
                // The region goes out with the next frame drawn.
                window.queue_draw();
            }
        });
    });
}

fn named(key: &str) -> bool {
    key.chars().count() > 1
}

fn tile(app: &gio_unix::DesktopAppInfo) -> gtk::Widget {
    let icon = gtk::Image::builder().pixel_size(ICON_SIZE).build();
    match gio::prelude::AppInfoExt::icon(app) {
        Some(gicon) => icon.set_from_gicon(&gicon),
        None => icon.set_icon_name(Some("application-x-executable")),
    }
    let name = gtk::Label::builder()
        .label(gio::prelude::AppInfoExt::name(app))
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .max_width_chars(1)
        .build();
    let tile = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .css_classes(["overview-search-tile"])
        .width_request(TILE_WIDTH)
        .build();
    tile.append(&icon);
    tile.append(&name);
    tile.upcast()
}

fn row(icon: &str, title: &str, about: &str) -> gtk::Widget {
    let row = gtk::Box::builder()
        .spacing(12)
        .css_classes(["overview-search-row"])
        .build();
    row.append(&gtk::Image::builder().icon_name(icon).pixel_size(24).build());
    row.append(
        &gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(1)
            .build(),
    );
    row.append(
        &gtk::Label::builder()
            .label(about)
            .css_classes(["overview-search-about"])
            .build(),
    );
    row.upcast()
}
