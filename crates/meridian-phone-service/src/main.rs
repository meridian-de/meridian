//! meridian-phone: rings, answers and takes text messages in for the
//! session through `ModemManager`, with no app open, and answers for the
//! phone on the session bus as org.meridian.Phone. Without a modem it waits
//! for one.

mod locked;
mod modem;
mod notices;
mod phone;
mod sound;

use std::{cell::RefCell, rc::Rc};

use gio::{BusNameOwnerFlags, BusType};

fn main() -> glib::ExitCode {
    meridian_malloc::share_arenas();
    log();
    let main_loop = glib::MainLoop::new(None, false);
    let served: Rc<RefCell<Option<Rc<phone::Phone>>>> = Rc::default();
    let kept = Rc::clone(&served);
    let quit = main_loop.clone();
    let failed = main_loop.clone();
    let owner = gio::bus_own_name(
        BusType::Session,
        meridian_phone::NAME,
        BusNameOwnerFlags::NONE,
        move |connection, _| {
            let system = gio::bus_get_sync(BusType::System, gio::Cancellable::NONE)
                .inspect_err(|error| tracing::warn!("no system bus to find a modem on: {error}"))
                .ok();
            match phone::Phone::serve(&connection, system) {
                Ok(phone) => {
                    kept.replace(Some(phone));
                }
                Err(error) => {
                    tracing::error!("cannot put the phone on the bus: {error}");
                    failed.quit();
                }
            }
        },
        |_, _| meridian_watchdog::ready(),
        // Another one has the name, or the bus went away.
        move |_, _| quit.quit(),
    );
    main_loop.run();
    gio::bus_unown_name(owner);
    served.replace(None);
    glib::ExitCode::SUCCESS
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
