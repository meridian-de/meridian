//! Beside the clock while apps listen or watch: a microphone while any
//! record sound, a camera while one films and a display while the screen
//! is shared, as meridian-daemon tells them.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f};

use crate::control_center::bus;

pub struct Privacy {
    pub widget: gtk::Revealer,
    /// As wide, to go left of the clock and keep it in the middle.
    pub balance: gtk::Revealer,
    microphone: gtk::Image,
    camera: gtk::Image,
    screen: gtk::Image,
    proxy: RefCell<Option<gio::DBusProxy>>,
}

impl Privacy {
    pub fn new() -> Rc<Self> {
        let icon = |name: &str| gtk::Image::builder().icon_name(name).visible(false).build();
        let microphone = icon("audio-input-microphone-symbolic");
        let camera = icon("camera-web-symbolic");
        camera.set_tooltip_text(Some(&gettext("Camera in use")));
        let screen = icon("video-display-symbolic");
        screen.set_tooltip_text(Some(&gettext("Screen shared")));
        let icons = gtk::Box::builder()
            .spacing(6)
            .valign(gtk::Align::Center)
            .css_classes(["panel-privacy"])
            .build();
        icons.append(&microphone);
        icons.append(&camera);
        icons.append(&screen);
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
            microphone,
            camera,
            screen,
            proxy: RefCell::default(),
        });
        privacy.follow();
        privacy
    }

    fn follow(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Some(proxy) = bus::proxy(
                gio::BusType::Session,
                "org.meridian.Daemon",
                "/org/meridian/Privacy",
                "org.meridian.Privacy",
                true,
            )
            .await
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
            privacy.proxy.replace(Some(proxy));
            privacy.show();
        });
    }

    fn show(&self) {
        let proxy = self.proxy.borrow();
        let recording: Vec<String> = bus::cached(proxy.as_ref(), "Recording").unwrap_or_default();
        self.microphone.set_visible(!recording.is_empty());
        self.microphone.set_tooltip_text(Some(&gettext_f(
            "Microphone in use by {apps}",
            &[("apps", &recording.join(", "))],
        )));
        self.camera
            .set_visible(bus::flag(proxy.as_ref(), "Filming"));
        self.screen
            .set_visible(bus::flag(proxy.as_ref(), "SharingScreen"));
        let shown =
            self.microphone.is_visible() || self.camera.is_visible() || self.screen.is_visible();
        self.widget.set_reveal_child(shown);
        self.balance.set_reveal_child(shown);
    }
}
