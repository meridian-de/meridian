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

use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};

use crate::{
    portal::{Bus, Portal},
    wayland::Wayland,
};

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

    let portal: Rc<RefCell<Option<(Bus, Portal)>>> = Rc::default();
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
    let (exported, failure, failing) = (Rc::clone(&portal), Rc::clone(&failed), main_loop.clone());
    glib::spawn_future_local(async move {
        if let Err(error) = serve(&exported, wayland.as_ref(), display.as_ref()).await {
            tracing::warn!("cannot put the portal on the bus: {error}");
            failure.set(true);
            failing.quit();
        }
    });
    main_loop.run();
    portal.replace(None);
    if failed.get() {
        glib::ExitCode::FAILURE
    } else {
        glib::ExitCode::SUCCESS
    }
}

async fn serve(
    exported: &RefCell<Option<(Bus, Portal)>>,
    wayland: Option<&Rc<Wayland>>,
    display: Option<&meridian_toolkit::Display>,
) -> Result<(), String> {
    let (bus, answering) = Bus::connect().await.map_err(|error| error.to_string())?;
    glib::spawn_future_local(answering);
    let portal = Portal::export(&bus, wayland, display).map_err(|(_, why)| why)?;
    let names = DBusProxy::new(bus.connection())
        .await
        .map_err(|error| error.to_string())?;
    let reply = names
        .request_name(
            portal::BUS_NAME.try_into().expect("the portal's name"),
            RequestNameFlags::DoNotQueue.into(),
        )
        .await
        .map_err(|error| error.to_string())?;
    if reply != RequestNameReply::PrimaryOwner {
        return Err(format!("{} is taken on the session bus", portal::BUS_NAME));
    }
    exported.replace(Some((bus, portal)));
    meridian_watchdog::ready();
    Ok(())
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
