//! meridian-settings: the settings of the Meridian session.

mod appearance;
mod applet_sources;
mod applets;
mod arrangement;
mod autostart;
mod behaviour;
mod bluetooth;
mod bus;
mod connection_details;
mod control_center;
mod cursors;
mod dark_choice;
mod date_time;
mod default_apps;
mod displays;
mod dock;
mod fonts;
mod keyboard;
mod meridian;
mod mouse;
mod multitasking;
mod network;
mod notifications;
mod passwords;
mod power;
mod privacy;
mod proxy;
mod rows;
mod screen_time;
mod search;
mod shortcuts;
mod sound;
mod tailscale;
mod themes;
mod topbar;
mod virtual_networks;
mod wallpapers;
mod wifi;
mod window;
mod window_rules;

use adw::prelude::*;

fn main() -> glib::ExitCode {
    log();
    meridian_i18n::init();
    gio::resources_register_include!("settings.gresource").expect("the resources are built in");
    let application = adw::Application::builder()
        .application_id("org.meridian.Settings")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    application.connect_startup(|_| {
        // Libadwaita keeps to its own accents; this one lives as long as
        // the app.
        if let Some(display) = gtk::gdk::Display::default() {
            std::mem::forget(meridian_accent::Style::follow(&display));
        }
    });
    application.connect_activate(|application| {
        present(application);
    });
    // `meridian-settings displays` opens at Displays, in the window open
    // already if there is one. `--set-wallpaper` opens nothing.
    application.connect_command_line(|application, command_line| {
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
        let window = present(application);
        if let Some(page) = command_line.arguments().get(1) {
            let page = page.to_string_lossy();
            WidgetExt::activate_action(&window, "win.show-page", Some(&page.to_variant()))
                .unwrap_or_else(|error| {
                    tracing::warn!("no page {page}: {error}");
                });
        }
        glib::ExitCode::SUCCESS
    });
    application.run()
}

fn set_wallpaper(
    command_line: &gio::ApplicationCommandLine,
    picture: &gio::File,
) -> glib::ExitCode {
    let Some(settings) = rows::installed_settings("org.gnome.desktop.background") else {
        command_line.printerr_literal("no background settings are installed\n");
        return glib::ExitCode::FAILURE;
    };
    let kept = picture
        .path()
        .ok_or_else(|| std::io::Error::other("not a local file"))
        .and_then(|path| wallpapers::add(&path));
    match kept {
        Ok(copy) => {
            let uri = gio::File::for_path(copy).uri();
            wallpapers::set(&settings, &uri, &uri);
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

fn present(application: &adw::Application) -> gtk::Window {
    let window = application
        .active_window()
        .unwrap_or_else(|| window::new(application).upcast());
    window.present();
    window
}
