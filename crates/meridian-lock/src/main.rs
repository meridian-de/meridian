//! meridian-lock: locks the session, by hand, when idle, before sleep and
//! when the session manager asks. With --greeter it is the login screen
//! instead, for mdm.

mod battery;
mod face;
mod fingerprint;
mod greeter;
mod idle;
mod keyboard;
mod locker;
mod logind;
mod look;
mod media;
mod notifications;
mod pam;
mod screen;

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;

use crate::locker::Locker;

fn main() -> glib::ExitCode {
    log();
    meridian_i18n::init();
    if std::env::args()
        .skip(1)
        .any(|argument| argument == "--greeter")
    {
        return greeter::run();
    }
    let application = adw::Application::builder()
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
    let started = Rc::clone(&locker);
    application.connect_startup(move |application| {
        if !gtk4_session_lock::is_supported() {
            tracing::warn!("the compositor does not support ext-session-lock-v1");
        }
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
        started.replace(Some(Locker::new(application)));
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
    if failed == 0 {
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
