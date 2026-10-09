//! Wi-Fi: switched on and off, the networks in reach to join, one that
//! hides its name, and those joined before with their details, from
//! `NetworkManager`.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f};

use crate::{
    bus::object_path,
    connection_details::{self, InUse},
    network::{AccessPoint, Known, MANAGER, Nm, PATH, signal_icon},
    rows::{builder, object},
};

struct Wifi {
    nm: Rc<Nm>,
    group: adw::PreferencesGroup,
    switch: gtk::Switch,
    networks: gtk::ListBox,
    known_group: adw::PreferencesGroup,
    known: gtk::ListBox,
    other_list: gtk::ListBox,
    other: adw::ButtonRow,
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
            other_list: object(&builder, "other_list"),
            other: object(&builder, "other"),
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
    let weak = Rc::downgrade(&wifi);
    wifi.other.connect_activated(move |row| {
        if let Some(wifi) = weak.upgrade() {
            wifi.join_hidden(row);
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
        self.other_list.set_visible(shown);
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
        let known = (self.nm.snapshot.borrow().known.iter())
            .find(|known| known.ssid == point.ssid.as_bytes())
            .cloned();
        if let (true, Some(known)) = (active, known) {
            row.add_suffix(&self.details_button(known));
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
        row.add_suffix(&self.details_button(known.clone()));
        row
    }

    fn details_button(self: &Rc<Self>, known: Known) -> gtk::Button {
        let button = gtk::Button::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(gettext("Details"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let weak = Rc::downgrade(self);
        button.connect_clicked(move |button| {
            let Some(wifi) = weak.upgrade() else {
                return;
            };
            let snapshot = wifi.nm.snapshot.borrow();
            let in_use = (snapshot.points.iter())
                .find(|point| point.path == snapshot.active_point)
                .filter(|point| point.ssid.as_bytes() == known.ssid)
                .and_then(|point| {
                    Some(InUse::Wifi {
                        device: snapshot.wifi_device.clone()?,
                        point: point.path.clone(),
                    })
                });
            drop(snapshot);
            connection_details::show(&wifi.nm, &known.path, &known.name, in_use, button);
        });
        button
    }

    fn join_hidden(self: &Rc<Self>, parent: &adw::ButtonRow) {
        let builder = builder("wifi-hidden");
        let dialog: adw::Dialog = object(&builder, "dialog");
        let ssid: adw::EntryRow = object(&builder, "ssid");
        let security: adw::ComboRow = object(&builder, "security");
        let password: adw::PasswordEntryRow = object(&builder, "password");
        let join: gtk::Button = object(&builder, "join");
        let cancel: gtk::Button = object(&builder, "cancel");
        let ready = {
            let (ssid, security, password, join) = (
                ssid.clone(),
                security.clone(),
                password.clone(),
                join.clone(),
            );
            move || {
                let open = security.selected() == 0;
                password.set_visible(!open);
                // WPA asks for 8 characters at least.
                join.set_sensitive(
                    !ssid.text().trim().is_empty()
                        && (open || password.text().chars().count() >= 8),
                );
            }
        };
        ready();
        let changed = ready.clone();
        ssid.connect_changed(move |_| changed());
        let changed = ready.clone();
        password.connect_changed(move |_| changed());
        security.connect_selected_notify(move |_| ready());
        let closed = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = closed.upgrade() {
                dialog.close();
            }
        });
        let (weak, closed, named) = (Rc::downgrade(self), dialog.downgrade(), ssid.clone());
        join.connect_clicked(move |_| {
            if let Some(wifi) = weak.upgrade() {
                let key_management = match security.selected() {
                    0 => None,
                    1 => Some("wpa-psk"),
                    _ => Some("sae"),
                };
                wifi.add_hidden(named.text().trim(), key_management, &password.text());
            }
            if let Some(dialog) = closed.upgrade() {
                dialog.close();
            }
        });
        dialog.set_focus(Some(&ssid));
        dialog.present(Some(parent));
    }

    fn add_hidden(&self, ssid: &str, key_management: Option<&str>, password: &str) {
        let Some(device) = self.nm.snapshot.borrow().wifi_device.clone() else {
            return;
        };
        let mut settings: HashMap<String, HashMap<String, glib::Variant>> = HashMap::from([(
            "802-11-wireless".to_owned(),
            HashMap::from([
                ("ssid".to_owned(), ssid.as_bytes().to_variant()),
                ("hidden".to_owned(), true.to_variant()),
            ]),
        )]);
        if let Some(key_management) = key_management {
            settings.insert(
                "802-11-wireless-security".to_owned(),
                HashMap::from([
                    ("key-mgmt".to_owned(), key_management.to_variant()),
                    ("psk".to_owned(), password.to_variant()),
                ]),
            );
        }
        self.nm.call(
            PATH,
            MANAGER,
            "AddAndActivateConnection",
            Some((settings, object_path(&device), object_path("/")).to_variant()),
        );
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
