//! Show Apps: the installed apps in a card in the middle of the display, a
//! search field over a column of categories beside the list, walked with the
//! arrow keys and started with Enter or a click. The search also works out
//! sums, and finds open windows and the pages of Settings, each unless turned
//! off. At its foot are the user, and buttons for Settings, locking, logging
//! out and shutting down. It holds the keyboard while it is open, and a click
//! anywhere else but on the dock closes it.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::{
    Shell, apps, calculator,
    glass::Corners,
    motion::{self, Unfold},
    overlays,
    wayland::Rect,
};

const ALL: usize = 0;
const RECENT: usize = 1;
const WIDTH: i32 = 660;
const LIST_HEIGHT: i32 = 380;
const ICON_SIZE: i32 = 40;
const RECENT_COUNT: usize = 12;
/// Its name among the overlays, one open at a time.
pub const OVERLAY: &str = "apps";

const STYLE: &str = include_str!("launcher.css");

const SESSION_BUTTONS: &[(&str, &str, &str)] = &[
    ("settings", "emblem-system-symbolic", "Settings"),
    ("lock", "system-lock-screen-symbolic", "Lock"),
    ("log-out", "system-log-out-symbolic", "Log Out"),
    ("power-off", "system-shutdown-symbolic", "Shut Down"),
];

struct Category {
    name: &'static str,
    icon: &'static str,
    members: &'static [&'static str],
}

const CATEGORIES: &[Category] = &[
    Category {
        name: "All",
        icon: "view-app-grid-symbolic",
        members: &[],
    },
    Category {
        name: "Recent",
        icon: "document-open-recent-symbolic",
        members: &[],
    },
    Category {
        name: "Internet",
        icon: "web-browser-symbolic",
        members: &["Network"],
    },
    Category {
        name: "Media",
        icon: "applications-multimedia-symbolic",
        members: &["AudioVideo", "Audio", "Video"],
    },
    Category {
        name: "Development",
        icon: "applications-engineering-symbolic",
        members: &["Development"],
    },
    Category {
        name: "Games",
        icon: "applications-games-symbolic",
        members: &["Game"],
    },
    Category {
        name: "Graphics",
        icon: "applications-graphics-symbolic",
        members: &["Graphics"],
    },
    Category {
        name: "Office",
        icon: "x-office-document-symbolic",
        members: &["Office"],
    },
    Category {
        name: "Education",
        icon: "applications-science-symbolic",
        members: &["Education", "Science"],
    },
    Category {
        name: "System",
        icon: "applications-system-symbolic",
        members: &["System", "Settings"],
    },
    Category {
        name: "Utilities",
        icon: "applications-utilities-symbolic",
        members: &["Utility"],
    },
];

struct SettingsPage {
    name: &'static str,
    title: &'static str,
    icon: &'static str,
    keywords: &'static str,
}

const SETTINGS_PAGES: &[SettingsPage] = &[
    SettingsPage {
        name: "appearance",
        title: "Appearance",
        icon: "preferences-desktop-appearance-symbolic",
        keywords: "dark light style accent colour color wallpaper background theme icons cursor fonts text glass animations show apps launcher full screen",
    },
    SettingsPage {
        name: "network",
        title: "Network & Bluetooth",
        icon: "network-wireless-symbolic",
        keywords: "wifi wi-fi wireless ethernet wired internet connection password vpn wireguard openvpn bluetooth devices pair headphones",
    },
    SettingsPage {
        name: "displays",
        title: "Displays",
        icon: "video-display-symbolic",
        keywords: "monitors screens resolution scale refresh rate brightness arrangement night light warm",
    },
    SettingsPage {
        name: "sound",
        title: "Sound",
        icon: "audio-speakers-symbolic",
        keywords: "volume audio speakers headphones microphone output input apps alerts bell louder",
    },
    SettingsPage {
        name: "notifications",
        title: "Notifications",
        icon: "preferences-system-notifications-symbolic",
        keywords: "do not disturb banners alerts sounds apps lock screen",
    },
    SettingsPage {
        name: "panel",
        title: "Panel",
        icon: "go-top-symbolic",
        keywords: "top bar clock date tray",
    },
    SettingsPage {
        name: "dock",
        title: "Dock",
        icon: "user-bookmarks-symbolic",
        keywords: "icons auto-hide magnification show apps launcher downloads trash folders",
    },
    SettingsPage {
        name: "keyboard",
        title: "Keyboard",
        icon: "input-keyboard-symbolic",
        keywords: "layouts input sources language repeat compose",
    },
    SettingsPage {
        name: "shortcuts",
        title: "Keyboard Shortcuts",
        icon: "preferences-desktop-keyboard-shortcuts-symbolic",
        keywords: "keys bindings hotkeys",
    },
    SettingsPage {
        name: "mouse",
        title: "Mouse & Touchpad",
        icon: "input-mouse-symbolic",
        keywords: "pointer speed scrolling tap click",
    },
    SettingsPage {
        name: "multitasking",
        title: "Multitasking",
        icon: "preferences-desktop-multitasking-symbolic",
        keywords: "workspaces switcher alt tab",
    },
    SettingsPage {
        name: "behaviour",
        title: "Behaviour",
        icon: "preferences-system-symbolic",
        keywords: "windows tiling snap layouts overview hot corner screenshots frame rate",
    },
    SettingsPage {
        name: "window-rules",
        title: "Window Rules",
        icon: "focus-windows-symbolic",
        keywords: "apps windows workspace size position opacity always on top",
    },
    SettingsPage {
        name: "power",
        title: "Power",
        icon: "power-profile-balanced-symbolic",
        keywords: "energy mode performance balanced saver battery percentage screen lock blank idle password",
    },
    SettingsPage {
        name: "screen-time",
        title: "Screen Time",
        icon: "preferences-system-time-symbolic",
        keywords: "usage apps hours week",
    },
    SettingsPage {
        name: "default-apps",
        title: "Default Apps",
        icon: "application-x-addon-symbolic",
        keywords: "browser web mail calendar music video photos files editor terminal open with",
    },
    SettingsPage {
        name: "date-time",
        title: "Date & Time",
        icon: "preferences-system-time-symbolic",
        keywords: "clock time zone timezone network ntp calendar day",
    },
    SettingsPage {
        name: "autostart",
        title: "Autostart",
        icon: "system-run-symbolic",
        keywords: "startup login start apps programs",
    },
];

struct Hit {
    found: Found,
    title: String,
    about: String,
    icon: gio::Icon,
}

enum Found {
    Sum(String),
    Window(u32),
    Page(&'static str),
}

pub(crate) struct Searchable {
    name: String,
    haystack: String,
    categories: String,
}

impl Searchable {
    pub(crate) fn of(app: &gio_unix::DesktopAppInfo) -> Option<(String, Self)> {
        let id = gio::prelude::AppInfoExt::id(app)?.to_string();
        let mut haystack = String::new();
        for part in [
            app.generic_name().map(|text| text.to_string()),
            gio::prelude::AppInfoExt::description(app).map(|text| text.to_string()),
            Some(
                gio::prelude::AppInfoExt::executable(app)
                    .display()
                    .to_string(),
            ),
            Some(id.clone()),
        ]
        .into_iter()
        .flatten()
        .chain(app.keywords().iter().map(ToString::to_string))
        {
            haystack.push_str(&part.to_lowercase());
            haystack.push('\n');
        }
        Some((
            id,
            Self {
                name: gio::prelude::AppInfoExt::name(app).to_lowercase(),
                haystack,
                categories: format!(";{};", app.categories().unwrap_or_default()),
            },
        ))
    }

    pub(crate) fn in_category(&self, category: &str) -> bool {
        self.categories.contains(&format!(";{category};"))
    }

    pub(crate) fn rank(&self, text: &str) -> Option<u8> {
        if self.name.starts_with(text) {
            Some(0)
        } else if self.name.contains(text) {
            Some(1)
        } else if self.haystack.contains(text) {
            Some(2)
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Query {
    category: usize,
    text: String,
    recent: Vec<String>,
    apps: HashMap<String, Searchable>,
}

impl Query {
    fn rank(&self, id: &str) -> u8 {
        self.apps
            .get(id)
            .and_then(|app| app.rank(&self.text))
            .unwrap_or(3)
    }

    fn place_in_recent(&self, id: &str) -> usize {
        self.recent
            .iter()
            .position(|kept| kept == id)
            .unwrap_or(self.recent.len())
    }

    fn shows(&self, id: &str) -> bool {
        if !self.text.is_empty() && self.rank(id) > 2 {
            return false;
        }
        match self.category {
            ALL => true,
            RECENT => self.place_in_recent(id) < self.recent.len(),
            category => self.apps.get(id).is_some_and(|app| {
                CATEGORIES[category]
                    .members
                    .iter()
                    .any(|member| app.categories.contains(&format!(";{member};")))
            }),
        }
    }
}

pub struct Launcher {
    shell: Rc<Shell>,
    settings: Option<gio::Settings>,
    window: gtk::Window,
    card: gtk::Box,
    search: gtk::SearchEntry,
    scrolled: gtk::ScrolledWindow,
    list: gtk::ListView,
    selection: gtk::SingleSelection,
    store: gio::ListStore,
    sums: gio::ListStore,
    windows: gio::ListStore,
    pages: gio::ListStore,
    filter: gtk::CustomFilter,
    sorter: gtk::CustomSorter,
    category_buttons: Vec<gtk::ToggleButton>,
    session_buttons: Vec<gtk::Button>,
    query: Rc<RefCell<Query>>,
    stale: Cell<bool>,
    unfold: Unfold,
    hiding: Rc<RefCell<Option<glib::SourceId>>>,
}

fn id_of(item: &glib::Object) -> String {
    item.downcast_ref::<gio_unix::DesktopAppInfo>()
        .and_then(gio::prelude::AppInfoExt::id)
        .map(|id| id.to_string())
        .unwrap_or_default()
}

impl Launcher {
    /// `settings` is `org.meridian.dock`, where the apps started from it last
    /// are kept.
    pub fn new(
        shell: &Rc<Shell>,
        application: &adw::Application,
        settings: Option<&gio::Settings>,
    ) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let window = gtk::Window::builder()
            .application(application)
            .title("Apps")
            .css_classes(["launcher"])
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("launcher"));
        window.set_layer(Layer::Overlay);
        // All of the display, bar and dock too, so that the card is in its
        // middle and a click anywhere but on it or the dock closes it.
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);

        let query: Rc<RefCell<Query>> = Rc::default();
        let store = gio::ListStore::new::<gio_unix::DesktopAppInfo>();
        let filter = filter_for(&query);
        let sorter = sorter_for(&query);
        let apps = gtk::SortListModel::new(
            Some(gtk::FilterListModel::new(
                Some(store.clone()),
                Some(filter.clone()),
            )),
            Some(sorter.clone()),
        );
        let (found, [sums, windows, pages]) = around(apps);
        let selection = gtk::SingleSelection::builder()
            .model(&found)
            .autoselect(false)
            .can_unselect(true)
            .build();
        let list = gtk::ListView::builder()
            .model(&selection)
            .factory(&row_factory())
            .single_click_activate(true)
            .css_classes(["launcher-list"])
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .height_request(LIST_HEIGHT)
            .child(&list)
            .build();
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search apps…")
            // Filtering is cheap, and Enter starts what the list shows.
            .search_delay(0)
            .css_classes(["launcher-search"])
            .build();
        let (categories, category_buttons) = category_column();
        let card = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["launcher-card"])
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .width_request(WIDTH)
            .build();
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        scrolled.set_hexpand(true);
        body.append(&categories);
        body.append(&scrolled);
        let (foot, session_buttons) = foot();
        let inside = gtk::Box::new(gtk::Orientation::Vertical, 0);
        inside.append(&search);
        inside.append(&body);
        inside.append(&foot);
        card.append(&inside);
        window.set_child(Some(&card));
        let unfold = Unfold::new(&card, &inside);
        unfold.set(false);

        let launcher = Rc::new(Self {
            shell: Rc::clone(shell),
            settings: settings.cloned(),
            unfold,
            window,
            card,
            search,
            scrolled,
            list,
            selection,
            store,
            sums,
            windows,
            pages,
            filter,
            sorter,
            category_buttons,
            session_buttons,
            query,
            stale: Cell::new(true),
            hiding: Rc::default(),
        });
        shell.glass.make(&launcher.card, Corners::Radius(24), 4);
        launcher.connect(shell);
        launcher
    }

    fn connect(self: &Rc<Self>, shell: &Rc<Shell>) {
        let weak = Rc::downgrade(self);
        shell.apps.connect_changed(move || {
            if let Some(launcher) = weak.upgrade() {
                launcher.stale.set(true);
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |search| {
            if let Some(launcher) = weak.upgrade() {
                launcher.query.borrow_mut().text = search.text().to_lowercase();
                launcher.refilter();
            }
        });
        for (index, button) in self.category_buttons.iter().enumerate() {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(launcher) = weak.upgrade() {
                    launcher.pick(index);
                }
            });
        }
        for button in &self.session_buttons {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                if let Some(launcher) = weak.upgrade() {
                    launcher.close();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.list.connect_activate(move |_, position| {
            if let Some(launcher) = weak.upgrade() {
                launcher.start_at(position);
            }
        });

        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(launcher) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            match key {
                gdk::Key::Escape => launcher.close(),
                gdk::Key::Down => launcher.move_by(1),
                gdk::Key::Up => launcher.move_by(-1),
                gdk::Key::Return | gdk::Key::KP_Enter => {
                    launcher.start_at(launcher.selection.selected());
                }
                gdk::Key::Tab | gdk::Key::ISO_Left_Tab => {
                    launcher.next_category(key == gdk::Key::Tab);
                }
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(keys);

        let outside = gtk::GestureClick::builder().button(0).build();
        let weak = Rc::downgrade(self);
        outside.connect_pressed(move |_, _, x, y| {
            let Some(launcher) = weak.upgrade() else {
                return;
            };
            let inside = launcher
                .card
                .compute_bounds(&launcher.window)
                .is_some_and(|card| {
                    card.contains_point(&gtk::graphene::Point::new(x as f32, y as f32))
                });
            if !inside {
                launcher.close();
            }
        });
        self.window.add_controller(outside);
    }

    pub fn shown(&self) -> bool {
        self.window.is_visible() && self.hiding.borrow().is_none()
    }

    /// Opens it on `monitor`, or closes it when it is open. Clicks on
    /// `spared`, in the monitor's own coordinates, reach what is under it:
    /// the dock.
    pub fn toggle(self: &Rc<Self>, monitor: Option<&gdk::Monitor>, spared: Rect) {
        if self.shown() {
            self.close();
        } else {
            self.open(monitor, spared);
        }
    }

    fn open(self: &Rc<Self>, monitor: Option<&gdk::Monitor>, spared: Rect) {
        if let Some(hiding) = self.hiding.take() {
            hiding.remove();
        }
        let weak = Rc::downgrade(self);
        self.shell.overlays.opening(OVERLAY, move || {
            if let Some(launcher) = weak.upgrade() {
                launcher.close();
            }
        });
        self.fill();
        self.window.set_monitor(monitor);
        self.search.set_text("");
        self.pick(ALL);
        self.window.present();
        overlays::hold(&self.window);
        // The dock stays under the pointer, so its icons do not shrink as
        // the card opens and grow again as it closes.
        if let (Some(monitor), Some(surface)) = (monitor, self.window.surface()) {
            let area = monitor.geometry();
            let input = gtk::cairo::Region::create_rectangle(&gtk::cairo::RectangleInt::new(
                0,
                0,
                area.width(),
                area.height(),
            ));
            let _ = input.subtract_rectangle(&gtk::cairo::RectangleInt::new(
                spared.x,
                spared.y,
                spared.width,
                spared.height,
            ));
            surface.set_input_region(Some(&input));
        }
        self.search.grab_focus();
        // Once drawn as it starts, so that it comes in from there.
        self.card.add_tick_callback(|card, _| {
            card.add_css_class("shown");
            glib::ControlFlow::Break
        });
        self.unfold.to(true, motion::UNFOLD_MSEC, || ());
    }

    /// Fades it away.
    pub fn close(&self) {
        if !self.shown() {
            return;
        }
        self.shell.overlays.closed(OVERLAY);
        self.card.remove_css_class("shown");
        self.unfold.to(false, motion::FOLD_MSEC, || ());
        overlays::let_through(&self.window);
        let (window, hiding) = (self.window.clone(), Rc::clone(&self.hiding));
        let timeout = glib::timeout_add_local_once(
            std::time::Duration::from_millis(u64::from(motion::at_speed(motion::FOLD_MSEC))),
            move || {
                hiding.take();
                window.set_visible(false);
            },
        );
        self.hiding.replace(Some(timeout));
    }

    fn fill(&self) {
        let recent = self.recent();
        if self.stale.replace(false) {
            self.list_apps();
        }
        let mut query = self.query.borrow_mut();
        query.recent = recent;
        for (index, button) in self.category_buttons.iter().enumerate() {
            let used = match index {
                ALL => true,
                RECENT => !query.recent.is_empty(),
                index => query.apps.values().any(|app| {
                    CATEGORIES[index]
                        .members
                        .iter()
                        .any(|member| app.categories.contains(&format!(";{member};")))
                }),
            };
            button.set_visible(used);
        }
    }

    fn list_apps(&self) {
        let apps: Vec<gio_unix::DesktopAppInfo> = gio::AppInfo::all()
            .into_iter()
            .filter(gio::prelude::AppInfoExt::should_show)
            .filter_map(|app| app.downcast().ok())
            .collect();
        let mut query = self.query.borrow_mut();
        query.apps = apps.iter().filter_map(Searchable::of).collect();
        drop(query);
        self.store.remove_all();
        self.store.extend_from_slice(&apps);
    }

    fn pick(&self, category: usize) {
        self.query.borrow_mut().category = category;
        for (index, button) in self.category_buttons.iter().enumerate() {
            button.set_active(index == category);
        }
        self.refilter();
    }

    fn next_category(&self, forward: bool) {
        let count = CATEGORIES.len();
        let mut next = self.query.borrow().category;
        loop {
            next = if forward {
                (next + 1) % count
            } else {
                (next + count - 1) % count
            };
            if self.category_buttons[next].is_visible() {
                break;
            }
        }
        self.pick(next);
    }

    fn refilter(&self) {
        self.find();
        self.filter.changed(gtk::FilterChange::Different);
        self.sorter.changed(gtk::SorterChange::Different);
        self.selection.set_selected(gtk::INVALID_LIST_POSITION);
        self.move_by(1);
        self.scrolled.vadjustment().set_value(0.0);
    }

    fn finds(&self, key: &str) -> bool {
        self.settings
            .as_ref()
            .is_none_or(|settings| !motion::has_key(settings, key) || settings.boolean(key))
    }

    fn find(&self) {
        let (text, all) = {
            let query = self.query.borrow();
            (query.text.clone(), query.category == ALL)
        };
        let searched = all && !text.trim().is_empty();
        let sum = (searched && self.finds("launcher-calculator"))
            .then(|| calculator::evaluate(&text))
            .flatten()
            .map(|value| {
                let result = calculator::written(value);
                Hit {
                    title: format!("= {result}"),
                    about: "Enter copies it".to_owned(),
                    icon: gio::ThemedIcon::new("accessories-calculator-symbolic").upcast(),
                    found: Found::Sum(result),
                }
            });
        show_hits(&self.sums, sum);

        let windows = if searched && self.finds("launcher-windows") {
            self.shell.wayland.windows()
        } else {
            Vec::new()
        };
        show_hits(
            &self.windows,
            windows
                .into_iter()
                .filter(|window| {
                    window.title.to_lowercase().contains(&text)
                        || window.app_id.to_lowercase().contains(&text)
                })
                .map(|window| {
                    let app = self.shell.apps.for_app_id(&window.app_id);
                    Hit {
                        about: app.as_ref().map_or_else(
                            || window.app_id.clone(),
                            |app| gio::prelude::AppInfoExt::name(app).to_string(),
                        ),
                        icon: app
                            .and_then(|app| gio::prelude::AppInfoExt::icon(&app))
                            .unwrap_or_else(|| {
                                gio::ThemedIcon::new("application-x-executable").upcast()
                            }),
                        title: window.title,
                        found: Found::Window(window.id),
                    }
                }),
        );

        let pages = if searched && self.finds("launcher-settings") {
            SETTINGS_PAGES
        } else {
            &[]
        };
        show_hits(
            &self.pages,
            pages
                .iter()
                .filter(|page| {
                    page.title.to_lowercase().contains(&text) || page.keywords.contains(&text)
                })
                .map(|page| Hit {
                    found: Found::Page(page.name),
                    title: page.title.to_owned(),
                    about: "Settings".to_owned(),
                    icon: gio::ThemedIcon::new(page.icon).upcast(),
                }),
        );
    }

    fn move_by(&self, by: i32) {
        let count = self.selection.n_items();
        if count == 0 {
            return;
        }
        let selected = self.selection.selected();
        let next = if selected == gtk::INVALID_LIST_POSITION {
            if by > 0 { 0 } else { count - 1 }
        } else {
            selected.saturating_add_signed(by).min(count - 1)
        };
        self.selection.set_selected(next);
        self.list.scroll_to(next, gtk::ListScrollFlags::NONE, None);
    }

    fn start_at(&self, position: u32) {
        let Some(item) = self.selection.item(position) else {
            return;
        };
        if let Some(hit) = item.downcast_ref::<glib::BoxedAnyObject>() {
            let display = WidgetExt::display(&self.window);
            match &hit.borrow::<Hit>().found {
                Found::Sum(result) => display.clipboard().set_text(result),
                Found::Window(id) => self.shell.wayland.activate(*id),
                Found::Page(page) => apps::open_settings_page(page, &display),
            }
            self.close();
            return;
        }
        let Ok(app) = item.downcast::<gio_unix::DesktopAppInfo>() else {
            return;
        };
        crate::apps::launch(&app, false, &WidgetExt::display(&self.window));
        if let Some(settings) = &self.settings {
            remember_started(settings, &app);
        }
        self.close();
    }

    fn recent(&self) -> Vec<String> {
        self.settings.as_ref().map_or_else(Vec::new, recent)
    }
}

pub(crate) fn shared_category(first: &Searchable, second: &Searchable) -> Option<&'static str> {
    CATEGORIES[RECENT + 1..]
        .iter()
        .find(|category| {
            category
                .members
                .iter()
                .any(|member| first.in_category(member) && second.in_category(member))
        })
        .map(|category| category.name)
}

fn recent(settings: &gio::Settings) -> Vec<String> {
    settings
        .strv("launcher-recent")
        .iter()
        .map(ToString::to_string)
        .collect()
}

pub(crate) fn remember_started(settings: &gio::Settings, app: &gio_unix::DesktopAppInfo) {
    let Some(id) = gio::prelude::AppInfoExt::id(app) else {
        return;
    };
    let mut last = recent(settings);
    last.retain(|kept| *kept != id);
    last.insert(0, id.to_string());
    last.truncate(RECENT_COUNT);
    let last: Vec<&str> = last.iter().map(String::as_str).collect();
    let _ = settings.set_strv("launcher-recent", last);
}

fn category_column() -> (gtk::Box, Vec<gtk::ToggleButton>) {
    let column = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .css_classes(["launcher-categories"])
        .build();
    let buttons = CATEGORIES
        .iter()
        .map(|category| {
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            content.append(&gtk::Image::from_icon_name(category.icon));
            content.append(&gtk::Label::new(Some(category.name)));
            let button = gtk::ToggleButton::builder()
                .child(&content)
                .css_classes(["launcher-category"])
                .focusable(false)
                .build();
            column.append(&button);
            button
        })
        .collect();
    (column, buttons)
}

fn foot() -> (gtk::Box, Vec<gtk::Button>) {
    let real_name = glib::real_name().to_string_lossy().into_owned();
    let name = if real_name.is_empty() || real_name == "Unknown" {
        glib::user_name().to_string_lossy().into_owned()
    } else {
        real_name
    };
    let foot = gtk::Box::builder()
        .spacing(10)
        .css_classes(["launcher-foot"])
        .build();
    foot.append(&adw::Avatar::new(28, Some(&name), true));
    foot.append(
        &gtk::Label::builder()
            .label(&name)
            .hexpand(true)
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["launcher-user"])
            .build(),
    );
    let buttons = SESSION_BUTTONS
        .iter()
        .map(|&(action, icon, name)| {
            let button = gtk::Button::builder()
                .icon_name(icon)
                .tooltip_text(name)
                .action_name(format!("app.{action}"))
                .focusable(false)
                .css_classes(["launcher-session"])
                .build();
            foot.append(&button);
            button
        })
        .collect();
    (foot, buttons)
}

fn around(apps: gtk::SortListModel) -> (gtk::FlattenListModel, [gio::ListStore; 3]) {
    let hits = gio::ListStore::new::<glib::BoxedAnyObject>;
    let (sums, windows, pages) = (hits(), hits(), hits());
    let parts = gio::ListStore::new::<gio::ListModel>();
    parts.extend_from_slice(&[
        sums.clone().upcast::<gio::ListModel>(),
        apps.upcast(),
        windows.clone().upcast(),
        pages.clone().upcast(),
    ]);
    (
        gtk::FlattenListModel::new(Some(parts)),
        [sums, windows, pages],
    )
}

fn show_hits(store: &gio::ListStore, hits: impl IntoIterator<Item = Hit>) {
    let hits: Vec<glib::BoxedAnyObject> = hits.into_iter().map(glib::BoxedAnyObject::new).collect();
    store.splice(0, store.n_items(), &hits);
}

fn filter_for(query: &Rc<RefCell<Query>>) -> gtk::CustomFilter {
    let query = Rc::clone(query);
    gtk::CustomFilter::new(move |item| query.borrow().shows(&id_of(item)))
}

fn sorter_for(query: &Rc<RefCell<Query>>) -> gtk::CustomSorter {
    let query = Rc::clone(query);
    gtk::CustomSorter::new(move |a, b| {
        let query = query.borrow();
        let (a, b) = (id_of(a), id_of(b));
        let by_rank = if query.text.is_empty() {
            std::cmp::Ordering::Equal
        } else {
            query.rank(&a).cmp(&query.rank(&b))
        };
        let by_recent = if query.category == RECENT {
            query.place_in_recent(&a).cmp(&query.place_in_recent(&b))
        } else {
            std::cmp::Ordering::Equal
        };
        let name = |id: &str| query.apps.get(id).map(|app| app.name.as_str());
        by_rank
            .then(by_recent)
            .then_with(|| name(&a).cmp(&name(&b)))
            .into()
    })
}

fn row_factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let icon = gtk::Image::builder().pixel_size(ICON_SIZE).build();
        let name = gtk::Label::builder()
            .css_classes(["launcher-name"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let description = gtk::Label::builder()
            .css_classes(["launcher-description"])
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .build();
        text.append(&name);
        text.append(&description);
        let badge = gtk::Image::builder()
            .icon_name("package-x-generic-symbolic")
            .tooltip_text("Flatpak")
            .css_classes(["launcher-badge"])
            .build();
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.append(&icon);
        row.append(&text);
        row.append(&badge);
        item.set_child(Some(&row));
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
            return;
        };
        let (Some(shown), Some(row)) = (item.item(), item.child()) else {
            return;
        };
        let (gicon, title, about, flatpak) = if let Some(app) =
            shown.downcast_ref::<gio_unix::DesktopAppInfo>()
        {
            let about = app
                .generic_name()
                .map(|text| text.to_string())
                .or_else(|| gio::prelude::AppInfoExt::description(app).map(|text| text.to_string()))
                .unwrap_or_default();
            (
                gio::prelude::AppInfoExt::icon(app),
                gio::prelude::AppInfoExt::name(app).to_string(),
                about,
                app.filename()
                    .is_some_and(|path| path.to_string_lossy().contains("/flatpak/exports/")),
            )
        } else if let Some(hit) = shown.downcast_ref::<glib::BoxedAnyObject>() {
            let hit = hit.borrow::<Hit>();
            (
                Some(hit.icon.clone()),
                hit.title.clone(),
                hit.about.clone(),
                false,
            )
        } else {
            return;
        };
        let mut parts = std::iter::successors(row.first_child(), gtk::Widget::next_sibling);
        let (Some(icon), Some(text), Some(badge)) = (parts.next(), parts.next(), parts.next())
        else {
            return;
        };
        if let Some(icon) = icon.downcast_ref::<gtk::Image>() {
            match gicon {
                Some(gicon) => icon.set_from_gicon(&gicon),
                None => icon.set_icon_name(Some("application-x-executable")),
            }
        }
        let mut labels = std::iter::successors(text.first_child(), gtk::Widget::next_sibling)
            .filter_map(|label| label.downcast::<gtk::Label>().ok());
        if let (Some(name), Some(description)) = (labels.next(), labels.next()) {
            name.set_text(&title);
            description.set_visible(!about.is_empty());
            description.set_text(&about);
        }
        badge.set_visible(flatpak);
    });
    factory
}
