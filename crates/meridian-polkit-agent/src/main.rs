//! meridian-polkit-agent: asks for a password when polkitd wants the user
//! at the keyboard to prove who they are, for requests from this login
//! session, and when the keyring or another program asks through the
//! system prompter.

mod agent;
mod authentication;
mod helper;
mod overlay;
mod prompt;
mod prompter;
mod screen;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crate::{agent::Agent, prompter::Prompter, screen::Screen};

fn main() -> glib::ExitCode {
    log();
    // Passwords are typed here, for polkit and for the keyring.
    meridian_keyring::sys::harden();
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
    let screen = Rc::new(Screen::default());
    let agent: Rc<RefCell<Option<Agent>>> = Rc::default();
    let prompter: Rc<RefCell<Option<Prompter>>> = Rc::default();
    // Polkit's agent and the prompter each go on without the other; with
    // neither there is nothing to do.
    let failures = Rc::new(Cell::new(0));
    let fail = {
        let failures = Rc::clone(&failures);
        let main_loop = main_loop.clone();
        move |error: &dyn std::fmt::Display| {
            tracing::warn!("{error}");
            failures.set(failures.get() + 1);
            if failures.get() == 2 {
                main_loop.quit();
            }
        }
    };
    {
        let (agent, screen, fail) = (Rc::clone(&agent), Rc::clone(&screen), fail.clone());
        glib::spawn_future_local(async move {
            match Agent::register(screen).await {
                Ok(registered) => {
                    agent.replace(Some(registered));
                }
                Err(error) => fail(&error),
            }
        });
    }
    {
        let (prompter, screen) = (Rc::clone(&prompter), Rc::clone(&screen));
        glib::spawn_future_local(async move {
            match Prompter::start(screen).await {
                Ok(started) => {
                    prompter.replace(Some(started));
                }
                Err(error) => fail(&error),
            }
        });
    }
    meridian_watchdog::ready();
    main_loop.run();
    agent.replace(None);
    prompter.replace(None);
    if failures.get() == 2 {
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
