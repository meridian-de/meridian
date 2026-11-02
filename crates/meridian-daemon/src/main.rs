//! meridian-daemon: the session's sound, the desktop's sounds and the
//! displays' brightness on D-Bus, as org.meridian.Daemon, for the top bar,
//! the keys and the shell. D-Bus starts it when first asked.

mod audio;
mod brightness;
mod bus;
mod ddc;
mod external;
mod levels;
mod mixer;
mod picture;
mod sounds;
mod streamed;

use std::{cell::RefCell, rc::Rc};

use gio::{BusNameOwnerFlags, BusType};

use crate::{audio::Audio, brightness::Brightness};

const NAME: &str = "org.meridian.Daemon";

fn main() -> glib::ExitCode {
    meridian_malloc::share_arenas();
    log();
    pipewire::init();
    let main_loop = glib::MainLoop::new(None, false);
    let objects: Rc<RefCell<Vec<Box<dyn std::any::Any>>>> = Rc::default();
    let kept = Rc::clone(&objects);
    let quit = main_loop.clone();
    let owner = gio::bus_own_name(
        BusType::Session,
        NAME,
        BusNameOwnerFlags::NONE,
        move |connection, _| {
            let mut kept = kept.borrow_mut();
            match Brightness::new(&connection) {
                Ok(brightness) => kept.push(Box::new(brightness)),
                Err(error) => tracing::warn!("no brightness: {error}"),
            }
            match Audio::new(&connection) {
                Ok(audio) => kept.push(Box::new(audio)),
                Err(error) => tracing::warn!("no sound: {error}"),
            }
        },
        |_, _| meridian_watchdog::ready(),
        // Another one has the name, or the bus went away.
        move |_, _| quit.quit(),
    );
    main_loop.run();
    gio::bus_unown_name(owner);
    objects.borrow_mut().clear();
    glib::ExitCode::SUCCESS
}

fn settings_if_installed(id: &str) -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?.lookup(id, true)?;
    Some(gio::Settings::new(id))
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
