//! Wi-Fi: switched on and off, the networks in reach to join, one that
//! hides its name, and those joined before with their details, from
//! `NetworkManager`.

use std::{collections::HashMap, rc::Rc};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::{
    Align, Answer, Secret, Sender, View, action_row, boxed_list, combo_row, entry, entry_row,
    form_dialog, icon, preferences_group, preferences_page, row, secret_entry, style::Style,
    switch,
};

use crate::{
    bus::object_path,
    connection_details::{Details, InUse},
    network::{AccessPoint, Known, MANAGER, Nm, PATH, details_button, signal_icon},
    rows::{SUFFIX_SPACING, button_row},
    window::{Asked, Message as Shown, Page, Reply, Ui},
};

const DIALOG_WIDTH: f32 = 420.0;
const SECURITY: &str = "wifi:security";
const KEY_MANAGEMENT: [Option<&str>; 3] = [None, Some("wpa-psk"), Some("sae")];

#[derive(Clone)]
pub enum Message {
    Switch(bool),
    Join(Rc<AccessPoint>),
    /// A network joined anew with the password typed for it.
    JoinWith(Rc<AccessPoint>, Secret),
    Hidden,
    HiddenName(String),
    HiddenSecurity(usize),
    HiddenPassword(Secret),
    JoinHidden,
    CloseHidden,
}

#[derive(Default)]
struct Hidden {
    ssid: String,
    security: usize,
    password: Secret,
}

impl Hidden {
    fn ready(&self) -> bool {
        // WPA asks for 8 characters at least.
        !self.ssid.trim().is_empty()
            && (self.security == 0 || self.password.as_str().chars().count() >= 8)
    }
}

struct Wifi {
    sender: Sender<Shown>,
    nm: Rc<Nm>,
    details: Option<Details>,
    shown: bool,
    hidden: Option<Hidden>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(Wifi {
        sender: sender.clone(),
        nm: Nm::follow(sender),
        details: None,
        shown: false,
        hidden: None,
    })
}

fn told(message: Message) -> Shown {
    Shown::Wifi(message)
}

impl Page for Wifi {
    fn update(&mut self, ui: &Ui, message: &Shown) {
        let message = match message {
            Shown::Wifi(message) => message,
            Shown::Escape if self.hidden.is_some() => &Message::CloseHidden,
            _ => {
                Details::told(
                    &mut self.details,
                    self.shown,
                    &self.nm,
                    ui,
                    &self.sender,
                    message,
                );
                return;
            }
        };
        match message {
            &Message::Switch(on) => self
                .nm
                .set(PATH, MANAGER, "WirelessEnabled", on.to_variant()),
            Message::Join(point) => self.join(point),
            Message::JoinWith(point, password) => {
                let device = self.nm.snapshot.borrow().wifi_device.clone();
                if let Some(device) = device {
                    self.add_and_activate(&device, point, Some(password));
                }
            }
            Message::Hidden => self.hidden = Some(Hidden::default()),
            Message::HiddenName(ssid) => {
                if let Some(hidden) = &mut self.hidden {
                    hidden.ssid.clone_from(ssid);
                }
            }
            &Message::HiddenSecurity(at) => {
                if let Some(hidden) = &mut self.hidden {
                    hidden.security = at;
                }
            }
            Message::HiddenPassword(password) => {
                if let Some(hidden) = &mut self.hidden {
                    hidden.password = password.clone();
                }
            }
            Message::JoinHidden => {
                if let Some(hidden) = self.hidden.take_if(|hidden| hidden.ready()) {
                    let key_management = KEY_MANAGEMENT.get(hidden.security).copied().flatten();
                    self.add_hidden(hidden.ssid.trim(), key_management, &hidden.password);
                }
            }
            Message::CloseHidden => self.hidden = None,
        }
    }

    fn view(&self, _: &Ui, style: &Style) -> View<Shown> {
        let snapshot = self.nm.snapshot.borrow();
        let present = snapshot.wifi_device.is_some();
        let shown = present && snapshot.wifi_on;
        let description = match (present, snapshot.wifi_on) {
            (false, _) => gettext("No Wi-Fi adapter"),
            (true, false) => gettext("Wi-Fi is off"),
            (true, true) => String::new(),
        };
        let header = switch(style, snapshot.wifi_on)
            .accessible_name(gettext("Wi-Fi"))
            .sensitive(present)
            .on_press(told(Message::Switch(!snapshot.wifi_on)))
            .align(Align::Center, Align::Center)
            .key("switch");
        let mut lists = Vec::new();
        if shown && !snapshot.points.is_empty() {
            lists.push(
                boxed_list(
                    style,
                    false,
                    None,
                    snapshot.points.iter().map(|point| {
                        self.point_row(style, point, point.path == snapshot.active_point)
                    }),
                )
                .key("networks"),
            );
        }
        if shown {
            lists.push(
                boxed_list(
                    style,
                    false,
                    None,
                    [button_row(
                        style,
                        None,
                        gettext("Other Network…"),
                        told(Message::Hidden),
                    )],
                )
                .key("other"),
            );
        }
        let mut groups = vec![
            preferences_group(
                gettext("Wi-Fi"),
                description,
                Some(header),
                [meridian_toolkit::column(lists).spacing(12.0)],
            )
            .key("wifi"),
        ];
        if !snapshot.known.is_empty() {
            groups.push(
                preferences_group(
                    gettext("Known Networks"),
                    gettext("Joined again whenever they are in reach"),
                    None,
                    [boxed_list(
                        style,
                        false,
                        None,
                        snapshot.known.iter().map(|known| {
                            action_row(
                                style,
                                known.name.clone(),
                                "",
                                [],
                                [self.details_button(known)],
                                None,
                            )
                            .key(known.path.clone())
                        }),
                    )],
                )
                .key("known"),
            );
        }
        preferences_page(groups)
    }

    fn showing(&mut self, shown: bool) {
        self.shown = shown;
    }

    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        if let Some(hidden) = &self.hidden {
            return Some(Self::hidden_dialog(ui, style, hidden));
        }
        self.details.as_ref()?.view(ui, style)
    }
}

impl Wifi {
    fn point_row(&self, style: &Style, point: &AccessPoint, active: bool) -> View<Shown> {
        let mut suffixes = Vec::new();
        if active {
            suffixes.push(icon("object-select-symbolic", 16.0));
        }
        if point.secured {
            suffixes.push(icon("network-wireless-encrypted-symbolic", 16.0));
        }
        let known = (self.nm.snapshot.borrow().known.iter())
            .find(|known| known.ssid == point.ssid.as_bytes())
            .cloned();
        if let (true, Some(known)) = (active, known) {
            suffixes.push(self.details_button(&known));
        }
        action_row(
            style,
            point.ssid.clone(),
            if active {
                gettext("Connected")
            } else {
                String::new()
            },
            [icon(signal_icon(point.strength), 16.0)],
            [row(suffixes).spacing(SUFFIX_SPACING)],
            (!active).then(|| told(Message::Join(Rc::new(point.clone())))),
        )
        .key(point.path.clone())
    }

    fn details_button(&self, known: &Known) -> View<Shown> {
        let snapshot = self.nm.snapshot.borrow();
        let in_use = (snapshot.points.iter())
            .find(|point| point.path == snapshot.active_point)
            .filter(|point| point.ssid.as_bytes() == known.ssid)
            .and_then(|point| {
                Some(InUse::Wifi {
                    device: snapshot.wifi_device.clone()?,
                    point: point.path.clone(),
                })
            });
        details_button(&known.path, &known.name, in_use)
    }

    fn hidden_dialog(ui: &Ui, style: &Style, hidden: &Hidden) -> View<Shown> {
        let focused = ui.draft("wifi:ssid").is_some();
        let ssid = entry(&hidden.ssid)
            .on_input(|text| told(Message::HiddenName(text)))
            .on_submit(told(Message::JoinHidden))
            .on_focus(|focus| {
                if focus {
                    Shown::Draft("wifi:ssid".to_owned(), String::new())
                } else {
                    Shown::Undraft("wifi:ssid".to_owned())
                }
            })
            .take_focus("ssid")
            .align(Align::Fill, Align::Center);
        let mut rows = vec![
            entry_row(
                style,
                gettext("Network Name"),
                focused,
                hidden.ssid.is_empty(),
                ssid,
                [],
            )
            .key("ssid"),
            combo_row(
                style,
                gettext("Security"),
                "",
                &[
                    gettext("None"),
                    gettext("WPA/WPA2 Personal"),
                    gettext("WPA3 Personal"),
                ],
                hidden.security,
                ui.is_open(SECURITY),
                Shown::Open(SECURITY.to_owned()),
                |at| {
                    Shown::Both(Rc::from([
                        Shown::Dismiss,
                        told(Message::HiddenSecurity(at)),
                    ]))
                },
                Shown::Dismiss,
            )
            .key("security"),
        ];
        if hidden.security != 0 {
            let focused = ui.draft("wifi:password").is_some();
            let password = secret_entry(&hidden.password)
                .on_secret_input(|text| told(Message::HiddenPassword(text)))
                .on_submit(told(Message::JoinHidden))
                .on_focus(|focus| {
                    if focus {
                        Shown::Draft("wifi:password".to_owned(), String::new())
                    } else {
                        Shown::Undraft("wifi:password".to_owned())
                    }
                })
                .align(Align::Fill, Align::Center);
            rows.push(
                entry_row(
                    style,
                    gettext("Password"),
                    focused,
                    hidden.password.is_empty(),
                    password,
                    [],
                )
                .key("password"),
            );
        }
        let content = preferences_page([preferences_group(
            "",
            gettext("A network that does not show its name"),
            None,
            [boxed_list(style, false, None, rows)],
        )])
        .grows_to(ui.dialog_room());
        form_dialog(
            style,
            gettext("Other Network"),
            DIALOG_WIDTH,
            (gettext("Cancel"), told(Message::CloseHidden)),
            (
                gettext("Join"),
                hidden.ready().then(|| told(Message::JoinHidden)),
            ),
            content,
        )
    }

    fn add_hidden(&self, ssid: &str, key_management: Option<&str>, password: &Secret) {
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
                    ("psk".to_owned(), password.as_str().to_variant()),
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

    fn join(&self, point: &AccessPoint) {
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
            None if point.secured => self.ask_password(point),
            None => self.add_and_activate(&device, point, None),
        }
    }

    fn ask_password(&self, point: &AccessPoint) {
        let point = Rc::new(point.clone());
        self.sender.send(Shown::Ask(Rc::new(Asked {
            field: Some(String::new()),
            secret: true,
            ..Asked::new(
                gettext("Wi-Fi Password"),
                gettext_f(
                    "“{network}” needs a password to join.",
                    &[("network", &point.ssid)],
                ),
                vec![
                    Reply::close(gettext("Cancel")),
                    Reply::with_text(gettext("Join"), Answer::Suggested, move |password| {
                        told(Message::JoinWith(Rc::clone(&point), Secret::from(password)))
                    }),
                ],
            )
        })));
    }

    fn add_and_activate(&self, device: &str, point: &AccessPoint, password: Option<&Secret>) {
        let mut settings: HashMap<String, HashMap<String, glib::Variant>> = HashMap::new();
        if let Some(password) = password {
            settings.insert(
                "802-11-wireless-security".to_owned(),
                HashMap::from([
                    ("key-mgmt".to_owned(), "wpa-psk".to_variant()),
                    ("psk".to_owned(), password.as_str().to_variant()),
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
