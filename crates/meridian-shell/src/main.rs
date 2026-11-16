//! meridian-shell: the dock and the top bar of the Meridian session.

mod accent;
mod app_grid;
mod apps;
mod banners;
mod bar;
mod calculator;
mod clipboard_history;
mod color;
mod color_picker;
mod config;
mod control_center;
mod cover;
mod cursor;
mod dock;
mod edge;
mod emoji_picker;
mod graph;
mod gtk_loupe;
mod gtk_theme;
mod kept_settings;
mod low_battery;
mod mobile;
mod monitor;
mod motion;
mod notice;
mod notifications;
mod now_playing;
mod overlays;
mod pairing;
mod picker;
mod power_button;
mod power_menu;
mod program;
mod protocols;
mod question;
mod room;
mod schedule;
mod screenshot;
mod search;
mod search_card;
mod session;
mod sounds;
mod state;
mod streams;
mod system_monitor;
mod wayland;
mod window_buttons;
mod window_menu;

#[cfg(test)]
mod hig;

use std::{cell::Cell, rc::Rc};

use gio::prelude::*;

use crate::{
    accent::Accent,
    apps::Apps,
    clipboard_history::ClipboardHistory,
    color_picker::ColorPicker,
    dock::Dock,
    emoji_picker::EmojiPicker,
    overlays::Overlays,
    question::Questions,
    schedule::{Hours, Schedule},
    screenshot::Screenshots,
    search_card::SearchCard,
    wayland::Wayland,
    window_menu::WindowMenu,
};

/// How many pixels a side the pictures the shell reads from files are kept
/// at most: covers, notifications' pictures and applets' are named by other
/// programs, at any size, and shown a few hundred points across.
const LARGEST_PICTURE: u32 = 1024;

/// What the parts of the shell share.
pub struct Shell {
    /// Where the parts drawn by Meridian's toolkit are shown.
    pub display: meridian_toolkit::Display,
    pub questions: Rc<Questions>,
    pub wayland: Rc<Wayland>,
    pub apps: Rc<Apps>,
    pub screenshots: Rc<Screenshots>,
    pub overlays: Overlays,
    /// How busy the machine is, for every System Monitor.
    pub monitor: Rc<monitor::Monitor>,
    /// What MPRIS players play, for all that shows it.
    pub media: Rc<meridian_media::Players>,
    /// The notification server, its banners, and the notifications the
    /// Control Center lists.
    pub notifications: Rc<notifications::Notifications>,
    pub open_card: control_center::open_card::OpenCard,
    /// Home's cells on a Mobile display, once it is laid out.
    pub home_cells: Cell<Option<app_grid::HomeCells>>,
    /// Whether there is a mobile modem, as the Control Center hears.
    pub modem: Cell<bool>,
    /// Streams from the PCs paired with.
    pub streams: Rc<streams::Streams>,
}

fn dark_style_hours() -> Option<Rc<Schedule>> {
    let interface = motion::settings_if_installed("org.gnome.desktop.interface")?;
    let appearance = motion::appearance()
        .filter(|appearance| motion::has_key(appearance, "dark-style-scheduled"))?;
    let read = appearance.clone();
    let hours: Hours = Box::new(move || {
        read.boolean("dark-style-scheduled")
            .then(|| (read.uint("dark-style-from"), read.uint("dark-style-until")))
    });
    let schedule = Schedule::watch(hours, move |dark| {
        let _ = interface.set_string("color-scheme", if dark { "prefer-dark" } else { "default" });
    });
    let weak = Rc::downgrade(&schedule);
    appearance.connect_changed(None, move |_, _| {
        if let Some(schedule) = weak.upgrade() {
            schedule.look();
        }
    });
    Some(schedule)
}

struct Started {
    _dock: Dock,
    _bar: bar::Bar,
    _banners: banners::Banners,
    _window_menu: Rc<WindowMenu>,
    _clipboard_history: Rc<ClipboardHistory>,
    _color_picker: Rc<ColorPicker>,
    _emoji_picker: Rc<EmojiPicker>,
    _search: Rc<SearchCard>,
    _dark_style_hours: Option<Rc<Schedule>>,
    _accent: Option<Rc<Accent>>,
    _cursor: Option<Rc<cursor::Cursor>>,
    _gtk_theme: Option<Rc<gtk_theme::GtkTheme>>,
    _window_buttons: Option<Rc<window_buttons::WindowButtons>>,
    _sounds: Rc<sounds::Changes>,
    _low_battery: Rc<low_battery::LowBattery>,
    _pairing: Rc<pairing::Pairing>,
    _power_button: Rc<power_button::PowerButton>,
    _power_menu: Rc<power_menu::PowerMenu>,
}

fn main() -> glib::ExitCode {
    meridian_malloc::share_arenas();
    log();
    meridian_i18n::init();
    let application = gio::Application::builder()
        .application_id("org.meridian.Shell")
        .build();
    let started: Rc<std::cell::RefCell<Option<Started>>> = Rc::default();
    let lost = Rc::new(std::cell::Cell::new(false));
    let losing = Rc::clone(&lost);
    application.connect_activate(move |application| {
        if started.borrow().is_some() {
            return;
        }
        let display = match meridian_toolkit::Display::connect() {
            Ok(display) => display,
            Err(error) => {
                tracing::warn!("the shell cannot show its parts: {error}");
                return;
            }
        };
        display.limit_pictures(LARGEST_PICTURE);
        let Some(wayland) = Wayland::new(&display) else {
            tracing::warn!("the shell needs the compositor's globals");
            return;
        };
        {
            let (lost, application) = (Rc::clone(&losing), application.clone());
            display.on_lost(move || {
                lost.set(true);
                application.quit();
            });
        }
        apps::start_from(&display);
        std::mem::forget(application.hold());
        gtk_loupe::keep_hidden();
        let notifications = notifications::Notifications::new(&display);
        let screenshots = Screenshots::new(&display, &wayland, application);
        let questions = Rc::new(Questions::new(&display));
        let shell = Rc::new(Shell {
            streams: streams::Streams::new(Rc::clone(&questions), application),
            questions,
            display,
            screenshots,
            wayland,
            apps: Apps::new(),
            overlays: Overlays::default(),
            monitor: monitor::Monitor::new(),
            media: meridian_media::Players::watch(|| ()),
            notifications,
            open_card: control_center::open_card::OpenCard::default(),
            home_cells: Cell::new(None),
            modem: Cell::new(false),
        });
        started.replace(Some(Started {
            _dock: Dock::install(&shell, application),
            _bar: bar::Bar::install(&shell, application),
            _banners: banners::Banners::install(&shell),
            _window_menu: WindowMenu::new(&shell, application),
            _clipboard_history: ClipboardHistory::new(&shell, application),
            _color_picker: ColorPicker::new(&shell, application),
            _emoji_picker: EmojiPicker::new(&shell, application),
            _search: SearchCard::install(&shell, application),
            _dark_style_hours: dark_style_hours(),
            _accent: Accent::follow(),
            _cursor: cursor::Cursor::follow(),
            _gtk_theme: gtk_theme::GtkTheme::follow(),
            _window_buttons: window_buttons::WindowButtons::follow(&shell),
            _sounds: sounds::Changes::follow(),
            _low_battery: low_battery::LowBattery::follow(),
            _pairing: pairing::Pairing::start(&shell),
            _power_button: power_button::PowerButton::start(application),
            _power_menu: power_menu::PowerMenu::new(&shell, application),
        }));
        let bell = gio::SimpleAction::new("bell", None);
        bell.connect_activate(|_, _| control_center::alerts::ring_bell());
        application.add_action(&bell);
        program::add_actions(application);
        meridian_watchdog::ready();
    });
    let ran = application.run();
    // As the other parts, it ends with status 1 once the compositor is
    // gone, and comes back with the next session.
    if lost.get() {
        glib::ExitCode::FAILURE
    } else {
        ran
    }
}

fn log() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::builder()
                .with_default_directive(tracing_subscriber::filter::LevelFilter::WARN.into())
                .from_env_lossy(),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
}
