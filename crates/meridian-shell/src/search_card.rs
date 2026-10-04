//! Search: a card a fifth of the way down the display, only a field until
//! something is typed, then growing down over what that finds, one to a
//! row: a sum, apps, open windows, the pages of Settings and what the
//! session can be asked to do. Enter or a click opens the row chosen. It
//! comes by itself on Meridian's shortcut and from the bar, holding the
//! keyboard, and over the overview, which draws no text and so hands it
//! every key typed there, in order; what the compositor needs to know of
//! that, that there is text and that it has ended, it is told over the
//! control socket.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::{
    Shell, apps, calculator, menu,
    motion::{self, Spring, Sprung, Unfold},
    search::{
        SESSION_ACTIONS, SETTINGS_PAGES, Searchable, Usage, find_apps, finds, remember_started,
    },
    session,
};
use meridian_glass::{Corners, Tier};
use meridian_i18n::{gettext, gettext_noop};

const STYLE: &str = include_str!("search_card.css");
/// The app action meridian runs on its shortcut, and the bar on a click;
/// its name among the overlays too.
pub const ACTION: &str = "search";
const WIDTH: i32 = 680;
const TOP: f64 = 0.22;
const MAX_APPS: usize = 10;
const MAX_WINDOWS: usize = 6;
const MAX_PAGES: usize = 5;
/// How tall the list gets before it scrolls: eight rows and the room
/// around them, as `search_card.css` has them.
const LIST_HEIGHT: i32 = 8 * 44 + 16;
const ICON_SIZE: i32 = 28;
const SYMBOL_SIZE: i32 = 18;
const ROW_RADIUS: i32 = 20;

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Closed,
    Alone,
    Overview,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reach {
    All,
    Card(i32, i32, i32, i32),
    Nothing,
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
    shell: Rc<Shell>,
    application: adw::Application,
    settings: Option<gio::Settings>,
    window: gtk::Window,
    card: gtk::Box,
    entry: gtk::Text,
    scrolled: gtk::ScrolledWindow,
    rows: gtk::Box,
    unfold: Unfold,
    height: Sprung,
    way: Cell<Way>,
    shown: Cell<bool>,
    reach: Cell<Option<Reach>>,
    apps: RefCell<Vec<(String, gio_unix::DesktopAppInfo, Searchable)>>,
    stale: Cell<bool>,
    hits: RefCell<Vec<Hit>>,
    widgets: RefCell<Vec<gtk::Widget>>,
    selected: Cell<usize>,
    menu_open: Cell<bool>,
    reports: Rc<Reports>,
}

impl SearchCard {
    /// Takes the app action `search`, and the compositor's for the
    /// overview: `overview-search-begin` with the name of the display,
    /// `overview-search-key` with each key, and `overview-search-end`.
    pub fn install(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let window = gtk::Window::builder()
            .application(application)
            .title(gettext("Search"))
            .css_classes(["search"])
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("search"));
        window.set_layer(Layer::Overlay);
        // All of the display, so that the card grows without its surface
        // changing size, and a click anywhere but on it closes it.
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::None);

        let entry = gtk::Text::builder()
            .placeholder_text(gettext("Search"))
            .hexpand(true)
            .build();
        let field = gtk::Box::builder()
            .spacing(14)
            .css_classes(["search-field"])
            .build();
        field.append(&gtk::Image::from_icon_name("system-search-symbolic"));
        field.append(&entry);
        let rows = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["search-rows"])
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            // With a scrollbar it would be no shorter than that, and the
            // card opens over it from no height at all.
            .vscrollbar_policy(gtk::PolicyType::External)
            .propagate_natural_height(true)
            .max_content_height(LIST_HEIGHT)
            .css_classes(["search-results"])
            .visible(false)
            .child(&rows)
            .build();
        let inside = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .build();
        inside.append(&field);
        inside.append(&scrolled);
        let card = gtk::Box::builder()
            .css_classes(["search-card"])
            .overflow(gtk::Overflow::Hidden)
            .build();
        card.append(&inside);
        let stage = gtk::Overlay::new();
        stage.add_overlay(&card);
        window.set_child(Some(&stage));
        let unfold = Unfold::new(&card, &inside);
        unfold.set(false);
        shell.glass.make(&card, Corners::Radius(28), Tier::Card);

        let search = Rc::new(Self {
            shell: Rc::clone(shell),
            application: application.clone(),
            settings: motion::settings_if_installed("org.meridian.dock"),
            height: grows(&stage),
            window,
            card,
            entry,
            scrolled,
            rows,
            unfold,
            way: Cell::new(Way::Closed),
            shown: Cell::new(false),
            reach: Cell::new(None),
            apps: RefCell::default(),
            stale: Cell::new(true),
            hits: RefCell::default(),
            widgets: RefCell::default(),
            selected: Cell::new(0),
            menu_open: Cell::new(false),
            reports: Rc::default(),
        });
        search.connect(shell);
        search.take_actions();
        search
    }

    fn connect(self: &Rc<Self>, shell: &Rc<Shell>) {
        let weak = Rc::downgrade(self);
        shell.apps.connect_changed(move || {
            if let Some(search) = weak.upgrade() {
                search.stale.set(true);
            }
        });
        let weak = Rc::downgrade(self);
        self.entry.connect_changed(move |_| {
            if let Some(search) = weak.upgrade() {
                search.find();
                search.show_found();
            }
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(search) = weak.upgrade().filter(|search| !search.menu_open.get()) else {
                return glib::Propagation::Proceed;
            };
            match key {
                gdk::Key::Escape => search.close(),
                gdk::Key::Down | gdk::Key::Tab => search.move_by(1),
                gdk::Key::Up | gdk::Key::ISO_Left_Tab => search.move_by(-1),
                gdk::Key::Return | gdk::Key::KP_Enter => search.choose(),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(keys);

        let outside = gtk::GestureClick::builder().button(0).build();
        let weak = Rc::downgrade(self);
        outside.connect_pressed(move |_, _, x, y| {
            let Some(search) = weak.upgrade() else {
                return;
            };
            let inside = search
                .card
                .compute_bounds(&search.window)
                .is_some_and(|card| {
                    card.contains_point(&gtk::graphene::Point::new(x as f32, y as f32))
                });
            if inside {
                return;
            }
            match search.way.get() {
                // Before its reach is down to the card, which takes a frame,
                // a click beside it comes here instead of to the overview.
                Way::Overview => search.key("Escape"),
                _ => search.close(),
            }
        });
        self.window.add_controller(outside);

        // Looked at after each frame is drawn, which is once its layout is
        // settled, and asking for no frames of its own.
        let weak = Rc::downgrade(self);
        self.window.connect_realize(move |window| {
            let Some(clock) = window.frame_clock() else {
                return;
            };
            let weak = weak.clone();
            clock.connect_after_paint(move |_| {
                if let Some(search) = weak.upgrade() {
                    search.fit_reach();
                }
            });
        });
        let weak = Rc::downgrade(self);
        self.window.connect_unmap(move |_| {
            if let Some(search) = weak.upgrade() {
                search.reach.set(None);
            }
        });
    }

    fn take_actions(self: &Rc<Self>) {
        let toggle = gio::SimpleAction::new(ACTION, None);
        let weak = Rc::downgrade(self);
        toggle.connect_activate(move |_, _| {
            if let Some(search) = weak.upgrade() {
                search.toggle();
            }
        });
        self.application.add_action(&toggle);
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
        self.application.add_action(&begin);
        let key = gio::SimpleAction::new("overview-search-key", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(self);
        key.connect_activate(move |_, key| {
            if let (Some(search), Some(key)) =
                (weak.upgrade(), key.and_then(glib::Variant::get::<String>))
            {
                search.key(&key);
            }
        });
        self.application.add_action(&key);
        let end = gio::SimpleAction::new("overview-search-end", None);
        let weak = Rc::downgrade(self);
        end.connect_activate(move |_, _| {
            if let Some(search) = weak.upgrade() {
                search.dismiss();
            }
        });
        self.application.add_action(&end);
        self.add_app_actions();
    }

    fn add_app_actions(self: &Rc<Self>) {
        let actions = gio::SimpleActionGroup::new();
        for name in ["open", "new-window", "pin", "unpin"] {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
            let weak = Rc::downgrade(self);
            action.connect_activate(move |action, id| {
                if let (Some(search), Some(id)) =
                    (weak.upgrade(), id.and_then(glib::Variant::get::<String>))
                {
                    search.run_app_action(&action.name(), &id);
                }
            });
            actions.add_action(&action);
        }
        let run = gio::SimpleAction::new("run", glib::VariantTy::new("(ss)").ok());
        let weak = Rc::downgrade(self);
        run.connect_activate(move |_, chosen| {
            if let (Some(search), Some((id, action))) = (
                weak.upgrade(),
                chosen.and_then(glib::Variant::get::<(String, String)>),
            ) && let Some(app) = search.app(&id)
            {
                let display = WidgetExt::display(&search.window);
                app.launch_action(&action, Some(&apps::launch_context(&display)));
                search.started(&app);
            }
        });
        actions.add_action(&run);
        self.window.insert_action_group("search", Some(&actions));
    }

    fn run_app_action(&self, action: &str, id: &str) {
        if let ("pin" | "unpin", Some(settings)) = (action, &self.settings) {
            apps::pin_to_dock(settings, id, action == "pin");
        } else if let Some(app) = self.app(id) {
            apps::launch(
                &app,
                action == "new-window",
                &WidgetExt::display(&self.window),
            );
            self.started(&app);
        }
    }

    fn started(&self, app: &gio_unix::DesktopAppInfo) {
        if let Some(settings) = &self.settings {
            remember_started(settings, app);
        }
        self.done();
    }

    fn app(&self, id: &str) -> Option<gio_unix::DesktopAppInfo> {
        self.apps
            .borrow()
            .iter()
            .find(|(kept, _, _)| kept == id)
            .map(|(_, app, _)| app.clone())
    }

    fn toggle(self: &Rc<Self>) {
        match (self.way.get(), self.shown.get()) {
            (Way::Alone, _) => self.close(),
            (Way::Overview, true) => {}
            _ => {
                let weak = Rc::downgrade(self);
                glib::spawn_future_local(async move {
                    let connector = session::pointer_output().await.ok();
                    if let Some(search) = weak.upgrade() {
                        search.open(connector.as_deref());
                    }
                });
            }
        }
    }

    fn open(self: &Rc<Self>, connector: Option<&str>) {
        if self.shown.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        self.shell.overlays.opening(ACTION, move || {
            if let Some(search) = weak.upgrade() {
                search.close();
            }
        });
        self.way.set(Way::Alone);
        self.start_over();
        self.window.set_monitor(monitor_named(connector).as_ref());
        self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        self.show();
        self.entry.grab_focus();
    }

    fn close(&self) {
        if self.way.get() != Way::Alone {
            return;
        }
        self.shell.overlays.closed(ACTION);
        self.way.set(Way::Closed);
        self.window.set_keyboard_mode(KeyboardMode::None);
        self.vanish();
    }

    fn begin(self: &Rc<Self>, output: &str) {
        if self.way.get() == Way::Alone {
            self.shell.overlays.closed(ACTION);
            self.window.set_keyboard_mode(KeyboardMode::None);
        }
        self.way.set(Way::Overview);
        self.reports.forget();
        self.start_over();
        self.window
            .set_monitor(monitor_named(Some(output)).as_ref());
        self.show();
    }

    fn dismiss(&self) {
        if self.way.get() == Way::Overview {
            self.way.set(Way::Closed);
            self.vanish();
        }
    }

    fn start_over(self: &Rc<Self>) {
        if self.stale.replace(false) {
            self.list_apps();
        }
        if self.entry.text().is_empty() {
            self.find();
            self.show_found();
        } else {
            self.entry.set_text("");
        }
        if !self.shown.get() {
            self.clear();
            let field = self.card.measure(gtk::Orientation::Vertical, WIDTH).1;
            self.height.set(f64::from(field));
        }
    }

    fn show(&self) {
        if !self.window.is_visible() {
            self.window.present();
        }
        self.unfold.set(true);
        self.shown.set(true);
    }

    fn vanish(&self) {
        self.shown.set(false);
        let window = self.window.clone();
        self.unfold.to(false, move || window.set_visible(false));
    }

    fn key(self: &Rc<Self>, key: &str) {
        if self.way.get() != Way::Overview {
            return;
        }
        let emptied = !self.shown.get();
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
            "Return" => self.choose(),
            "Down" | "Tab" => self.move_by(1),
            "Up" | "ISO_Left_Tab" => self.move_by(-1),
            "BackSpace" => self.edit(|text| {
                text.pop();
            }),
            typed if typed.chars().count() == 1 => self.edit(|text| text.push_str(typed)),
            _ => {}
        }
    }

    fn edit(&self, change: impl FnOnce(&mut String)) {
        let mut text = self.entry.text().to_string();
        change(&mut text);
        self.entry.set_text(&text);
        if text.is_empty() {
            self.vanish();
            self.reports.tell("emptied");
        } else {
            if !self.shown.get() {
                self.show();
            }
            self.reports.tell("filled");
        }
    }

    fn fit_reach(&self) {
        let Some(surface) = self.window.surface() else {
            return;
        };
        let reach = match (self.way.get(), self.shown.get()) {
            (Way::Alone, true) => Reach::All,
            (Way::Overview, true) => {
                let Some(card) = self.card.compute_bounds(&self.window) else {
                    return;
                };
                Reach::Card(
                    card.x().floor() as i32,
                    card.y().floor() as i32,
                    card.width().ceil() as i32,
                    card.height().ceil() as i32,
                )
            }
            _ => Reach::Nothing,
        };
        if self.reach.replace(Some(reach)) == Some(reach) {
            return;
        }
        let region = match reach {
            Reach::All => None,
            Reach::Card(x, y, width, height) => Some(gtk::cairo::Region::create_rectangle(
                &gtk::cairo::RectangleInt::new(x, y, width, height),
            )),
            Reach::Nothing => Some(gtk::cairo::Region::create()),
        };
        surface.set_input_region(region.as_ref());
        // The region goes out with the next frame drawn.
        self.window.queue_draw();
    }

    fn list_apps(&self) {
        *self.apps.borrow_mut() = gio::AppInfo::all()
            .into_iter()
            .filter(gio::prelude::AppInfoExt::should_show)
            .filter_map(|app| app.downcast::<gio_unix::DesktopAppInfo>().ok())
            .filter_map(|app| Searchable::of(&app).map(|(id, searchable)| (id, app, searchable)))
            .collect();
    }

    /// What the field's text finds. What the session can be asked to do
    /// comes last, so that Enter on a word half typed does not restart.
    fn find(&self) {
        let text = self.entry.text().trim().to_lowercase();
        let mut hits = Vec::new();
        if !text.is_empty() {
            let settings = self.settings.as_ref();
            if finds(settings, "launcher-calculator")
                && let Some(value) = calculator::evaluate(&text)
            {
                let result = calculator::written(value);
                hits.push(Hit {
                    title: format!("= {result}"),
                    kind: gettext_noop("Enter copies it"),
                    icon: symbol("accessories-calculator-symbolic"),
                    opens: Opens::Sum(result),
                });
            }
            let apps = self.apps.borrow();
            let found = find_apps(
                apps.iter()
                    .map(|(id, _, searchable)| (id.as_str(), searchable)),
                &text,
                &Usage::read(settings),
            );
            hits.extend(
                found
                    .into_iter()
                    .take(MAX_APPS)
                    .filter_map(|id| apps.iter().find(|(kept, _, _)| kept == id))
                    .map(|(_, app, _)| Hit {
                        title: gio::prelude::AppInfoExt::name(app).to_string(),
                        kind: gettext_noop("Application"),
                        icon: gio::prelude::AppInfoExt::icon(app)
                            .unwrap_or_else(|| symbol("application-x-executable")),
                        opens: Opens::App(app.clone()),
                    }),
            );
            if finds(settings, "launcher-windows") {
                hits.extend(self.windows_found(&text));
            }
            if finds(settings, "launcher-settings") {
                hits.extend(
                    SETTINGS_PAGES
                        .iter()
                        .filter(|page| page.matches(&text))
                        .take(MAX_PAGES)
                        .map(|page| Hit {
                            title: gettext(page.title),
                            kind: gettext_noop("Settings"),
                            icon: symbol(page.icon),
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
                        icon: symbol(action.icon),
                        opens: Opens::Action(action.name),
                    }),
            );
        }
        self.hits.replace(hits);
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
                        .unwrap_or_else(|| symbol("application-x-executable")),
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

    fn show_found(self: &Rc<Self>) {
        let filled = !self.entry.text().trim().is_empty();
        if filled {
            self.list();
            self.scrolled.set_visible(true);
            self.scrolled.vadjustment().set_value(0.0);
        }
        let tall = |widget: &gtk::Widget| widget.measure(gtk::Orientation::Vertical, WIDTH).1;
        let results = if self.scrolled.is_visible() {
            tall(self.scrolled.upcast_ref())
        } else {
            0
        };
        let whole = tall(self.card.upcast_ref());
        let to = if filled { whole } else { whole - results };
        let weak = Rc::downgrade(self);
        self.height.to(
            f64::from(to),
            motion::travelling(Spring::SWIFT),
            move || {
                if let Some(search) = weak.upgrade()
                    && !filled
                {
                    search.clear();
                }
            },
        );
    }

    fn clear(&self) {
        while let Some(child) = self.rows.first_child() {
            self.rows.remove(&child);
        }
        self.widgets.borrow_mut().clear();
        self.scrolled.set_visible(false);
    }

    fn list(self: &Rc<Self>) {
        while let Some(child) = self.rows.first_child() {
            self.rows.remove(&child);
        }
        let hits = self.hits.borrow();
        let widgets: Vec<gtk::Widget> = hits
            .iter()
            .enumerate()
            .map(|(index, hit)| {
                let row = row(hit);
                self.shell
                    .glass
                    .make_while(&row, Corners::Radius(ROW_RADIUS), |row| {
                        row.has_css_class("selected")
                    });
                let click = gtk::GestureClick::new();
                let weak = Rc::downgrade(self);
                click.connect_released(move |_, _, _, _| {
                    if let Some(search) = weak.upgrade() {
                        search.select(index);
                        search.choose();
                    }
                });
                row.add_controller(click);
                if let Opens::App(app) = &hit.opens {
                    self.offer_menu(&row, index, app);
                }
                self.rows.append(&row);
                row
            })
            .collect();
        if hits.is_empty() {
            self.rows.append(
                &gtk::Label::builder()
                    .label(gettext("Nothing found"))
                    .css_classes(["search-none"])
                    .build(),
            );
        }
        drop(hits);
        self.widgets.replace(widgets);
        self.select(0);
    }

    fn offer_menu(
        self: &Rc<Self>,
        row: &gtk::Widget,
        index: usize,
        app: &gio_unix::DesktopAppInfo,
    ) {
        let click = gtk::GestureClick::builder()
            .button(gdk::BUTTON_SECONDARY)
            .build();
        let (weak, app) = (Rc::downgrade(self), app.clone());
        click.connect_pressed(move |click, _, x, y| {
            let (Some(search), Some(row), Some(id)) = (
                weak.upgrade(),
                click.widget(),
                gio::prelude::AppInfoExt::id(&app),
            ) else {
                return;
            };
            click.set_state(gtk::EventSequenceState::Claimed);
            search.select(index);
            let pinned = search.settings.as_ref().map(|settings| {
                settings
                    .strv("favorite-apps")
                    .iter()
                    .any(|pinned| *pinned == id)
            });
            let open = gio::MenuItem::new(Some(&gettext("Open")), None);
            open.set_action_and_target_value(Some("search.open"), Some(&id.to_variant()));
            let model = apps::app_menu(&app, &id, "search", &[open], pinned, &[]);
            let popover = gtk::PopoverMenu::from_model(Some(&model));
            popover.set_parent(&row);
            popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            popover.set_position(gtk::PositionType::Bottom);
            popover.set_halign(gtk::Align::Start);
            search.show_menu(popover.upcast_ref());
        });
        row.add_controller(click);
    }

    fn show_menu(self: &Rc<Self>, popover: &gtk::Popover) {
        let weak = Rc::downgrade(self);
        // Unparented once closed, after the item it chose has run.
        popover.connect_closed(move |popover| {
            if let Some(search) = weak.upgrade() {
                search.menu_open.set(false);
            }
            let popover = popover.clone();
            glib::idle_add_local_once(move || {
                if popover.parent().is_some() {
                    popover.unparent();
                }
            });
        });
        self.menu_open.set(true);
        menu::dress(&self.shell, popover, menu::Opens::Downward);
        popover.popup();
    }

    fn select(&self, index: usize) {
        self.selected.set(index);
        for (at, row) in self.widgets.borrow().iter().enumerate() {
            if at == index {
                row.add_css_class("selected");
                self.bring_into_view(row);
            } else {
                row.remove_css_class("selected");
            }
        }
    }

    fn bring_into_view(&self, row: &gtk::Widget) {
        let Some(bounds) = row.compute_bounds(&self.rows) else {
            return;
        };
        let scroll = self.scrolled.vadjustment();
        let (top, bottom) = (
            f64::from(bounds.y()),
            f64::from(bounds.y() + bounds.height()),
        );
        let first = row.prev_sibling().is_none();
        let last = row.next_sibling().is_none();
        if first || top < scroll.value() {
            scroll.set_value(if first { 0.0 } else { top });
        } else if last || bottom > scroll.value() + scroll.page_size() {
            let end = if last { scroll.upper() } else { bottom };
            scroll.set_value(end - scroll.page_size());
        }
    }

    fn move_by(&self, by: isize) {
        let count = self.hits.borrow().len();
        if count > 0 {
            self.select(self.selected.get().saturating_add_signed(by).min(count - 1));
        }
    }

    fn choose(&self) {
        let display = WidgetExt::display(&self.window);
        let hits = self.hits.borrow();
        let Some(hit) = hits.get(self.selected.get()) else {
            return;
        };
        match &hit.opens {
            Opens::App(app) => {
                apps::launch(app, false, &display);
                if let Some(settings) = &self.settings {
                    remember_started(settings, app);
                }
            }
            Opens::Sum(result) => self.shell.wayland.copy(result),
            Opens::Window(id) => self.shell.wayland.activate(*id),
            Opens::Page(page) => apps::open_settings_page(page, &display),
            Opens::Action(action) => {
                gio::prelude::ActionGroupExt::activate_action(&self.application, action, None);
            }
        }
        drop(hits);
        self.done();
    }

    fn done(&self) {
        match self.way.get() {
            Way::Alone => self.close(),
            Way::Overview => {
                self.dismiss();
                session::tell_meridian("overview off");
            }
            Way::Closed => {}
        }
    }
}

/// How tall the card on `stage` is, which lays it out that tall under the
/// place kept for its top, in the middle: moving, it is only allocated
/// again, and what is on it is measured once.
fn grows(stage: &gtk::Overlay) -> Sprung {
    let tall = Rc::new(Cell::new(0.0_f64));
    let height = {
        let (tall, stage) = (Rc::clone(&tall), stage.clone());
        Sprung::new(&stage.clone(), 0.0, move |height| {
            tall.set(height);
            stage.queue_allocate();
        })
    };
    stage.connect_get_child_position(move |stage, card| {
        let least = card.measure(gtk::Orientation::Vertical, WIDTH).0;
        let width = WIDTH.min(stage.width());
        Some(gdk::Rectangle::new(
            (stage.width() - width) / 2,
            (f64::from(stage.height()) * TOP).round() as i32,
            width,
            (tall.get().round() as i32).max(least),
        ))
    });
    height
}

fn monitor_named(connector: Option<&str>) -> Option<gdk::Monitor> {
    gdk::Display::default().and_then(|display| {
        display
            .monitors()
            .iter::<gdk::Monitor>()
            .flatten()
            .find(|monitor| monitor.connector().as_deref() == connector)
    })
}

fn named(key: &str) -> bool {
    key.chars().count() > 1
}

fn symbol(name: &str) -> gio::Icon {
    gio::ThemedIcon::new(name).upcast()
}

fn row(hit: &Hit) -> gtk::Widget {
    let row = gtk::Box::builder()
        .spacing(12)
        .css_classes(["search-row"])
        .build();
    // A symbol is drawn smaller than an app's icon, in the same room.
    let size = match hit.opens {
        Opens::App(_) | Opens::Window(_) => ICON_SIZE,
        Opens::Sum(_) | Opens::Page(_) | Opens::Action(_) => SYMBOL_SIZE,
    };
    let icon = gtk::Image::builder()
        .gicon(&hit.icon)
        .pixel_size(size)
        .width_request(ICON_SIZE)
        .build();
    row.append(&icon);
    // The name, and right after it the mark of an app that runs sandboxed.
    let named = gtk::Box::builder().spacing(6).hexpand(true).build();
    named.append(
        &gtk::Label::builder()
            .label(&hit.title)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build(),
    );
    if let Opens::App(app) = &hit.opens
        && apps::sandboxed(app)
    {
        named.append(&apps::sandbox_mark());
    }
    row.append(&named);
    row.append(
        &gtk::Label::builder()
            .label(gettext(hit.kind))
            .css_classes(["search-kind"])
            .build(),
    );
    row.upcast()
}
