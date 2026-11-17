//! meridian-lock: locks the session, by hand, when idle, before sleep, on
//! switching away and when the session manager asks.

mod call;
mod fingerprint;
mod idle;
mod instance;
mod locker;
mod logind;
mod media;
mod notifications;
mod pam;
mod screen;

use std::{cell::Cell, rc::Rc};

use crate::{
    instance::{Asked, Served},
    locker::Locker,
};

const USAGE: &str = "Usage: meridian-lock [--daemon]

Locks the session until it is unlocked.

  --daemon  Stay running, and lock when idle, before sleep and when the
            session manager asks
";

fn main() -> glib::ExitCode {
    meridian_malloc::share_arenas();
    log();
    // The password typed is held here on its way to PAM.
    meridian_keyring::sys::harden();
    meridian_i18n::init();
    let asked = match std::env::args().nth(1).as_deref() {
        None => Asked::Lock,
        Some("--daemon") => Asked::Daemon,
        Some("--help" | "-h") => {
            print!("{USAGE}");
            return glib::ExitCode::SUCCESS;
        }
        Some(other) => {
            eprint!("meridian-lock: unknown option {other}\n\n{USAGE}");
            return glib::ExitCode::FAILURE;
        }
    };
    let (requesting, requests) = async_channel::unbounded();
    let _bus = match zbus::block_on(instance::serve(requesting)) {
        Ok(Served::Owner(bus)) => Some(bus),
        Ok(Served::Running(bus)) => {
            return match zbus::block_on(instance::ask(&bus, asked)) {
                Ok(()) => glib::ExitCode::SUCCESS,
                Err(message) => {
                    eprintln!("{message}");
                    glib::ExitCode::FAILURE
                }
            };
        }
        Err(error) => {
            tracing::warn!("other starts of meridian-lock cannot reach this one: {error}");
            None
        }
    };
    let display = match meridian_toolkit::Display::connect() {
        Ok(display) => display,
        Err(error) => {
            tracing::error!("cannot show the lock: {error}");
            return glib::ExitCode::FAILURE;
        }
    };
    let running = glib::MainLoop::new(None, false);
    let lost = Rc::new(Cell::new(false));
    let (quit, gone) = (running.clone(), Rc::clone(&lost));
    display.on_lost(move || {
        gone.set(true);
        quit.quit();
    });
    let locker = Locker::new(&running, &display);
    meridian_watchdog::ready();
    match asked {
        Asked::Lock => locker.lock_for(None),
        Asked::Daemon => locker.start_daemon(),
    }
    let answering = glib::spawn_future_local({
        let locker = Rc::downgrade(&locker);
        async move {
            while let Ok(request) = requests.recv().await {
                let Some(locker) = locker.upgrade() else {
                    return;
                };
                match request.asked {
                    Asked::Lock => locker.lock_for(Some(request.answer)),
                    Asked::Daemon => {
                        let _ = request.answer.try_send(locker.become_daemon());
                    }
                }
            }
        }
    });
    running.run();
    answering.abort();
    let failed = locker.exit_status() != 0;
    drop(locker);
    if failed || lost.get() {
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
