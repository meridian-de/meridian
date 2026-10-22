//! xdg-desktop-portal-meridian: the backend xdg-desktop-portal hands the
//! Meridian session's portal calls to.

mod access;
mod clipboard;
mod global_shortcuts;
mod gpu;
mod input_capture;
mod options;
mod params;
mod pipewire;
mod pointer;
mod portal;
mod protocols;
mod question;
mod remote_input;
mod remotedesktop;
mod request;
mod screencast;
mod screenshot;
mod secret;
mod session;
mod settings;
mod sharing;
mod shot;
mod spa;
mod stream;
mod wayland;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crate::{portal::Portal, wayland::Wayland};

fn main() -> glib::ExitCode {
    meridian_malloc::share_arenas();
    log();
    meridian_i18n::init();

    // Settings can be answered without a display, and a session that has
    // not started the compositor yet is exactly when a toolkit asks for it.
    let display = meridian_toolkit::Display::connect()
        .inspect_err(|error| {
            tracing::warn!(
                "no display: the portal can read settings but cannot ask anything: {error}"
            );
        })
        .ok();
    // The toolkit first: it takes the connection the portal may have been
    // started with, and this one then finds the compositor by name.
    let wayland = display.as_ref().and_then(|_| {
        Wayland::connect()
            .inspect_err(|error| {
                tracing::warn!("cannot take pictures of the screen: {error}");
            })
            .ok()
    });
    if let Some(display) = &display {
        question::start(display);
    }

    let main_loop = glib::MainLoop::new(None, false);
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let main_loop = main_loop.clone();
        glib_unix::unix_signal_add_local_once(signal, move || main_loop.quit());
    }

    let portal: Rc<RefCell<Option<Portal>>> = Rc::default();
    let failed = Rc::new(Cell::new(false));
    // The compositor gone, it can ask nothing more: it ends with status 1
    // as the session's other parts do.
    if let Some(display) = &display {
        let (failure, main_loop) = (Rc::clone(&failed), main_loop.clone());
        display.on_lost(move || {
            failure.set(true);
            main_loop.quit();
        });
    }
    let exported = Rc::clone(&portal);
    let (failing, failure) = (main_loop.clone(), Rc::clone(&failed));
    let (losing, loss) = (main_loop.clone(), Rc::clone(&failed));
    let owner = gio::bus_own_name(
        gio::BusType::Session,
        portal::BUS_NAME,
        gio::BusNameOwnerFlags::NONE,
        move |connection, _| match Portal::export(&connection, wayland.as_ref(), display.as_ref()) {
            Ok(portal) => {
                exported.replace(Some(portal));
            }
            Err(error) => {
                tracing::warn!("cannot put the portal on the bus: {error}");
                failure.set(true);
                failing.quit();
            }
        },
        |_, _| meridian_watchdog::ready(),
        move |_, name| {
            tracing::warn!("cannot take {name} on the session bus");
            loss.set(true);
            losing.quit();
        },
    );
    main_loop.run();
    portal.replace(None);
    gio::bus_unown_name(owner);
    if failed.get() {
        glib::ExitCode::FAILURE
    } else {
        glib::ExitCode::SUCCESS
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
