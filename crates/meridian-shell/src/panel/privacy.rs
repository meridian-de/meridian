//! Beside the clock while apps listen or watch: a microphone while any
//! record sound, a camera while one films and a display while the screen
//! is shared, as meridian-daemon tells them, and a remote desktop icon while
//! an app controls input, as the portal tells it. Screen sharing and remote
//! control can be stopped from a menu there.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f};

use crate::{
    Shell,
    control_center::bus,
    menu::{self, Opens},
};

const PORTAL: &str = "org.freedesktop.impl.portal.desktop.meridian";

pub struct Privacy {
    pub widget: gtk::Revealer,
    /// As wide, to go left of the clock and keep it in the middle.
    pub balance: gtk::Revealer,
    icons: gtk::Box,
    menu: gtk::PopoverMenu,
    microphone: gtk::Image,
    camera: gtk::Image,
    screen: gtk::Image,
    remote: gtk::Image,
    daemon: RefCell<Option<gio::DBusProxy>>,
    portal: RefCell<Option<gio::DBusProxy>>,
}

impl Privacy {
    pub fn new(shell: &Rc<Shell>) -> Rc<Self> {
        let icon = |name: &str| gtk::Image::builder().icon_name(name).visible(false).build();
        let microphone = icon("audio-input-microphone-symbolic");
        let camera = icon("camera-web-symbolic");
        camera.set_tooltip_text(Some(&gettext("Camera in use")));
        let screen = icon("video-display-symbolic");
        screen.set_tooltip_text(Some(&gettext("Screen shared")));
        let remote = icon("preferences-desktop-remote-desktop-symbolic");
        remote.set_tooltip_text(Some(&gettext("Controlled remotely")));
        let icons = gtk::Box::builder()
            .spacing(6)
            .valign(gtk::Align::Center)
            .css_classes(["panel-privacy"])
            .build();
        icons.append(&microphone);
        icons.append(&camera);
        icons.append(&screen);
        icons.append(&remote);
        let menu = gio::Menu::new();
        menu.append(Some(&gettext("Stop Sharing")), Some("privacy.stop"));
        let menu = gtk::PopoverMenu::from_model(Some(&menu));
        menu.set_parent(&icons);
        menu::dress(shell, menu.upcast_ref(), Opens::Downward);
        let widget = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideRight)
            .child(&icons)
            .build();
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let widths = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        widths.add_widget(&icons);
        widths.add_widget(&spacer);
        let balance = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideLeft)
            .child(&spacer)
            .build();
        let privacy = Rc::new(Self {
            widget,
            balance,
            icons,
            menu,
            microphone,
            camera,
            screen,
            remote,
            daemon: RefCell::default(),
            portal: RefCell::default(),
        });
        let stop = gio::SimpleAction::new("stop", None);
        let stopping = Rc::downgrade(&privacy);
        stop.connect_activate(move |_, _| {
            if let Some(privacy) = stopping.upgrade()
                && let Some(portal) = privacy.portal.borrow().as_ref()
            {
                bus::call(portal, "Stop", None);
            }
        });
        let actions = gio::SimpleActionGroup::new();
        actions.add_action(&stop);
        privacy.icons.insert_action_group("privacy", Some(&actions));
        let click = gtk::GestureClick::new();
        let clicked = Rc::downgrade(&privacy);
        click.connect_released(move |_, _, _, _| {
            if let Some(privacy) = clicked.upgrade()
                && privacy.stoppable()
            {
                privacy.menu.popup();
            }
        });
        privacy.icons.add_controller(click);
        privacy.follow();
        privacy
    }

    fn follow(self: &Rc<Self>) {
        self.follow_proxy(
            "org.meridian.Daemon",
            "/org/meridian/Privacy",
            "org.meridian.Privacy",
            true,
            |privacy| &privacy.daemon,
        );
        // Started by the portal frontend only; watching does not start it.
        self.follow_proxy(
            PORTAL,
            "/org/meridian/Sharing",
            "org.meridian.Sharing",
            false,
            |privacy| &privacy.portal,
        );
    }

    fn follow_proxy(
        self: &Rc<Self>,
        name: &'static str,
        path: &'static str,
        interface: &'static str,
        start: bool,
        held: fn(&Self) -> &RefCell<Option<gio::DBusProxy>>,
    ) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(proxy) = bus::proxy(gio::BusType::Session, name, path, interface, start).await
            else {
                return;
            };
            let Some(privacy) = weak.upgrade() else {
                return;
            };
            let changed = Rc::downgrade(&privacy);
            bus::follow(&proxy, move || {
                if let Some(privacy) = changed.upgrade() {
                    privacy.show();
                }
            });
            held(&privacy).replace(Some(proxy));
            privacy.show();
        });
    }

    fn show(&self) {
        let daemon = self.daemon.borrow();
        let recording: Vec<String> = bus::cached(daemon.as_ref(), "Recording").unwrap_or_default();
        self.microphone.set_visible(!recording.is_empty());
        self.microphone.set_tooltip_text(Some(&gettext_f(
            "Microphone in use by {apps}",
            &[("apps", &recording.join(", "))],
        )));
        self.camera
            .set_visible(bus::flag(daemon.as_ref(), "Filming"));
        self.screen
            .set_visible(bus::flag(daemon.as_ref(), "SharingScreen"));
        let portal = self.portal.borrow();
        self.remote
            .set_visible(bus::owned(portal.as_ref()) && bus::flag(portal.as_ref(), "Controlled"));
        let stoppable = self.stoppable();
        if !stoppable {
            self.menu.popdown();
        }
        let shown = self.microphone.is_visible() || self.camera.is_visible() || stoppable;
        self.widget.set_reveal_child(shown);
        self.balance.set_reveal_child(shown);
    }

    fn stoppable(&self) -> bool {
        self.screen.is_visible() || self.remote.is_visible()
    }
}
