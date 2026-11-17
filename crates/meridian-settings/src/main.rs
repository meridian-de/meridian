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
mod bus_gio;
mod config;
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
mod online_accounts;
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

use gio::prelude::*;
use meridian_toolkit::Program;

use crate::window::{Message, Settings};

fn main() -> glib::ExitCode {
    meridian_malloc::share_arenas();
    log();
    meridian_i18n::init();
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    // `--set-wallpaper` opens nothing.
    if arguments
        .first()
        .is_some_and(|first| first == "--set-wallpaper")
    {
        let Some(picture) = arguments.get(1) else {
            eprintln!("--set-wallpaper needs a picture");
            return glib::ExitCode::FAILURE;
        };
        return set_wallpaper(&gio::File::for_commandline_arg(picture));
    }
    let ran = Program::new("org.meridian.Settings")
        .on_arguments(shown)
        .run(|sender, display| {
            sender.send(Message::Outputs(display.outputs().into()));
            let told = sender.clone();
            display.on_outputs(move |outputs| told.send(Message::Outputs(outputs.into())));
            sender.send(Message::Motor(display.motor()));
            let told = sender.clone();
            display.on_motor(move |motor| told.send(Message::Motor(motor)));
            Settings::new(sender, display.clone())
        });
    // As the window closes, Bluetooth is told to stop looking around.
    bus::flush();
    bus_gio::flush();
    ran
}

fn shown(arguments: &[String]) -> Vec<Message> {
    let Some(page) = arguments.first() else {
        return Vec::new();
    };
    let mut shown = vec![Message::Show(page.clone())];
    let owner = match page.as_str() {
        "panel" => Some(applets::Owner::Panel),
        "dock" => Some(applets::Owner::Dock),
        _ => None,
    };
    if let (Some(owner), Some(instance)) = (owner, arguments.get(1)) {
        shown.push(Message::Applets(
            owner,
            applets::Message::Settings(instance.clone()),
        ));
    }
    shown
}

fn set_wallpaper(picture: &gio::File) -> glib::ExitCode {
    let kept = picture
        .path()
        .ok_or_else(|| std::io::Error::other("not a local file"))
        .and_then(|path| meridian_themes::add(&path));
    match kept {
        Ok(copy) => {
            let uri = gio::File::for_path(copy).uri();
            let shown = config::store().update::<meridian_config::groups::Wallpaper>(|wallpaper| {
                wallpaper.show(&uri, &uri);
            });
            match shown {
                Ok(_) => glib::ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("cannot set {} as the wallpaper: {error}", picture.uri());
                    glib::ExitCode::FAILURE
                }
            }
        }
        Err(error) => {
            eprintln!("cannot set {} as the wallpaper: {error}", picture.uri());
            glib::ExitCode::FAILURE
        }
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
