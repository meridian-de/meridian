//! meridian-shell: the dock and the top bar of the Meridian session.

mod accent;
mod app_grid;
mod apps;
mod calculator;
mod clipboard_history;
mod color_picker;
mod control_center;
mod cover;
mod cursor;
mod dock;
mod emoji_picker;
mod graph;
mod gtk_loupe;
mod gtk_theme;
mod hover;
mod marquee;
mod menu;
mod monitor;
mod motion;
mod now_playing;
mod overlays;
mod painted;
mod pairing;
mod panel;
mod picker;
mod power_button;
#[cfg(test)]
mod probe;
mod program;
mod protocols;
mod question;
mod reveal;
mod room;
mod schedule;
mod screenshot;
mod search;
mod search_card;
mod session;
mod slide;
mod sounds;
mod swatch;
mod symbol;
mod system_monitor;
mod uncovering;
mod wayland;
mod window_menu;

use gtk::gdk;
use std::rc::Rc;

use adw::prelude::*;

use crate::{
    accent::Accent,
    apps::Apps,
    clipboard_history::ClipboardHistory,
    color_picker::ColorPicker,
    dock::Dock,
    emoji_picker::EmojiPicker,
    overlays::Overlays,
    panel::Panels,
    question::Questions,
    schedule::{Keys, Schedule},
    screenshot::Screenshots,
    search_card::SearchCard,
    wayland::Wayland,
    window_menu::WindowMenu,
};
use meridian_glass::Glass;

/// What the parts of the shell share.
pub struct Shell {
    /// Where the parts drawn by Meridian's toolkit are shown.
    pub display: meridian_toolkit::Display,
    pub questions: Questions,
    pub wayland: Rc<Wayland>,
    pub glass: Rc<Glass>,
    pub apps: Rc<Apps>,
    pub screenshots: Rc<Screenshots>,
    pub overlays: Overlays,
    /// How busy the machine is, for every System Monitor.
    pub monitor: Rc<monitor::Monitor>,
    /// What MPRIS players play, for all that shows it.
    pub media: Rc<meridian_media::Players>,
    _style: Option<gio::Settings>,
}

/// The shell is dark while it is kept dark in Settings, and otherwise in
/// the system's style. Without a settings portal, which libadwaita would
/// learn that style from, it is read from where the portal would.
fn follow_style() -> Option<gio::Settings> {
    let interface = if adw::StyleManager::default().system_supports_color_schemes() {
        None
    } else {
        motion::settings_if_installed("org.gnome.desktop.interface")
    };
    let apply = {
        let interface = interface.clone();
        move || {
            let kept_dark = motion::appearance().is_some_and(|appearance| {
                motion::has_key(&appearance, "shell-dark") && appearance.boolean("shell-dark")
            });
            adw::StyleManager::default().set_color_scheme(match &interface {
                _ if kept_dark => adw::ColorScheme::ForceDark,
                None => adw::ColorScheme::Default,
                Some(interface) if interface.string("color-scheme") == "prefer-dark" => {
                    adw::ColorScheme::ForceDark
                }
                Some(_) => adw::ColorScheme::ForceLight,
            });
        }
    };
    apply();
    if let Some(appearance) = motion::appearance() {
        let apply = apply.clone();
        appearance.connect_changed(Some("shell-dark"), move |_, _| apply());
    }
    if let Some(interface) = &interface {
        interface.connect_changed(Some("color-scheme"), move |_, _| apply());
    }
    interface
}

fn dark_style_hours() -> Option<Rc<Schedule>> {
    let interface = motion::settings_if_installed("org.gnome.desktop.interface")?;
    let keys = Keys {
        scheduled: "dark-style-scheduled",
        from: "dark-style-from",
        until: "dark-style-until",
    };
    let appearance =
        motion::appearance().filter(|appearance| motion::has_key(appearance, keys.scheduled))?;
    Some(Schedule::watch(appearance, keys, move |dark| {
        let _ = interface.set_string("color-scheme", if dark { "prefer-dark" } else { "default" });
    }))
}

struct Started {
    _dock: Rc<Dock>,
    _panels: Rc<Panels>,
    _window_menu: Rc<WindowMenu>,
    _clipboard_history: Rc<ClipboardHistory>,
    _color_picker: Rc<ColorPicker>,
    _emoji_picker: Rc<EmojiPicker>,
    _search: Rc<SearchCard>,
    _dark_style_hours: Option<Rc<Schedule>>,
    _accent: Option<Rc<Accent>>,
    _cursor: Option<Rc<cursor::Cursor>>,
    _gtk_theme: Option<Rc<gtk_theme::GtkTheme>>,
    _sounds: Rc<sounds::Changes>,
    _pairing: Rc<pairing::Pairing>,
    _power_button: Rc<power_button::PowerButton>,
}

fn main() -> glib::ExitCode {
    log();
    meridian_i18n::init();
    gio::resources_register_include!("shell.gresource").expect("the resources are built in");
    let application = adw::Application::builder()
        .application_id("org.meridian.Shell")
        .build();
    let started: Rc<std::cell::RefCell<Option<Started>>> = Rc::default();
    application.connect_activate(move |application| {
        if started.borrow().is_some() {
            return;
        }
        if !gtk4_layer_shell::is_supported() {
            tracing::warn!("the compositor does not support wlr-layer-shell");
            return;
        }
        // Its roundtrip on GTK's connection comes before the shell's Wayland
        // reads that connection on a thread of its own: that thread can take
        // the roundtrip's answer between two of its checks, and leave it
        // waiting for good.
        let glass = Glass::shared();
        let Some(wayland) = gdk::Display::default().as_ref().and_then(Wayland::new) else {
            tracing::warn!("the shell needs a Wayland display");
            return;
        };
        let display = match meridian_toolkit::Display::connect() {
            Ok(display) => display,
            Err(error) => {
                tracing::warn!("the shell cannot show its parts: {error}");
                return;
            }
        };
        std::mem::forget(application.hold());
        gtk_loupe::keep_hidden();
        let style = follow_style();
        menu::load_style();
        picker::load_style();
        program::load_style();
        motion::add_timed_style(include_str!("pointer.css"));
        symbol::load_style();
        system_monitor::load_style();
        now_playing::load_style();
        let shell = Rc::new(Shell {
            questions: Questions::new(&display),
            display,
            screenshots: Screenshots::new(&wayland, &glass, application),
            glass,
            wayland,
            apps: Apps::new(),
            overlays: Overlays::default(),
            monitor: monitor::Monitor::new(),
            media: meridian_media::Players::watch(|| ()),
            _style: style,
        });
        started.replace(Some(Started {
            _dock: Dock::install(&shell, application),
            _panels: Panels::new(&shell, application),
            _window_menu: WindowMenu::new(&shell, application),
            _clipboard_history: ClipboardHistory::new(&shell, application),
            _color_picker: ColorPicker::new(&shell, application),
            _emoji_picker: EmojiPicker::new(&shell, application),
            _search: SearchCard::install(&shell, application),
            _dark_style_hours: dark_style_hours(),
            _accent: shell.glass.accent().and_then(Accent::follow),
            _cursor: cursor::Cursor::follow(),
            _gtk_theme: gtk_theme::GtkTheme::follow(),
            _sounds: sounds::Changes::follow(),
            _pairing: pairing::Pairing::start(&shell),
            _power_button: power_button::PowerButton::start(application),
        }));
        let bell = gio::SimpleAction::new("bell", None);
        bell.connect_activate(|_, _| control_center::alerts::ring_bell());
        application.add_action(&bell);
        meridian_watchdog::ready();
    });
    application.run()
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
