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

use std::process::ExitCode;

use meridian_i18n::tr;
use meridian_toolkit::{About, Program};

use crate::window::{Message, Settings};

fn main() -> ExitCode {
    meridian_malloc::share_arenas();
    log();
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    // `--set-wallpaper` opens nothing.
    if arguments
        .first()
        .is_some_and(|first| first == "--set-wallpaper")
    {
        let Some(picture) = arguments.get(1) else {
            eprintln!("--set-wallpaper needs a picture");
            return ExitCode::FAILURE;
        };
        return set_wallpaper(&meridian_desktop::Target::of_argument(
            &picture.to_string_lossy(),
        ));
    }
    let about = About {
        icon: "org.meridian.Settings".to_owned(),
        name: tr!("settings-2"),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        developer: "Meridian".to_owned(),
        license: env!("CARGO_PKG_LICENSE").to_owned(),
        ..About::default()
    };
    let ran = Program::new("org.meridian.Settings")
        .name(tr!("settings-2"))
        .size(960, 680)
        .least(360, 294)
        .about(about)
        .on_arguments(shown)
        .run_on(|sender, display| {
            sender.send(Message::Outputs(display.outputs().into()));
            let told = sender.clone();
            display.on_outputs(move |outputs| told.send(Message::Outputs(outputs.into())));
            sender.send(Message::Motor(display.motor()));
            let told = sender.clone();
            display.on_motor(move |motor| told.send(Message::Motor(motor)));
            Settings::new(sender, Some(display.clone()))
        });
    // As the window closes, Bluetooth is told to stop looking around.
    bus::flush();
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

fn set_wallpaper(picture: &meridian_desktop::Target) -> ExitCode {
    let kept = picture
        .local_path()
        .ok_or_else(|| std::io::Error::other("not a local file"))
        .and_then(|path| meridian_themes::add(&path));
    match kept {
        Ok(copy) => {
            let uri = meridian_desktop::exec::uri_of_path(&copy);
            let shown = config::store().update::<meridian_config::groups::Wallpaper>(|wallpaper| {
                wallpaper.show(&uri, &uri);
            });
            match shown {
                Ok(_) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("cannot set {} as the wallpaper: {error}", picture.uri());
                    ExitCode::FAILURE
                }
            }
        }
        Err(error) => {
            eprintln!("cannot set {} as the wallpaper: {error}", picture.uri());
            ExitCode::FAILURE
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
