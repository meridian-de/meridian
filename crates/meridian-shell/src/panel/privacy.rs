//! Beside the clock while apps listen or watch: a microphone while any
//! record sound, a camera while one films and a display while the screen
//! is shared, as meridian-daemon tells them, and a remote desktop icon while
//! an app controls input, as the portal tells it. Screen sharing and remote
//! control can be stopped from a menu there, and the screen recording being
//! made by the button that shows while it is, unless the Record applet on
//! the same bar shows it.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f};

use crate::{
    Shell,
    control_center::bus,
    menu::{self, Opens},
    reveal::Reveal,
    screenshot::Following,
};

const PORTAL: &str = "org.freedesktop.impl.portal.desktop.meridian";

pub struct Privacy {
    pub widget: Reveal,
    /// As wide, to go left of the clock and keep it in the middle.
    pub balance: Reveal,
    icons: gtk::Box,
    menu: gtk::PopoverMenu,
    microphone: gtk::Image,
    camera: gtk::Image,
    screen: gtk::Image,
    remote: gtk::Image,
    recording: gtk::Button,
    recorded: Cell<bool>,
    recording_left: Cell<bool>,
    following_recording: RefCell<Option<Following>>,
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
        let recording = gtk::Button::builder()
            .icon_name("media-playback-stop-symbolic")
            .tooltip_text(gettext("Stop Recording"))
            .css_classes(["panel-recording"])
            .visible(shell.screenshots.recording())
            .build();
        icons.append(&recording);
        let menu = gio::Menu::new();
        menu.append(Some(&gettext("Stop Sharing")), Some("privacy.stop"));
        let menu = gtk::PopoverMenu::from_model(Some(&menu));
        menu.set_parent(&icons);
        menu::dress(shell, menu.upcast_ref(), Opens::Downward);
        let widget = Reveal::new(gtk::Orientation::Horizontal);
        widget.set_child(&icons);
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let widths = gtk::SizeGroup::new(gtk::SizeGroupMode::Horizontal);
        widths.add_widget(&icons);
        widths.add_widget(&spacer);
        let balance = Reveal::new(gtk::Orientation::Horizontal);
        balance.set_child(&spacer);
        let privacy = Rc::new(Self {
            widget,
            balance,
            icons,
            menu,
            microphone,
            camera,
            screen,
            remote,
            recording,
            recorded: Cell::new(shell.screenshots.recording()),
            recording_left: Cell::new(false),
            following_recording: RefCell::default(),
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
        let screenshots = Rc::downgrade(&shell.screenshots);
        privacy.recording.connect_clicked(move |_| {
            if let Some(screenshots) = screenshots.upgrade() {
                screenshots.stop_recording();
            }
        });
        let changed = Rc::downgrade(&privacy);
        let following = shell.screenshots.follow_recording(move |recording| {
            if let Some(privacy) = changed.upgrade() {
                privacy.recorded.set(recording);
                privacy.show();
            }
        });
        privacy.following_recording.replace(Some(following));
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

    /// Leaves the recording to the Record applet to show, or takes it back.
    pub fn leave_recording(&self, left: bool) {
        self.recording_left.set(left);
        self.show();
    }

    fn show(&self) {
        self.recording
            .set_visible(self.recorded.get() && !self.recording_left.get());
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
        let shown = self.microphone.is_visible()
            || self.camera.is_visible()
            || self.recording.is_visible()
            || stoppable;
        if shown != self.widget.opens() {
            self.widget.open_to(shown, || ());
            self.balance.open_to(shown, || ());
        }
    }

    fn stoppable(&self) -> bool {
        self.screen.is_visible() || self.remote.is_visible()
    }
}
