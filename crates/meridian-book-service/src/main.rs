//! meridian-book: keeps the session's contacts, calls and messages and
//! answers for them on the session bus, as org.meridian.Book. D-Bus starts
//! it when first asked.

mod access;
mod bus;
mod store;

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use gio::{BusNameOwnerFlags, BusType};

fn main() -> glib::ExitCode {
    meridian_malloc::share_arenas();
    log();
    // Tests keep the book in a folder of their own.
    let folder = std::env::var_os("MERIDIAN_BOOK_DIR").map_or_else(store::folder, PathBuf::from);
    let store = match store::Store::open(&folder) {
        Ok(store) => store,
        Err(error) => {
            tracing::error!("cannot open the book in {}: {error:?}", folder.display());
            return glib::ExitCode::FAILURE;
        }
    };
    let main_loop = glib::MainLoop::new(None, false);
    let store = RefCell::new(Some(store));
    let served: Rc<RefCell<Option<Rc<bus::Book>>>> = Rc::default();
    let kept = Rc::clone(&served);
    let quit = main_loop.clone();
    let failed = main_loop.clone();
    let owner = gio::bus_own_name(
        BusType::Session,
        meridian_book::NAME,
        BusNameOwnerFlags::NONE,
        move |connection, _| {
            let Some(store) = store.take() else {
                return;
            };
            match bus::Book::serve(&connection, store) {
                Ok(book) => {
                    kept.replace(Some(book));
                }
                Err(error) => {
                    tracing::error!("cannot put the book on the bus: {error}");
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
