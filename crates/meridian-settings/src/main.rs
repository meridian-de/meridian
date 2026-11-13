//! meridian-settings: the settings of the Meridian session.

mod about;
mod accounts;
mod appearance;
mod applet_sources;
mod applets;
mod arrangement;
mod autostart;
mod behaviour;
mod bluetooth;
mod bus;
mod chooser;
mod connection_details;
mod control_center;
mod cursors;
mod dark_choice;
mod date_time;
mod default_apps;
mod displays;
mod dock;
mod edge_style;
mod fonts;
mod keyboard;
mod meridian;
mod mobile;
mod mobile_network;
mod mouse;
mod multitasking;
mod network;
mod notifications;
mod panel;
mod passwd;
mod passwords;
mod power;
mod privacy;
mod proxy;
mod rows;
mod screen_time;
mod search;
mod shortcuts;
mod sound;
mod streaming;
mod tailscale;
mod themes;
mod users;
mod virtual_networks;
mod wallpapers;
mod wifi;
mod window;
mod window_rules;

use std::{cell::RefCell, rc::Rc};

use gio::prelude::*;
use meridian_toolkit::{App, Display, Sender};

use crate::window::{Message, Settings};

fn main() -> glib::ExitCode {
    meridian_malloc::share_arenas();
    log();
    meridian_i18n::init();
    let application = gio::Application::builder()
        .application_id("org.meridian.Settings")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let shown: Rc<RefCell<Option<Shown>>> = Rc::default();
    let presented = Rc::clone(&shown);
    application.connect_activate(move |application| {
        present(application, &presented, None);
    });
    // `meridian-settings displays` opens at Displays, in the window open
    // already if there is one. `--set-wallpaper` opens nothing.
    application.connect_command_line(move |application, command_line| {
        let arguments = command_line.arguments();
        if arguments
            .get(1)
            .is_some_and(|first| first == "--set-wallpaper")
        {
            let Some(picture) = arguments.get(2) else {
                command_line.printerr_literal("--set-wallpaper needs a picture\n");
                return glib::ExitCode::FAILURE;
            };
            return set_wallpaper(command_line, &command_line.create_file_for_arg(picture));
        }
        let token = glib::VariantDict::new(command_line.platform_data().as_ref())
            .lookup::<String>("activation-token")
            .ok()
            .flatten();
        let Some(sender) = present(application, &shown, token) else {
            command_line.printerr_literal("the settings cannot show their window\n");
            return glib::ExitCode::FAILURE;
        };
        if let Some(page) = arguments.get(1) {
            let page = page.to_string_lossy().into_owned();
            // `meridian-settings panel someone/clock#2` opens an applet's
            // settings over the page it is set on.
            let owner = match page.as_str() {
                "panel" => Some(applets::Owner::Panel),
                "dock" => Some(applets::Owner::Dock),
                _ => None,
            };
            sender.send(Message::Show(page));
            if let (Some(owner), Some(instance)) = (owner, arguments.get(2)) {
                let instance = instance.to_string_lossy().into_owned();
                sender.send(Message::Applets(
                    owner,
                    applets::Message::Settings(instance),
                ));
            }
        }
        glib::ExitCode::SUCCESS
    });
    let ran = application.run();
    // As the window closes, Bluetooth is told to stop looking around.
    bus::flush();
    ran
}

fn set_wallpaper(
    command_line: &gio::ApplicationCommandLine,
    picture: &gio::File,
) -> glib::ExitCode {
    const BACKGROUND: &str = "org.gnome.desktop.background";
    if gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(BACKGROUND, true))
        .is_none()
    {
        command_line.printerr_literal("no background settings are installed\n");
        return glib::ExitCode::FAILURE;
    }
    let kept = picture
        .path()
        .ok_or_else(|| std::io::Error::other("not a local file"))
        .and_then(|path| meridian_themes::add(&path));
    match kept {
        Ok(copy) => {
            let uri = gio::File::for_path(copy).uri();
            wallpapers::set(&gio::Settings::new(BACKGROUND), &uri, &uri);
            gio::Settings::sync();
            glib::ExitCode::SUCCESS
        }
        Err(error) => {
            command_line.printerr_literal(&format!(
                "cannot set {} as the wallpaper: {error}\n",
                picture.uri()
            ));
            glib::ExitCode::FAILURE
        }
    }
}

struct Shown {
    display: Display,
    app: App<Settings>,
}

fn present(
    application: &gio::Application,
    shown: &Rc<RefCell<Option<Shown>>>,
    token: Option<String>,
) -> Option<Sender<Message>> {
    if let Some(shown) = shown.borrow().as_ref() {
        if let Some(surface) = shown.app.wl_surface("settings") {
            shown.display.activate(token, &surface);
        }
        return Some(shown.app.sender());
    }
    let display = match Display::connect() {
        Ok(display) => display,
        Err(error) => {
            tracing::warn!("the settings cannot show their window: {error}");
            return None;
        }
    };
    // Its window gone with the compositor, it ends, to be started again on
    // the next one rather than answer there with no window to show.
    let quit = application.downgrade();
    display.on_lost(move || {
        if let Some(application) = quit.upgrade() {
            application.quit();
        }
    });
    let held = application.hold();
    let app = App::new(&display, |sender| {
        Settings::new(sender, held, display.clone())
    });
    let sender = app.sender();
    sender.send(Message::Outputs(display.outputs().into()));
    let told = sender.clone();
    display.on_outputs(move |outputs| told.send(Message::Outputs(outputs.into())));
    sender.send(Message::Motor(display.motor()));
    let told = sender.clone();
    display.on_motor(move |motor| told.send(Message::Motor(motor)));
    shown.replace(Some(Shown { display, app }));
    let window = Rc::downgrade(shown);
    chooser::over(move || {
        let shown = window.upgrade()?;
        let shown = shown.borrow();
        let shown = shown.as_ref()?;
        shown.display.export(&shown.app.wl_surface("settings")?)
    });
    Some(sender)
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
