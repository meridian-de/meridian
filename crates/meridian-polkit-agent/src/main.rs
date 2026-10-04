//! meridian-polkit-agent: asks for a password when polkitd wants the user
//! at the keyboard to prove who they are, for requests from this login
//! session.

mod agent;
mod authentication;
mod helper;
mod overlay;

use std::{cell::RefCell, rc::Rc};

use crate::agent::Agent;

fn main() -> glib::ExitCode {
    log();
    meridian_i18n::init();
    if gtk::init().is_err() {
        tracing::warn!("no display to ask for a password on");
        return glib::ExitCode::FAILURE;
    }
    adw::init().expect("libadwaita starts once GTK has");
    if let Some(display) = gtk::gdk::Display::default() {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(include_str!("style.css"));
        // A provider made by hand does not know by itself that less motion
        // is asked for.
        if let Some(settings) = gtk::Settings::default() {
            let reduced = |settings: &gtk::Settings, provider: &gtk::CssProvider| {
                provider.set_prefers_reduced_motion(settings.gtk_interface_reduced_motion());
            };
            reduced(&settings, &provider);
            let provider = provider.clone();
            settings.connect_gtk_interface_reduced_motion_notify(move |settings| {
                reduced(settings, &provider);
            });
        }
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    let main_loop = glib::MainLoop::new(None, false);
    for signal in [nix::libc::SIGTERM, nix::libc::SIGINT] {
        let main_loop = main_loop.clone();
        glib_unix::unix_signal_add_local_once(signal, move || main_loop.quit());
    }
    let agent: Rc<RefCell<Option<Agent>>> = Rc::default();
    let failed = Rc::new(std::cell::Cell::new(false));
    let registering = main_loop.clone();
    let registered = Rc::clone(&agent);
    let failure = Rc::clone(&failed);
    glib::spawn_future_local(async move {
        match Agent::register().await {
            Ok(agent) => {
                registered.replace(Some(agent));
            }
            Err(error) => {
                tracing::warn!("{error}");
                failure.set(true);
                registering.quit();
            }
        }
    });
    main_loop.run();
    agent.replace(None);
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
