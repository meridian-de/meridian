//! Wi-Fi: switched on and off, the networks in reach to join, one that
//! hides its name, and those joined before with their details, from
//! `NetworkManager`.

use meridian_locale::tr;
use std::{collections::HashMap, rc::Rc};

use meridian_toolkit::{
    Align, Answer, Secret, Sender, View, Widget, WidgetAccess, WidgetInput, WidgetLayout,
    card_list, combo_row, entry, entry_row, form_dialog, icon, list_row, password_entry, row,
    section, sections, switch,
};

use meridian_services::nm::{MANAGER, PATH};

use crate::{
    bus::{Properties, object_path, owned},
    connection_details::{Details, InUse},
    network::{AccessPoint, Known, Nm, details_button, signal_icon},
    rows::{SUFFIX_SPACING, button_row},
    window::{Asked, Message as Shown, Page, Reply, Ui},
};

const DIALOG_WIDTH: f32 = 420.0;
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
            &Message::Switch(on) => self.nm.set(PATH, MANAGER, "WirelessEnabled", owned(on)),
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

    fn view(&self, _: &Ui) -> View<Shown> {
        let snapshot = self.nm.snapshot.borrow();
        let present = snapshot.wifi_device.is_some();
        let shown = present && snapshot.wifi_on;
        let description = match (present, snapshot.wifi_on) {
            (false, _) => tr!("no-wi-fi-adapter"),
            (true, false) => tr!("wi-fi-is-off"),
            (true, true) => String::new(),
        };
        let header = switch(snapshot.wifi_on)
            .accessible_name(tr!("wi-fi"))
            .enabled(present)
            .on_press(told(Message::Switch(!snapshot.wifi_on)))
            .align(Align::Center, Align::Center)
            .key("switch");
        let mut lists = Vec::new();
        if shown && !snapshot.points.is_empty() {
            lists.push(
                card_list(
                    snapshot
                        .points
                        .iter()
                        .map(|point| self.point_row(point, point.path == snapshot.active_point)),
                )
                .key("networks"),
            );
        }
        if shown {
            lists.push(
                card_list([button_row(tr!("other-network"), told(Message::Hidden))]).key("other"),
            );
        }
        let mut groups = vec![
            section(tr!("wi-fi"))
                .description(description)
                .suffix(header)
                .content(meridian_toolkit::column(lists).spacing(12.0))
                .key("wifi"),
        ];
        if !snapshot.known.is_empty() {
            groups.push(
                section(tr!("known-networks"))
                    .description(tr!("joined-again-whenever-they-are-in"))
                    .rows(snapshot.known.iter().map(|known| {
                        list_row(known.name.clone())
                            .suffix(self.details_button(known))
                            .key(known.path.clone())
                    }))
                    .key("known"),
            );
        }
        sections(groups).into()
    }

    fn showing(&mut self, shown: bool) {
        self.shown = shown;
    }

    fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        if let Some(hidden) = &self.hidden {
            return Some(Self::hidden_dialog(ui, hidden));
        }
        self.details.as_ref()?.view(ui)
    }
}

impl Wifi {
    fn point_row(&self, point: &AccessPoint, active: bool) -> View<Shown> {
        let mut suffixes: Vec<View<_>> = Vec::new();
        if active {
            suffixes.push(icon("object-select-symbolic", 16.0).into());
        }
        if point.security.is_secured() {
            suffixes.push(icon("network-wireless-encrypted-symbolic", 16.0).into());
        }
        let known = (self.nm.snapshot.borrow().known.iter())
            .find(|known| known.ssid == point.ssid.as_bytes())
            .cloned();
        if let (true, Some(known)) = (active, known) {
            suffixes.push(self.details_button(&known));
        }
        list_row(point.ssid.clone())
            .subtitle(if active {
                tr!("connected")
            } else {
                String::new()
            })
            .prefix(icon(signal_icon(point.strength), 16.0))
            .suffix(row(suffixes).spacing(SUFFIX_SPACING))
            .on_press_maybe((!active).then(|| told(Message::Join(Rc::new(point.clone())))))
            .key(point.path.clone())
            .into()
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

    fn hidden_dialog(ui: &Ui, hidden: &Hidden) -> View<Shown> {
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
            .focus_on_show()
            .align(Align::Fill, Align::Center);
        let mut rows = vec![
            View::from(entry_row(tr!("network-name"), ssid).key("ssid")),
            combo_row(
                tr!("security"),
                &[tr!("none"), tr!("wpa-wpa2-personal"), tr!("wpa3-personal")],
                hidden.security,
                |at| told(Message::HiddenSecurity(at)),
            )
            .key("security")
            .into(),
        ];
        if hidden.security != 0 {
            let password = password_entry(&hidden.password)
                .on_password_input(|text| told(Message::HiddenPassword(text)))
                .on_submit(told(Message::JoinHidden))
                .on_focus(|focus| {
                    if focus {
                        Shown::Draft("wifi:password".to_owned(), String::new())
                    } else {
                        Shown::Undraft("wifi:password".to_owned())
                    }
                })
                .align(Align::Fill, Align::Center);
            rows.push(entry_row(tr!("password"), password).key("password").into());
        }
        let content = sections([section("")
            .description(tr!("a-network-that-does-not-show"))
            .rows(rows)])
        .scrolled()
        .max_content_size(ui.dialog_room());
        form_dialog(tr!("other-network-2"), content)
            .width(DIALOG_WIDTH)
            .cancel(tr!("cancel"), told(Message::CloseHidden))
            .confirm(
                tr!("join"),
                hidden.ready().then(|| told(Message::JoinHidden)),
            )
            .into()
    }

    fn add_hidden(&self, ssid: &str, key_management: Option<&str>, password: &Secret) {
        let Some(device) = self.nm.snapshot.borrow().wifi_device.clone() else {
            return;
        };
        let mut settings: HashMap<String, Properties> = HashMap::from([(
            "802-11-wireless".to_owned(),
            HashMap::from([
                ("ssid".to_owned(), owned(ssid.as_bytes())),
                ("hidden".to_owned(), owned(true)),
            ]),
        )]);
        if let Some(key_management) = key_management {
            settings.insert(
                "802-11-wireless-security".to_owned(),
                HashMap::from([
                    ("key-mgmt".to_owned(), owned(key_management)),
                    ("psk".to_owned(), owned(password.as_str())),
                ]),
            );
        }
        self.nm.call(
            PATH,
            MANAGER,
            "AddAndActivateConnection",
            (settings, object_path(&device), object_path("/")),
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
                (
                    object_path(&saved),
                    object_path(&device),
                    object_path(&point.path),
                ),
            ),
            None if point.security.is_secured() => self.ask_password(point),
            None => self.add_and_activate(&device, point, None),
        }
    }

    fn ask_password(&self, point: &AccessPoint) {
        let point = Rc::new(point.clone());
        self.sender.send(Shown::Ask(Rc::new(Asked {
            field: Some(String::new()),
            secret: true,
            ..Asked::new(
                tr!("wi-fi-password"),
                tr!("network-needs-a-password-to-join", network = &point.ssid),
                vec![
                    Reply::close(tr!("cancel")),
                    Reply::with_text(tr!("join"), Answer::Suggested, move |password| {
                        told(Message::JoinWith(Rc::clone(&point), Secret::from(password)))
                    }),
                ],
            )
        })));
    }

    fn add_and_activate(&self, device: &str, point: &AccessPoint, password: Option<&Secret>) {
        let settings = join_settings(point, password);
        self.nm.call(
            PATH,
            MANAGER,
            "AddAndActivateConnection",
            (settings, object_path(device), object_path(&point.path)),
        );
    }
}

fn join_settings(point: &AccessPoint, password: Option<&Secret>) -> HashMap<String, Properties> {
    let mut settings = HashMap::new();
    if let Some(password) = password {
        let key_mgmt = point.security.key_mgmt().unwrap_or("wpa-psk");
        settings.insert(
            "802-11-wireless-security".to_owned(),
            HashMap::from([
                ("key-mgmt".to_owned(), owned(key_mgmt)),
                ("psk".to_owned(), owned(password.as_str())),
            ]),
        );
    }
    settings
}

#[cfg(test)]
mod tests {
    use meridian_services::nm::WifiSecurity;

    use super::*;
    use crate::bus::get;

    fn point(security: WifiSecurity) -> AccessPoint {
        AccessPoint {
            path: "/org/freedesktop/NetworkManager/AccessPoint/1".to_owned(),
            ssid: "Office".to_owned(),
            strength: 80,
            security,
        }
    }

    #[test]
    fn join_settings_selects_sae_for_wpa3_only_aps() {
        let password = Secret::from("correct horse".to_owned());

        let sae = join_settings(&point(WifiSecurity::Sae), Some(&password));
        let security = &sae["802-11-wireless-security"];
        assert_eq!(get::<String>(security, "key-mgmt").as_deref(), Some("sae"));
        assert_eq!(
            get::<String>(security, "psk").as_deref(),
            Some("correct horse")
        );

        let psk = join_settings(&point(WifiSecurity::Psk), Some(&password));
        let security = &psk["802-11-wireless-security"];
        assert_eq!(
            get::<String>(security, "key-mgmt").as_deref(),
            Some("wpa-psk")
        );

        assert_eq!(
            join_settings(&point(WifiSecurity::Open), None),
            HashMap::default()
        );
    }
}
