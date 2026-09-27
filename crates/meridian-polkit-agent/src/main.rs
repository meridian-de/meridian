//! meridian-polkit-agent: asks for a password when polkitd wants the user
//! at the keyboard to prove who they are, for requests from this login
//! session.

mod agent;
mod authentication;
mod glass;
mod helper;

use std::{cell::RefCell, rc::Rc};

use crate::agent::Agent;

const LOG_DOMAIN: &str = "meridian-polkit-agent";

fn main() -> glib::ExitCode {
    if gtk::init().is_err() {
        glib::g_warning!(LOG_DOMAIN, "no display to ask for a password on");
        return glib::ExitCode::FAILURE;
    }
    adw::init().expect("libadwaita starts once GTK has");
    if let Some(display) = gtk::gdk::Display::default() {
        let provider = gtk::CssProvider::new();
        provider.load_from_string(include_str!("style.css"));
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
                glib::g_warning!(LOG_DOMAIN, "{error}");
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
