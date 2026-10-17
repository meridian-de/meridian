//! meridian-keyboard: the on-screen keyboard. Meridian shows it when a text
//! field wants it and fades it out again; it types into the field through the
//! input method, and as keys where there is none.

mod clipboard;
mod emoji;
mod kept;
mod keys;
mod layout;
mod seat;

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;

fn main() -> glib::ExitCode {
    log();
    meridian_i18n::init();
    gio::resources_register_include!("keyboard.gresource").expect("the resources are built in");
    let application = adw::Application::builder()
        .application_id("org.meridian.Keyboard")
        .build();
    let started: Rc<RefCell<Option<Rc<keys::Keys>>>> = Rc::default();
    application.connect_activate(move |application| {
        if started.borrow().is_some() {
            return;
        }
        if !gtk4_layer_shell::is_supported() {
            tracing::warn!("the compositor does not support wlr-layer-shell");
            return;
        }
        let Some(seat) = seat::Seat::connect() else {
            return;
        };
        std::mem::forget(application.hold());
        meridian_motion::add_timed_style(include_str!("style.css"));
        started.replace(Some(keys::Keys::new(application, seat)));
        meridian_watchdog::ready();
    });
    application.run_with_args::<&str>(&[])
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
