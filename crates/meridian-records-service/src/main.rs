//! meridian-records: keeps the session's contacts, calls, messages and
//! calendars, syncs them with online accounts, and answers for them on the
//! session bus, as org.meridian.Records. D-Bus starts it when first asked.

mod bus;
mod dav;
mod discover;
mod grants;
mod imap;
mod mail;
mod net;
mod notices;
mod occur;
mod secret;
mod smtp;
mod store;
mod sync;

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use gio::{BusNameOwnerFlags, BusType};

fn main() -> glib::ExitCode {
    meridian_malloc::share_arenas();
    log();
    // The one set of ciphers TLS here uses, to servers and over HTTP alike.
    let _ = rustls::crypto::ring::default_provider().install_default();
    // Tests keep the records in a folder of their own.
    let folder = std::env::var_os("MERIDIAN_RECORDS_DIR").map_or_else(store::folder, PathBuf::from);
    let store = match store::Store::open(&folder) {
        Ok(store) => store,
        Err(error) => {
            tracing::error!("cannot open the records in {}: {error:?}", folder.display());
            return glib::ExitCode::FAILURE;
        }
    };
    let main_loop = glib::MainLoop::new(None, false);
    let store = RefCell::new(Some(store));
    let served: Rc<RefCell<Option<Rc<bus::Records>>>> = Rc::default();
    let kept = Rc::clone(&served);
    let quit = main_loop.clone();
    let failed = main_loop.clone();
    let owner = gio::bus_own_name(
        BusType::Session,
        meridian_records::NAME,
        BusNameOwnerFlags::NONE,
        move |connection, _| {
            let Some(store) = store.take() else {
                return;
            };
            match bus::Records::serve(&connection, store) {
                Ok(records) => {
                    kept.replace(Some(records));
                }
                Err(error) => {
                    tracing::error!("cannot put the records on the bus: {error}");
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
