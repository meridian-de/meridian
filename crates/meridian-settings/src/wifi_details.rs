//! The details of a Wi-Fi network joined before: how it is joined now, if
//! it is; joining it by itself, metered and the private address, written
//! back to its saved connection; its password, and a QR code a phone joins
//! it from; and forgetting it.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use adw::prelude::*;
use gtk::gdk;
use meridian_i18n::{gettext, gettext_f};

use crate::{
    bus::{self, Properties, get, path_of},
    network::{CONNECTION, Known, Nm, SERVICE},
    rows::{builder, object},
};

const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const IP4_CONFIG: &str = "org.freedesktop.NetworkManager.IP4Config";
const IP6_CONFIG: &str = "org.freedesktop.NetworkManager.IP6Config";
const SECURITY: &str = "802-11-wireless-security";
const PRIVATE_ADDRESSES: [&str; 3] = ["permanent", "stable", "random"];

type Settings = HashMap<String, HashMap<String, glib::Variant>>;

struct Joined {
    addresses: Vec<String>,
    router: String,
    dns: Vec<String>,
    strength: u8,
    frequency: u32,
    security: String,
}

struct Details {
    nm: Rc<Nm>,
    path: String,
    ssid: String,
    dialog: adw::Dialog,
    joined_group: adw::PreferencesGroup,
    address: adw::ActionRow,
    router: adw::ActionRow,
    dns: adw::ActionRow,
    signal: adw::ActionRow,
    band: adw::ActionRow,
    security: adw::ActionRow,
    autoconnect: adw::SwitchRow,
    metered: adw::SwitchRow,
    private_address: adw::ComboRow,
    password_group: adw::PreferencesGroup,
    password: adw::ActionRow,
    reveal: gtk::Button,
    share: adw::ButtonRow,
    showing: Cell<bool>,
}

/// Shows the details of `known`, joined now on `device` through `point`
/// if they are given.
pub fn show(
    nm: &Rc<Nm>,
    known: &Known,
    joined: Option<(String, String)>,
    parent: &impl IsA<gtk::Widget>,
) {
    let builder = builder("wifi-network");
    let details = Rc::new(Details {
        nm: Rc::clone(nm),
        path: known.path.clone(),
        ssid: String::from_utf8_lossy(&known.ssid).into_owned(),
        dialog: object(&builder, "dialog"),
        joined_group: object(&builder, "joined_group"),
        address: object(&builder, "address"),
        router: object(&builder, "router"),
        dns: object(&builder, "dns"),
        signal: object(&builder, "signal"),
        band: object(&builder, "band"),
        security: object(&builder, "security"),
        autoconnect: object(&builder, "autoconnect"),
        metered: object(&builder, "metered"),
        private_address: object(&builder, "private_address"),
        password_group: object(&builder, "password_group"),
        password: object(&builder, "password"),
        reveal: object(&builder, "reveal"),
        share: object(&builder, "share"),
        showing: Cell::new(true),
    });
    details.dialog.set_title(&known.name);
    details.connect();
    // Kept while the dialog is open, whose controls only point to it.
    let held = std::cell::RefCell::new(Some(Rc::clone(&details)));
    details.dialog.connect_closed(move |_| {
        held.take();
    });
    let forget: gtk::Button = object(&builder, "forget");
    let weak = Rc::downgrade(&details);
    forget.connect_clicked(move |_| {
        if let Some(details) = weak.upgrade() {
            details.nm.call(&details.path, CONNECTION, "Delete", None);
            details.dialog.close();
        }
    });
    // Shown once all of it is read, at the size all of it takes.
    let (read, parent) = (Rc::clone(&details), parent.clone().upcast::<gtk::Widget>());
    glib::spawn_future_local(async move {
        let Some(connection) = read.nm.connection() else {
            return;
        };
        let settings = saved(&connection, &read.path).await;
        read.show_saved(&settings);
        if let Some((device, point)) = joined {
            let joined = joined_now(&connection, &device, &point).await;
            read.show_joined(&joined);
        }
        read.dialog.present(Some(&parent));
    });
}

impl Details {
    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.autoconnect.connect_active_notify(move |row| {
            if let Some(details) = weak.upgrade() {
                let on = row.is_active();
                details.edit(move |settings| {
                    put(settings, "connection", "autoconnect", on.to_variant());
                });
            }
        });
        let weak = Rc::downgrade(self);
        self.metered.connect_active_notify(move |row| {
            if let Some(details) = weak.upgrade() {
                // Metered, or left for NetworkManager to guess.
                let metered = i32::from(row.is_active());
                details.edit(move |settings| {
                    put(settings, "connection", "metered", metered.to_variant());
                });
            }
        });
        let weak = Rc::downgrade(self);
        self.private_address.connect_selected_notify(move |row| {
            if let Some(details) = weak.upgrade()
                && let Some(chosen) = PRIVATE_ADDRESSES.get(row.selected() as usize)
            {
                details.edit(move |settings| {
                    put(
                        settings,
                        "802-11-wireless",
                        "assigned-mac-address",
                        chosen.to_variant(),
                    );
                });
            }
        });
        let weak = Rc::downgrade(self);
        self.reveal.connect_clicked(move |_| {
            if let Some(details) = weak.upgrade() {
                glib::spawn_future_local(async move {
                    if let Some(password) = details.password().await {
                        details
                            .password
                            .set_subtitle(&glib::markup_escape_text(&password));
                        details.reveal.set_visible(false);
                    }
                });
            }
        });
        let weak = Rc::downgrade(self);
        self.share.connect_activated(move |_| {
            if let Some(details) = weak.upgrade() {
                glib::spawn_future_local(async move {
                    if let Some(password) = details.password().await {
                        share(&details.ssid, &password, &details.dialog);
                    }
                });
            }
        });
    }

    fn show_saved(&self, settings: &Settings) {
        let value = |setting: &str, key: &str| settings.get(setting)?.get(key).cloned();
        self.showing.set(true);
        self.autoconnect.set_active(
            value("connection", "autoconnect").is_none_or(|on| on.get().unwrap_or(true)),
        );
        self.metered.set_active(
            value("connection", "metered").and_then(|metered| metered.get::<i32>()) == Some(1),
        );
        let address = value("802-11-wireless", "assigned-mac-address")
            .and_then(|address| address.get::<String>());
        let chosen = PRIVATE_ADDRESSES
            .iter()
            .position(|choice| Some(*choice) == address.as_deref())
            .unwrap_or(0);
        self.private_address.set_selected(chosen as u32);
        self.showing.set(false);
        let key_management = value(SECURITY, "key-mgmt").and_then(|key| key.get::<String>());
        self.password_group
            .set_visible(matches!(key_management.as_deref(), Some("wpa-psk" | "sae")));
    }

    fn show_joined(&self, joined: &Joined) {
        self.joined_group.set_visible(true);
        self.address.set_subtitle(&joined.addresses.join("\n"));
        self.router.set_subtitle(&joined.router);
        self.dns.set_subtitle(&joined.dns.join("\n"));
        self.signal.set_subtitle(&format!("{}%", joined.strength));
        self.band.set_subtitle(&band(joined.frequency));
        self.security.set_subtitle(&joined.security);
        for (row, shown) in [
            (&self.address, !joined.addresses.is_empty()),
            (&self.router, !joined.router.is_empty()),
            (&self.dns, !joined.dns.is_empty()),
        ] {
            row.set_visible(shown);
        }
    }

    fn edit(self: &Rc<Self>, change: impl FnOnce(&mut Settings) + 'static) {
        if self.showing.get() {
            return;
        }
        let Some(connection) = self.nm.connection() else {
            return;
        };
        let path = self.path.clone();
        glib::spawn_future_local(async move {
            let mut settings = saved(&connection, &path).await;
            if settings.is_empty() {
                return;
            }
            change(&mut settings);
            bus::call(
                &connection,
                SERVICE,
                &path,
                CONNECTION,
                "Update",
                Some((settings,).to_variant()),
            );
        });
    }

    async fn password(&self) -> Option<String> {
        let connection = self.nm.connection()?;
        let secrets = connection
            .call_future(
                Some(SERVICE),
                &self.path,
                CONNECTION,
                "GetSecrets",
                Some(&(SECURITY,).to_variant()),
                Some(glib::VariantTy::new("(a{sa{sv}})").expect("a type")),
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await;
        let password = match secrets {
            Ok(reply) => reply
                .get::<(Settings,)>()
                .and_then(|(secrets,)| secrets.get(SECURITY)?.get("psk")?.get::<String>()),
            Err(error) => {
                tracing::warn!("NetworkManager kept the password: {error}");
                None
            }
        };
        if password.is_none() {
            self.password.set_subtitle(&gettext("Not available"));
        }
        password
    }
}

fn share(ssid: &str, password: &str, parent: &adw::Dialog) {
    let Some(code) = qr_code(&join_code(ssid, password)) else {
        return;
    };
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(24)
        .margin_end(24)
        .build();
    content.append(
        &gtk::Picture::builder()
            .paintable(&code)
            .can_shrink(false)
            .halign(gtk::Align::Center)
            .build(),
    );
    content.append(
        &gtk::Label::builder()
            .label(gettext("Scan with a phone's camera to join"))
            .css_classes(["dim-label"])
            .build(),
    );
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&content));
    adw::Dialog::builder()
        .title(ssid)
        .child(&toolbar)
        .build()
        .present(Some(parent));
}

fn put(settings: &mut Settings, setting: &str, key: &str, value: glib::Variant) {
    settings
        .entry(setting.to_owned())
        .or_default()
        .insert(key.to_owned(), value);
}

async fn saved(connection: &gio::DBusConnection, path: &str) -> Settings {
    connection
        .call_future(
            Some(SERVICE),
            path,
            CONNECTION,
            "GetSettings",
            None,
            Some(glib::VariantTy::new("(a{sa{sv}})").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
        .ok()
        .and_then(|reply| reply.get::<(Settings,)>())
        .map(|(settings,)| settings)
        .unwrap_or_default()
}

async fn joined_now(connection: &gio::DBusConnection, device: &str, point: &str) -> Joined {
    let properties = |path: String, interface| async move {
        bus::properties(connection, SERVICE, &path, interface).await
    };
    let device = properties(device.to_owned(), DEVICE).await;
    let ip4 = properties(path_of(&device, "Ip4Config"), IP4_CONFIG).await;
    let ip6 = properties(path_of(&device, "Ip6Config"), IP6_CONFIG).await;
    let point = properties(point.to_owned(), ACCESS_POINT).await;
    let listed = |config: &Properties, key: &str| -> Vec<String> {
        get::<Vec<HashMap<String, glib::Variant>>>(config, key)
            .unwrap_or_default()
            .iter()
            .filter_map(|entry| entry.get("address")?.get::<String>())
            .collect()
    };
    let flag = |key: &str| get::<u32>(&point, key).unwrap_or(0);
    Joined {
        addresses: [listed(&ip4, "AddressData"), listed(&ip6, "AddressData")].concat(),
        router: get::<String>(&ip4, "Gateway")
            .filter(|router| !router.is_empty())
            .or_else(|| get(&ip6, "Gateway"))
            .unwrap_or_default(),
        dns: [
            listed(&ip4, "NameserverData"),
            listed(&ip6, "NameserverData"),
        ]
        .concat(),
        strength: get(&point, "Strength").unwrap_or(0),
        frequency: get(&point, "Frequency").unwrap_or(0),
        security: security(flag("Flags"), flag("WpaFlags"), flag("RsnFlags")),
    }
}

fn security(flags: u32, wpa: u32, rsn: u32) -> String {
    const PSK: u32 = 0x100;
    const ENTERPRISE: u32 = 0x200;
    const SAE: u32 = 0x400;
    if rsn & SAE != 0 {
        gettext("WPA3 Personal")
    } else if (rsn | wpa) & ENTERPRISE != 0 {
        gettext("Enterprise")
    } else if rsn & PSK != 0 {
        gettext("WPA2 Personal")
    } else if wpa & PSK != 0 {
        gettext("WPA Personal")
    } else if flags & 1 != 0 {
        "WEP".to_owned()
    } else {
        gettext("None")
    }
}

fn band(frequency: u32) -> String {
    let band = match frequency {
        2400..2500 => "2.4",
        4900..5900 => "5",
        5925..=7125 => "6",
        _ => return gettext("Unknown"),
    };
    gettext_f("{band} GHz", &[("band", band)])
}

fn join_code(ssid: &str, password: &str) -> String {
    let escaped = |text: &str| {
        text.chars().fold(String::new(), |mut escaped, character| {
            if matches!(character, '\\' | ';' | ',' | ':' | '"') {
                escaped.push('\\');
            }
            escaped.push(character);
            escaped
        })
    };
    format!("WIFI:T:WPA;S:{};P:{};;", escaped(ssid), escaped(password))
}

fn qr_code(text: &str) -> Option<gdk::MemoryTexture> {
    const SCALE: usize = 5;
    const MARGIN: usize = 4;
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let modules = code.width();
    let side = (modules + 2 * MARGIN) * SCALE;
    let mut pixels = vec![255u8; side * side * 4];
    for (index, color) in code.to_colors().iter().enumerate() {
        if *color != qrcode::Color::Dark {
            continue;
        }
        let (column, row) = (index % modules + MARGIN, index / modules + MARGIN);
        for y in row * SCALE..(row + 1) * SCALE {
            for x in column * SCALE..(column + 1) * SCALE {
                let at = (y * side + x) * 4;
                pixels[at..at + 3].fill(0);
            }
        }
    }
    let side_i32 = i32::try_from(side).ok()?;
    Some(gdk::MemoryTexture::new(
        side_i32,
        side_i32,
        gdk::MemoryFormat::R8g8b8a8,
        &glib::Bytes::from_owned(pixels),
        side * 4,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_join_code_escapes_the_marks_it_is_made_of() {
        assert_eq!(
            join_code("Café; \"Home\"", "a:b,c\\d"),
            r#"WIFI:T:WPA;S:Café\; \"Home\";P:a\:b\,c\\d;;"#
        );
    }

    #[test]
    fn the_security_offered_is_the_strongest() {
        assert_eq!(security(1, 0, 0x400 | 0x100), gettext("WPA3 Personal"));
        assert_eq!(security(1, 0x100, 0x100), gettext("WPA2 Personal"));
        assert_eq!(security(1, 0, 0), "WEP");
    }

    #[test]
    fn the_band_follows_the_frequency() {
        assert_eq!(band(2437), gettext_f("{band} GHz", &[("band", "2.4")]));
        assert_eq!(band(5180), gettext_f("{band} GHz", &[("band", "5")]));
        assert_eq!(band(6115), gettext_f("{band} GHz", &[("band", "6")]));
    }
}
