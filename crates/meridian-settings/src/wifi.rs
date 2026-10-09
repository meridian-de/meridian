//! Wi-Fi: switched on and off, the networks in reach to join, and those
//! joined before, from `NetworkManager`.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f};

use crate::{
    bus::object_path,
    network::{AccessPoint, CONNECTION, Known, MANAGER, Nm, PATH, signal_icon},
    rows::{builder, object},
};

struct Wifi {
    nm: Rc<Nm>,
    group: adw::PreferencesGroup,
    switch: gtk::Switch,
    networks: gtk::ListBox,
    known_group: adw::PreferencesGroup,
    known: gtk::ListBox,
    showing: Cell<bool>,
}

pub fn page() -> gtk::Widget {
    let builder = builder("wifi");
    let wifi = Rc::new_cyclic(|weak: &std::rc::Weak<Wifi>| {
        let weak = weak.clone();
        Wifi {
            nm: Nm::follow(move || {
                if let Some(wifi) = weak.upgrade() {
                    wifi.show();
                }
            }),
            group: object(&builder, "wifi_group"),
            switch: object(&builder, "wifi_switch"),
            networks: object(&builder, "networks"),
            known_group: object(&builder, "known_group"),
            known: object(&builder, "known"),
            showing: Cell::new(false),
        }
    });
    // The switch keeps the page's state for as long as the page is there,
    // which is as long as Settings runs.
    let held = Rc::clone(&wifi);
    wifi.switch.connect_active_notify(move |switch| {
        if !held.showing.get() {
            held.nm.set(
                PATH,
                MANAGER,
                "WirelessEnabled",
                switch.is_active().to_variant(),
            );
        }
    });
    object(&builder, "page")
}

impl Wifi {
    fn show(self: &Rc<Self>) {
        let snapshot = self.nm.snapshot.borrow();
        let present = snapshot.wifi_device.is_some();
        self.showing.set(true);
        self.switch.set_active(snapshot.wifi_on);
        self.switch.set_sensitive(present);
        self.showing.set(false);
        let off = if present {
            gettext("Wi-Fi is off")
        } else {
            gettext("No Wi-Fi adapter")
        };
        self.group
            .set_description((!present || !snapshot.wifi_on).then_some(off.as_str()));
        self.networks.remove_all();
        let shown = present && snapshot.wifi_on;
        if shown {
            for point in &snapshot.points {
                self.networks
                    .append(&self.point_row(point, point.path == snapshot.active_point));
            }
        }
        self.networks
            .set_visible(shown && !snapshot.points.is_empty());
        self.known.remove_all();
        for known in &snapshot.known {
            self.known.append(&self.known_row(known));
        }
        self.known_group.set_visible(!snapshot.known.is_empty());
    }

    fn point_row(self: &Rc<Self>, point: &AccessPoint, active: bool) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&point.ssid))
            .activatable(!active)
            .build();
        row.add_prefix(&gtk::Image::from_icon_name(signal_icon(point.strength)));
        if active {
            row.set_subtitle(&gettext("Connected"));
            row.add_suffix(&gtk::Image::from_icon_name("object-select-symbolic"));
        }
        if point.secured {
            row.add_suffix(&gtk::Image::from_icon_name(
                "network-wireless-encrypted-symbolic",
            ));
        }
        let (weak, point) = (Rc::downgrade(self), point.clone());
        row.connect_activated(move |row| {
            if let Some(wifi) = weak.upgrade() {
                wifi.join(row, &point);
            }
        });
        row
    }

    fn known_row(self: &Rc<Self>, known: &Known) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&known.name))
            .build();
        let forget = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text(gettext("Forget"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let (weak, path) = (Rc::downgrade(self), known.path.clone());
        forget.connect_clicked(move |_| {
            if let Some(wifi) = weak.upgrade() {
                wifi.nm.call(&path, CONNECTION, "Delete", None);
            }
        });
        row.add_suffix(&forget);
        row
    }

    fn join(self: &Rc<Self>, row: &adw::ActionRow, point: &AccessPoint) {
        let snapshot = self.nm.snapshot.borrow();
        let Some(device) = snapshot.wifi_device.clone() else {
            return;
        };
        let saved = snapshot
            .known
            .iter()
            .find(|known| known.ssid == point.ssid.as_bytes())
            .map(|known| known.path.clone());
        drop(snapshot);
        match saved {
            Some(saved) => self.nm.call(
                PATH,
                MANAGER,
                "ActivateConnection",
                Some(
                    (
                        object_path(&saved),
                        object_path(&device),
                        object_path(&point.path),
                    )
                        .to_variant(),
                ),
            ),
            None if point.secured => self.ask_password(row, point),
            None => self.add_and_activate(&device, point, None),
        }
    }

    fn ask_password(self: &Rc<Self>, row: &adw::ActionRow, point: &AccessPoint) {
        let dialog = adw::AlertDialog::new(
            Some(&gettext("Wi-Fi Password")),
            Some(&gettext_f(
                "“{network}” needs a password to join.",
                &[("network", &point.ssid)],
            )),
        );
        let entry = gtk::PasswordEntry::builder()
            .show_peek_icon(true)
            .hexpand(true)
            .activates_default(true)
            .build();
        dialog.set_extra_child(Some(&entry));
        dialog.add_responses(&[("cancel", "_Cancel"), ("join", "_Join")]);
        dialog.set_response_appearance("join", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("join"));
        dialog.set_close_response("cancel");
        let (weak, point, password) = (Rc::downgrade(self), point.clone(), entry.clone());
        dialog.connect_response(Some("join"), move |_, _| {
            let Some(wifi) = weak.upgrade() else {
                return;
            };
            let device = wifi.nm.snapshot.borrow().wifi_device.clone();
            if let Some(device) = device {
                wifi.add_and_activate(&device, &point, Some(&password.text()));
            }
        });
        dialog.present(Some(row));
        dialog.set_focus(Some(&entry));
    }

    fn add_and_activate(&self, device: &str, point: &AccessPoint, password: Option<&str>) {
        let mut settings: HashMap<String, HashMap<String, glib::Variant>> = HashMap::new();
        if let Some(password) = password {
            settings.insert(
                "802-11-wireless-security".to_owned(),
                HashMap::from([
                    ("key-mgmt".to_owned(), "wpa-psk".to_variant()),
                    ("psk".to_owned(), password.to_variant()),
                ]),
            );
        }
        self.nm.call(
            PATH,
            MANAGER,
            "AddAndActivateConnection",
            Some((settings, object_path(device), object_path(&point.path)).to_variant()),
        );
    }
}
