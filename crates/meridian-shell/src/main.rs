//! meridian-shell: the dock and the top bar of the Meridian session.

mod apps;
mod calculator;
mod control_center;
mod dock;
mod docks;
mod glass;
mod launcher;
mod menu;
mod motion;
mod painted;
mod panel;
mod protocols;
mod screenshot;
mod session;
mod slide;
mod wayland;
mod window_menu;

use gtk::gdk;
use std::rc::Rc;

use adw::prelude::*;

use crate::{
    apps::Apps, docks::Docks, glass::Glass, panel::Panel, screenshot::Screenshots,
    wayland::Wayland, window_menu::WindowMenu,
};

const LOG_DOMAIN: &str = "meridian-shell";

/// What the parts of the shell share.
pub struct Shell {
    pub wayland: Rc<Wayland>,
    pub glass: Rc<Glass>,
    pub apps: Rc<Apps>,
    pub screenshots: Rc<Screenshots>,
    _style: Option<gio::Settings>,
}

fn follow_style() -> Option<gio::Settings> {
    if adw::StyleManager::default().system_supports_color_schemes() {
        return None;
    }
    let interface = motion::settings_if_installed("org.gnome.desktop.interface")?;
    let apply = |interface: &gio::Settings| {
        adw::StyleManager::default().set_color_scheme(
            if interface.string("color-scheme") == "prefer-dark" {
                adw::ColorScheme::ForceDark
            } else {
                adw::ColorScheme::ForceLight
            },
        );
    };
    apply(&interface);
    interface.connect_changed(Some("color-scheme"), move |interface, _| apply(interface));
    Some(interface)
}

struct Started {
    _docks: Rc<Docks>,
    _panel: Rc<Panel>,
    _window_menu: Rc<WindowMenu>,
}

fn main() -> glib::ExitCode {
    let application = adw::Application::builder()
        .application_id("org.meridian.Shell")
        .build();
    let started: Rc<std::cell::RefCell<Option<Started>>> = Rc::default();
    application.connect_activate(move |application| {
        if started.borrow().is_some() {
            return;
        }
        if !gtk4_layer_shell::is_supported() {
            glib::g_warning!(
                LOG_DOMAIN,
                "the compositor does not support wlr-layer-shell"
            );
            return;
        }
        let Some(wayland) = gdk::Display::default().as_ref().and_then(Wayland::new) else {
            glib::g_warning!(LOG_DOMAIN, "the shell needs a Wayland display");
            return;
        };
        std::mem::forget(application.hold());
        let style = follow_style();
        menu::load_style();
        let glass = Glass::new(&wayland);
        let shell = Rc::new(Shell {
            screenshots: Screenshots::new(&wayland, &glass, application),
            glass,
            wayland,
            apps: Apps::new(),
            _style: style,
        });
        started.replace(Some(Started {
            _docks: Docks::new(&shell, application),
            _panel: Panel::new(&shell, application),
            _window_menu: WindowMenu::new(&shell, application),
        }));
    });
    application.run()
}
