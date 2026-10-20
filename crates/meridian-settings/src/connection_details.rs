//! The details of a saved connection, a Wi-Fi network, a cable's or a VPN:
//! how it is in use now, if it is; joining it by itself, metered and, for
//! Wi-Fi, the private address, written back to it; a Wi-Fi network's
//! password, and a QR code a phone joins it from; and forgetting it.

use std::{collections::HashMap, rc::Rc};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::{
    Align, Image, Sides, View, action_row, boxed_list, column, combo_row, dialog, image, label,
    preferences_group, preferences_page, style::Style, switch_row,
};

use crate::{
    applets::flat_button,
    bus::{self, Properties, get, path_of},
    network::{CONNECTION, Nm, SERVICE},
    rows::{Pill, button_row, pill, property_row},
    window::{Message as Shown, Ui},
};

const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRED: &str = "org.freedesktop.NetworkManager.Device.Wired";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const IP4_CONFIG: &str = "org.freedesktop.NetworkManager.IP4Config";
const IP6_CONFIG: &str = "org.freedesktop.NetworkManager.IP6Config";
const SECURITY: &str = "802-11-wireless-security";
const PRIVATE_ADDRESSES: [&str; 3] = ["permanent", "stable", "random"];
const WIDTH: f32 = 440.0;

type Settings = HashMap<String, HashMap<String, glib::Variant>>;

/// Where a connection is in use now, to read how from.
#[derive(Clone)]
pub enum InUse {
    /// Wi-Fi, on the device, through the access point.
    Wifi { device: String, point: String },
    /// A cable, a phone or a modem, on the device.
    Device { device: String },
    /// A VPN, by its active connection.
    Vpn { active: String },
}

/// The connection as it is in use now.
pub struct Joined {
    addresses: Vec<String>,
    router: String,
    dns: Vec<String>,
    speed: Option<u32>,
    point: Option<Point>,
}

struct Point {
    strength: u8,
    frequency: u32,
    security: String,
}

enum Password {
    Unasked,
    Shown(String),
    Kept,
}

impl From<Option<String>> for Password {
    fn from(password: Option<String>) -> Self {
        password.map_or(Self::Kept, Self::Shown)
    }
}

/// What the details of the connection saved at a path, by that path, are
/// told; a page shown opens them and tells them the rest, closing them
/// once `update` is false.
#[derive(Clone)]
pub enum Message {
    /// The details of the connection saved at a path, called this, in use
    /// so if it is, opened.
    Open(String, String, Option<InUse>),
    Read(String, Rc<Settings>, Option<Rc<Joined>>),
    Autoconnect(String, bool),
    Metered(String, bool),
    PrivateAddress(String, usize),
    Reveal(String),
    Password(String, Option<String>),
    Share(String),
    Shared(String, Option<String>),
    CloseShare(String),
    Forget(String),
    Close(String),
}

/// The details of the connection saved at `path`, called `title`, shown
/// once they are read.
pub struct Details {
    nm: Rc<Nm>,
    path: String,
    title: String,
    settings: Option<Settings>,
    joined: Option<Rc<Joined>>,
    password: Password,
    shared: Option<(Image, f32)>,
}

impl Details {
    /// What a page holding `details` makes of `message`: details opened
    /// while it is `shown`, told the rest, and closed as they say.
    pub fn told(
        details: &mut Option<Self>,
        shown: bool,
        nm: &Rc<Nm>,
        ui: &Ui,
        sender: &meridian_toolkit::Sender<Shown>,
        message: &Shown,
    ) {
        match message {
            Shown::Details(Message::Open(path, title, in_use)) if shown => {
                *details = Some(Self::open(nm, sender, path, title, in_use.clone()));
            }
            Shown::Details(message) => {
                if let Some(open) = details
                    && !open.update(ui, sender, message)
                {
                    *details = None;
                }
            }
            Shown::Escape => {
                if let Some(open) = details
                    && !open.escape()
                {
                    *details = None;
                }
            }
            _ => {}
        }
    }

    fn open(
        nm: &Rc<Nm>,
        sender: &meridian_toolkit::Sender<Shown>,
        path: &str,
        title: &str,
        in_use: Option<InUse>,
    ) -> Self {
        if let Some(connection) = nm.connection() {
            let (sender, path) = (sender.clone(), path.to_owned());
            glib::spawn_future_local(async move {
                let settings = saved(&connection, &path).await;
                let joined = match in_use {
                    Some(in_use) => Some(Rc::new(joined_now(&connection, &in_use).await)),
                    None => None,
                };
                sender.send(Shown::Details(Message::Read(
                    path,
                    Rc::new(settings),
                    joined,
                )));
            });
        }
        Self {
            nm: Rc::clone(nm),
            path: path.to_owned(),
            title: title.to_owned(),
            settings: None,
            joined: None,
            password: Password::Unasked,
            shared: None,
        }
    }

    fn value(&self, setting: &str, key: &str) -> Option<glib::Variant> {
        self.settings.as_ref()?.get(setting)?.get(key).cloned()
    }

    fn wifi(&self) -> bool {
        self.value("connection", "type")
            .and_then(|kind| kind.get::<String>())
            .as_deref()
            == Some("802-11-wireless")
    }

    fn ssid(&self) -> String {
        self.value("802-11-wireless", "ssid")
            .and_then(|ssid| ssid.get::<Vec<u8>>())
            .map(|ssid| String::from_utf8_lossy(&ssid).into_owned())
            .unwrap_or_default()
    }

    /// Takes what is told it; false once it is to close.
    pub fn update(
        &mut self,
        ui: &Ui,
        sender: &meridian_toolkit::Sender<Shown>,
        message: &Message,
    ) -> bool {
        let path = match message {
            Message::Open(path, ..)
            | Message::Read(path, ..)
            | Message::Autoconnect(path, _)
            | Message::Metered(path, _)
            | Message::PrivateAddress(path, _)
            | Message::Reveal(path)
            | Message::Password(path, _)
            | Message::Share(path)
            | Message::Shared(path, _)
            | Message::CloseShare(path)
            | Message::Forget(path)
            | Message::Close(path) => path,
        };
        if *path != self.path {
            return true;
        }
        match message {
            Message::Open(..) => {}
            Message::Read(_, settings, joined) => {
                self.settings = Some((**settings).clone());
                self.joined.clone_from(joined);
            }
            &Message::Autoconnect(_, on) => {
                self.edit(move |settings| {
                    put(settings, "connection", "autoconnect", on.to_variant());
                });
            }
            &Message::Metered(_, metered) => {
                // Metered, or left for NetworkManager to guess.
                let metered = i32::from(metered);
                self.edit(move |settings| {
                    put(settings, "connection", "metered", metered.to_variant());
                });
            }
            &Message::PrivateAddress(_, at) => {
                if let Some(chosen) = PRIVATE_ADDRESSES.get(at) {
                    self.edit(move |settings| {
                        put(
                            settings,
                            "802-11-wireless",
                            "assigned-mac-address",
                            chosen.to_variant(),
                        );
                    });
                }
            }
            Message::Reveal(_) => self.ask_password(sender, false),
            Message::Password(_, password) => self.password = Password::from(password.clone()),
            Message::Share(_) => self.ask_password(sender, true),
            Message::Shared(_, password) => {
                self.password = Password::from(password.clone());
                let code = password
                    .as_ref()
                    .and_then(|password| qr_code(&join_code(&self.ssid(), password)));
                self.shared = code.and_then(|(side, pixels)| {
                    let image = ui
                        .display()?
                        .image_from_pixels(side, side, side * 4, &pixels)?;
                    Some((image, side as f32))
                });
            }
            Message::CloseShare(_) => self.shared = None,
            Message::Forget(_) => {
                self.nm.call(&self.path, CONNECTION, "Delete", None);
                return false;
            }
            Message::Close(_) => return false,
        }
        true
    }

    /// Escape pressed over it: the QR code closes, or the details do,
    /// false then.
    pub fn escape(&mut self) -> bool {
        self.shared.take().is_some()
    }

    fn edit(&mut self, change: impl Fn(&mut Settings) + 'static) {
        if let Some(settings) = &mut self.settings {
            change(settings);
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

    fn ask_password(&self, sender: &meridian_toolkit::Sender<Shown>, share: bool) {
        let Some(connection) = self.nm.connection() else {
            return;
        };
        let (sender, path) = (sender.clone(), self.path.clone());
        glib::spawn_future_local(async move {
            let secrets = connection
                .call_future(
                    Some(SERVICE),
                    &path,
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
            sender.send(Shown::Details(if share {
                Message::Shared(path, password)
            } else {
                Message::Password(path, password)
            }));
        });
    }

    /// The dialog, once the details are read.
    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    pub fn view(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        self.settings.as_ref()?;
        let path = self.path.clone();
        let told = |message: fn(String) -> Message| Shown::Details(message(path.clone()));
        if let Some((code, side)) = &self.shared {
            let content = column([
                image(code)
                    .least(*side, *side)
                    .align(Align::Center, Align::Center),
                label(gettext("Scan with a phone's camera to join"))
                    .opacity(meridian_toolkit::style::DIM)
                    .centred(),
            ])
            .spacing(12.0)
            .margin(Sides {
                top: 12.0,
                right: 24.0,
                bottom: 24.0,
                left: 24.0,
            });
            return Some(dialog(
                style,
                self.ssid(),
                0.0,
                told(Message::CloseShare),
                content,
            ));
        }
        let wifi = self.wifi();
        let mut groups = Vec::new();
        if let Some(joined) = &self.joined {
            let property = |title: String, value: String| {
                (!value.is_empty()).then(|| property_row(title.clone(), value).key(title))
            };
            let mut rows: Vec<View<Shown>> = [
                property(gettext("IP Address"), joined.addresses.join("\n")),
                property(gettext("Router"), joined.router.clone()),
                property(gettext("DNS"), joined.dns.join("\n")),
                joined.speed.filter(|&speed| speed > 0).and_then(|speed| {
                    property(
                        gettext("Speed"),
                        gettext_f("{speed} Mb/s", &[("speed", &speed.to_string())]),
                    )
                }),
            ]
            .into_iter()
            .flatten()
            .collect();
            if let Some(point) = &joined.point {
                rows.extend(
                    [
                        property(gettext("Signal"), format!("{}%", point.strength)),
                        property(gettext("Band"), band(point.frequency)),
                        property(gettext("Security"), point.security.clone()),
                    ]
                    .into_iter()
                    .flatten(),
                );
            }
            if !rows.is_empty() {
                groups.push(
                    preferences_group("", "", None, [boxed_list(style, false, None, rows)])
                        .key("joined"),
                );
            }
        }
        let autoconnect = self
            .value("connection", "autoconnect")
            .is_none_or(|on| on.get().unwrap_or(true));
        let metered = self
            .value("connection", "metered")
            .and_then(|metered| metered.get::<i32>())
            == Some(1);
        let mut rows = vec![
            switch_row(
                style,
                if wifi {
                    gettext("Join Automatically")
                } else {
                    gettext("Connect Automatically")
                },
                "",
                autoconnect,
                Shown::Details(Message::Autoconnect(path.clone(), !autoconnect)),
            )
            .key("autoconnect"),
            switch_row(
                style,
                gettext("Metered"),
                gettext("Apps hold back on large downloads"),
                metered,
                Shown::Details(Message::Metered(path.clone(), !metered)),
            )
            .key("metered"),
        ];
        if wifi {
            let address = self
                .value("802-11-wireless", "assigned-mac-address")
                .and_then(|address| address.get::<String>());
            let chosen = PRIVATE_ADDRESSES
                .iter()
                .position(|choice| Some(*choice) == address.as_deref())
                .unwrap_or(0);
            let open_id = format!("private-address:{path}");
            let picked_path = path.clone();
            rows.push(
                combo_row(
                    style,
                    gettext("Private Address"),
                    gettext("What this computer is known as on the network"),
                    &[gettext("Off"), gettext("Fixed"), gettext("Rotating")],
                    chosen,
                    ui.is_open(&open_id),
                    Shown::Open(open_id),
                    move |at| {
                        Shown::Both(Rc::from([
                            Shown::Dismiss,
                            Shown::Details(Message::PrivateAddress(picked_path.clone(), at)),
                        ]))
                    },
                    Shown::Dismiss,
                )
                .key("private-address"),
            );
        }
        groups.push(
            preferences_group("", "", None, [boxed_list(style, false, None, rows)]).key("joining"),
        );
        let key_management = self
            .value(SECURITY, "key-mgmt")
            .and_then(|key| key.get::<String>());
        if wifi && matches!(key_management.as_deref(), Some("wpa-psk" | "sae")) {
            let (shown, reveal) = match &self.password {
                Password::Unasked => (String::new(), true),
                Password::Shown(password) => (password.clone(), false),
                Password::Kept => (gettext("Not available"), false),
            };
            let mut suffixes = Vec::new();
            if reveal {
                suffixes.push(
                    flat_button(None, Some(gettext("Show")), "", told(Message::Reveal))
                        .key("reveal"),
                );
            }
            groups.push(
                preferences_group(
                    "",
                    "",
                    None,
                    [boxed_list(
                        style,
                        false,
                        None,
                        [
                            action_row(style, gettext("Password"), shown, [], suffixes, None)
                                .key("password"),
                            button_row(
                                style,
                                None,
                                gettext("Share with a Phone…"),
                                told(Message::Share),
                            )
                            .key("share"),
                        ],
                    )],
                )
                .key("password"),
            );
        }
        let forget = if wifi {
            gettext("Forget This Network")
        } else {
            gettext("Remove This Connection")
        };
        groups.push(
            pill(style, forget, Pill::Destructive)
                .on_press(told(Message::Forget))
                .align(Align::Center, Align::Center)
                .key("forget"),
        );
        Some(dialog(
            style,
            self.title.clone(),
            WIDTH,
            told(Message::Close),
            preferences_page(groups).grows_to(ui.dialog_room()),
        ))
    }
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

async fn joined_now(connection: &gio::DBusConnection, in_use: &InUse) -> Joined {
    let properties = |path: String, interface| async move {
        bus::properties(connection, SERVICE, &path, interface).await
    };
    // A device's addresses, or a VPN's own.
    let (configs, speed, point) = match in_use {
        InUse::Wifi { device, point } => (
            properties(device.clone(), DEVICE).await,
            None,
            Some(properties(point.clone(), ACCESS_POINT).await),
        ),
        InUse::Device { device } => (
            properties(device.clone(), DEVICE).await,
            get(&properties(device.clone(), WIRED).await, "Speed"),
            None,
        ),
        InUse::Vpn { active } => (properties(active.clone(), ACTIVE).await, None, None),
    };
    let ip4 = properties(path_of(&configs, "Ip4Config"), IP4_CONFIG).await;
    let ip6 = properties(path_of(&configs, "Ip6Config"), IP6_CONFIG).await;
    let listed = |config: &Properties, key: &str| -> Vec<String> {
        get::<Vec<HashMap<String, glib::Variant>>>(config, key)
            .unwrap_or_default()
            .iter()
            .filter_map(|entry| entry.get("address")?.get::<String>())
            .collect()
    };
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
        speed,
        point: point.map(|point| {
            let flag = |key: &str| get::<u32>(&point, key).unwrap_or(0);
            Point {
                strength: get(&point, "Strength").unwrap_or(0),
                frequency: get(&point, "Frequency").unwrap_or(0),
                security: security(flag("Flags"), flag("WpaFlags"), flag("RsnFlags")),
            }
        }),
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

fn qr_code(text: &str) -> Option<(u32, Vec<u8>)> {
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
    Some((u32::try_from(side).ok()?, pixels))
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
