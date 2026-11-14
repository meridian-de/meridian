//! meridian-lock: locks the session, by hand, when idle, before sleep, on
//! switching away and when the session manager asks.

mod call;
mod fingerprint;
mod idle;
mod locker;
mod logind;
mod media;
mod notifications;
mod pam;
mod screen;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use gio::prelude::*;

use crate::locker::Locker;

fn main() -> glib::ExitCode {
    meridian_malloc::share_arenas();
    log();
    // The password typed is held here on its way to PAM.
    meridian_keyring::sys::harden();
    meridian_i18n::init();
    let application = gio::Application::builder()
        .application_id("org.meridian.Lock")
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    application.add_main_option(
        "daemon",
        glib::Char::from(0),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        "Stay running, and lock when idle, before sleep and when the session manager asks",
        None,
    );
    let locker: Rc<RefCell<Option<Rc<Locker>>>> = Rc::default();
    let lost = Rc::new(Cell::new(false));
    let (started, gone) = (Rc::clone(&locker), Rc::clone(&lost));
    application.connect_startup(move |application| {
        let display = match meridian_toolkit::Display::connect() {
            Ok(display) => display,
            Err(error) => {
                tracing::error!("cannot show the lock: {error}");
                gone.set(true);
                return;
            }
        };
        let (quit, gone) = (application.downgrade(), Rc::clone(&gone));
        display.on_lost(move || {
            gone.set(true);
            if let Some(application) = quit.upgrade() {
                application.quit();
            }
        });
        started.replace(Some(Locker::new(application, &display)));
        meridian_watchdog::ready();
    });
    let asked = Rc::clone(&locker);
    application.connect_command_line(move |_, invocation| {
        asked
            .borrow()
            .clone()
            .map_or(glib::ExitCode::FAILURE, |locker| locker.handle(invocation))
    });
    let status = application.run();
    let failed = locker.take().map_or(0, |locker| locker.exit_status());
    if failed == 0 && !lost.get() {
        status
    } else {
        glib::ExitCode::FAILURE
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
