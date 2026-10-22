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

use meridian_toolkit::{App, Display};

use crate::{
    agent::Agent,
    overlay::{Message, Overlay},
    prompter::Prompter,
    screen::Screen,
};

fn main() -> glib::ExitCode {
    meridian_malloc::share_arenas();
    log();
    // Passwords are typed here, for polkit and for the keyring.
    meridian_keyring::sys::harden();
    meridian_i18n::init();
    let display = match Display::connect() {
        Ok(display) => display,
        Err(error) => {
            tracing::warn!("no display to ask for a password on: {error}");
            return glib::ExitCode::FAILURE;
        }
    };
    let main_loop = glib::MainLoop::new(None, false);
    for signal in [nix::libc::SIGTERM, nix::libc::SIGINT] {
        let main_loop = main_loop.clone();
        glib_unix::unix_signal_add_local_once(signal, move || main_loop.quit());
    }
    let lost = Rc::new(Cell::new(false));
    {
        let (lost, main_loop) = (Rc::clone(&lost), main_loop.clone());
        display.on_lost(move || {
            lost.set(true);
            main_loop.quit();
        });
    }
    let mut asking = None;
    let overlay = App::new(&display, |sender| {
        let (overlay, handle) = Overlay::new(sender);
        asking = Some(handle);
        overlay
    });
    let asking = asking.expect("the overlay is made at once");
    {
        let sender = overlay.sender();
        display.on_caps_lock(move |on| sender.send(Message::CapsLock(on)));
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
        let (agent, screen, asking, fail) = (
            Rc::clone(&agent),
            Rc::clone(&screen),
            asking.clone(),
            fail.clone(),
        );
        glib::spawn_future_local(async move {
            match Agent::register(screen, asking).await {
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
            match Prompter::start(screen, asking).await {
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
    if failures.get() == 2 || lost.get() {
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
