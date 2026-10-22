//! The power mode power-profiles-daemon keeps, the battery's percentage in
//! the top bar while `UPower` tells of a battery, when the computer suspends,
//! when the screen blanks and what the power button does.

use std::collections::HashMap;

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_noop};
use meridian_toolkit::{
    Sender, View, action_row, boxed_list, preferences_group, preferences_page, radio, style::Style,
};

use crate::{
    rows::{Choice, choices, describe_seconds, follow, installed_settings, switch},
    window::{Message as Shown, Page, Ui},
};

const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const MODES: [(&str, &str, &str); 3] = [
    (
        "performance",
        gettext_noop("Performance"),
        gettext_noop("Fastest, using the most power"),
    ),
    (
        "balanced",
        gettext_noop("Balanced"),
        gettext_noop("Fast when needed, saving power otherwise"),
    ),
    (
        "power-saver",
        gettext_noop("Power Saver"),
        gettext_noop("Slower and cooler, for the battery to last"),
    ),
];

#[derive(Clone)]
pub enum Message {
    Profiles(gio::DBusProxy),
    Modes {
        offered: Vec<String>,
        active: Option<String>,
    },
    Battery(bool),
    Hibernates(bool),
    SetMode(&'static str),
}

struct Power {
    session: Option<gio::Settings>,
    behaviour: Option<gio::Settings>,
    interface: Option<gio::Settings>,
    profiles: Option<gio::DBusProxy>,
    offered: Vec<String>,
    active: Option<String>,
    battery: bool,
    hibernates: Option<bool>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    follow_power_mode(sender);
    follow_battery(sender);
    let told = sender.clone();
    glib::spawn_future_local(async move {
        told.send(Shown::Power(Message::Hibernates(can_hibernate().await)));
    });
    Box::new(Power {
        session: installed_settings(sender, "org.gnome.desktop.session"),
        behaviour: installed_settings(sender, "org.meridian.behaviour"),
        interface: installed_settings(sender, "org.gnome.desktop.interface"),
        profiles: None,
        offered: Vec::new(),
        active: None,
        battery: false,
        hibernates: None,
    })
}

impl Page for Power {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let Shown::Power(message) = message else {
            return;
        };
        match message {
            Message::Profiles(proxy) => self.profiles = Some(proxy.clone()),
            Message::Modes { offered, active } => {
                self.offered.clone_from(offered);
                self.active.clone_from(active);
            }
            &Message::Battery(battery) => self.battery = battery,
            &Message::Hibernates(hibernates) => self.hibernates = Some(hibernates),
            &Message::SetMode(mode) => {
                if self.active.as_deref() != Some(mode)
                    && let Some(proxy) = &self.profiles
                {
                    set_mode(proxy, mode);
                    self.active = Some(mode.to_owned());
                }
            }
        }
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let mut groups = Vec::new();
        if !self.offered.is_empty() {
            let rows = MODES
                .iter()
                .filter(|(mode, ..)| self.offered.iter().any(|offered| offered == mode))
                .map(|&(mode, title, subtitle)| {
                    action_row(
                        style,
                        gettext(title),
                        gettext(subtitle),
                        [radio(style, self.active.as_deref() == Some(mode))],
                        [],
                        Some(Shown::Power(Message::SetMode(mode))),
                    )
                    .key(mode)
                });
            groups.push(
                preferences_group(
                    gettext("Power Mode"),
                    "",
                    None,
                    [boxed_list(style, false, None, rows)],
                )
                .key("mode"),
            );
        }
        if self.battery
            && let Some(interface) = &self.interface
        {
            groups.push(
                preferences_group(
                    gettext("Battery"),
                    "",
                    None,
                    [boxed_list(
                        style,
                        false,
                        None,
                        [switch(
                            style,
                            interface,
                            "show-battery-percentage",
                            gettext("Show Battery Percentage"),
                            gettext("Beside the battery in the top bar"),
                        )],
                    )],
                )
                .key("battery"),
            );
        }
        if let Some(session) = &self.session {
            let delays = [60u32, 120, 180, 240, 300, 480, 600, 720, 900, 0];
            groups.push(
                preferences_group(
                    gettext("Screen"),
                    "",
                    None,
                    [boxed_list(
                        style,
                        false,
                        None,
                        [choices(
                            ui,
                            style,
                            session,
                            "idle-delay",
                            gettext("Blank Screen Delay"),
                            gettext("How long without input before the screen turns off"),
                            seconds(&delays),
                            Some(describe_seconds),
                        )],
                    )],
                )
                .key("blank"),
            );
        }
        if let Some(behaviour) = &self.behaviour {
            let delays = [300u32, 600, 900, 1200, 1800, 2700, 3600, 0];
            let mut rows = Vec::new();
            if self.battery {
                rows.push(choices(
                    ui,
                    style,
                    behaviour,
                    "idle-suspend-on-battery",
                    gettext("On Battery"),
                    "",
                    seconds(&delays),
                    Some(describe_seconds),
                ));
            }
            rows.push(choices(
                ui,
                style,
                behaviour,
                "idle-suspend-plugged-in",
                gettext("Plugged In"),
                "",
                seconds(&delays),
                Some(describe_seconds),
            ));
            groups.push(
                preferences_group(
                    gettext("Automatic Suspend"),
                    gettext("How long without input before the computer suspends"),
                    None,
                    [boxed_list(style, false, None, rows)],
                )
                .key("suspend"),
            );
            if let Some(hibernates) = self.hibernates {
                let mut actions = vec![
                    Choice::new("power-off", gettext("Power Off")),
                    Choice::new("suspend", gettext("Suspend")),
                ];
                if hibernates {
                    actions.push(Choice::new("hibernate", gettext("Hibernate")));
                }
                actions.push(Choice::new("screen-off", gettext("Turn Off the Screen")));
                groups.push(
                    preferences_group(
                        "",
                        "",
                        None,
                        [boxed_list(
                            style,
                            false,
                            None,
                            [choices(
                                ui,
                                style,
                                behaviour,
                                "power-button",
                                gettext("Power Button"),
                                gettext("What pressing it does"),
                                actions,
                                Some(|_| gettext("Hibernate")),
                            )]
                            .into_iter()
                            .chain(
                                (behaviour.string("power-button") == "screen-off").then(|| {
                                    switch(
                                        style,
                                        behaviour,
                                        "power-button-locks",
                                        gettext("Lock the Screen"),
                                        gettext("As the power button turns it off"),
                                    )
                                }),
                            ),
                        )],
                    )
                    .key("button"),
                );
            }
        }
        preferences_page(groups)
    }
}

fn seconds(delays: &[u32]) -> Vec<Choice> {
    delays
        .iter()
        .map(|&delay| {
            let label = if delay == 0 {
                gettext("Never")
            } else {
                describe_seconds(&delay.to_variant())
            };
            Choice::new(delay, label)
        })
        .collect()
}

fn follow_power_mode(sender: &Sender<Shown>) {
    let sender = sender.clone();
    glib::spawn_future_local(async move {
        let Ok(proxy) = gio::DBusProxy::for_bus_future(
            gio::BusType::System,
            gio::DBusProxyFlags::NONE,
            None,
            PROFILES,
            PROFILES_PATH,
            PROFILES,
        )
        .await
        else {
            return;
        };
        sender.send(Shown::Power(Message::Profiles(proxy.clone())));
        follow(&proxy, move |proxy| {
            let offered: Vec<String> = if proxy.name_owner().is_some() {
                proxy
                    .cached_property("Profiles")
                    .and_then(|profiles| profiles.get::<Vec<HashMap<String, glib::Variant>>>())
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|profile| profile.get("Profile")?.get())
                    .collect()
            } else {
                Vec::new()
            };
            let active = proxy
                .cached_property("ActiveProfile")
                .and_then(|active| active.get());
            sender.send(Shown::Power(Message::Modes { offered, active }));
        });
    });
}

fn set_mode(proxy: &gio::DBusProxy, mode: &'static str) {
    let connection = proxy.connection();
    glib::spawn_future_local(async move {
        let set = connection
            .call_future(
                Some(PROFILES),
                PROFILES_PATH,
                "org.freedesktop.DBus.Properties",
                "Set",
                Some(&(PROFILES, "ActiveProfile", mode.to_variant()).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await;
        if let Err(error) = set {
            tracing::warn!("the power mode was not set to {mode}: {error}");
        }
    });
}

async fn can_hibernate() -> bool {
    let Ok(bus) = gio::bus_get_future(gio::BusType::System).await else {
        return false;
    };
    bus.call_future(
        Some("org.freedesktop.login1"),
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
        "CanHibernate",
        None,
        glib::VariantTy::new("(s)").ok(),
        gio::DBusCallFlags::NONE,
        -1,
    )
    .await
    .ok()
    .and_then(|reply| reply.get::<(String,)>())
    .is_some_and(|(answer,)| answer == "yes" || answer == "challenge")
}

fn follow_battery(sender: &Sender<Shown>) {
    let sender = sender.clone();
    glib::spawn_future_local(async move {
        let Ok(proxy) = gio::DBusProxy::for_bus_future(
            gio::BusType::System,
            gio::DBusProxyFlags::DO_NOT_AUTO_START,
            None,
            "org.freedesktop.UPower",
            "/org/freedesktop/UPower/devices/DisplayDevice",
            "org.freedesktop.UPower.Device",
        )
        .await
        else {
            return;
        };
        follow(&proxy, move |proxy| {
            let present = proxy
                .cached_property("IsPresent")
                .and_then(|present| present.get())
                .unwrap_or(false);
            sender.send(Shown::Power(Message::Battery(
                proxy.name_owner().is_some() && present,
            )));
        });
    });
}
