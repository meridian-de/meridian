//! The power mode power-profiles-daemon keeps; while `UPower` tells of a
//! battery, how it is, the limit to its charge, its percentage in the top
//! bar and what happens as it runs low; when the computer suspends, when
//! the screen blanks and what the power button does.

use std::collections::HashMap;

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f, gettext_noop};
use meridian_toolkit::{
    Sender, View, action_row, boxed_list, preferences_group, preferences_page, radio, style::Style,
    switch_row,
};

use crate::{
    rows::{Choice, choices, describe_seconds, follow, installed_settings, property_row, switch},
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

const UPOWER: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const DEVICE: &str = "org.freedesktop.UPower.Device";
const BATTERY: u32 = 2;
const STATES: [(u32, &str); 6] = [
    (1, gettext_noop("Charging")),
    (2, gettext_noop("Discharging")),
    (3, gettext_noop("Empty")),
    (4, gettext_noop("Fully Charged")),
    (5, gettext_noop("Not Charging")),
    (6, gettext_noop("Discharging")),
];
const LOW_LEVELS: [u32; 6] = [10, 15, 20, 25, 30, 40];
const CRITICAL_LEVELS: [u32; 5] = [2, 3, 5, 7, 10];

/// How the battery stands, as the display device of `UPower` tells it.
#[derive(Clone, Debug, PartialEq)]
pub struct Charge {
    percentage: f64,
    state: u32,
    to_empty: i64,
    to_full: i64,
}

/// What the battery itself tells: how much it holds against when it was
/// new, how many times it was charged, and the limit to its charge where
/// it has one.
#[derive(Clone, Debug, PartialEq)]
pub struct Health {
    capacity: f64,
    cycles: i32,
    limit: Option<(bool, u32, u32)>,
}

#[derive(Clone)]
pub enum Message {
    Profiles(gio::DBusProxy),
    Modes {
        offered: Vec<String>,
        active: Option<String>,
    },
    Battery(Option<Charge>),
    OnBattery(bool),
    Device(gio::DBusProxy, Health),
    SetMode(&'static str),
    LimitCharging(bool),
}

struct Power {
    session: Option<gio::Settings>,
    behaviour: Option<gio::Settings>,
    interface: Option<gio::Settings>,
    panel: Option<gio::Settings>,
    profiles: Option<gio::DBusProxy>,
    offered: Vec<String>,
    active: Option<String>,
    battery: Option<Charge>,
    on_battery: bool,
    device: Option<(gio::DBusProxy, Health)>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    follow_power_mode(sender);
    follow_battery(sender);
    follow_on_battery(sender);
    follow_device(sender);
    Box::new(Power {
        session: installed_settings(sender, "org.gnome.desktop.session"),
        behaviour: installed_settings(sender, "org.meridian.behaviour"),
        interface: installed_settings(sender, "org.gnome.desktop.interface"),
        panel: installed_settings(sender, "org.meridian.panel"),
        profiles: None,
        offered: Vec::new(),
        active: None,
        battery: None,
        on_battery: false,
        device: None,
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
            Message::Battery(battery) => self.battery.clone_from(battery),
            &Message::OnBattery(on_battery) => self.on_battery = on_battery,
            Message::Device(device, health) => self.device = Some((device.clone(), health.clone())),
            &Message::LimitCharging(on) => {
                if let Some((device, health)) = &mut self.device {
                    limit_charging(device, on);
                    if let Some(limit) = &mut health.limit {
                        limit.0 = on;
                    }
                }
            }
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
        if let Some(charge) = &self.battery {
            groups.push(
                preferences_group(
                    gettext("Battery"),
                    "",
                    None,
                    [boxed_list(
                        style,
                        false,
                        None,
                        self.battery_rows(ui, style, charge),
                    )],
                )
                .key("battery"),
            );
            if let Some(behaviour) = &self.behaviour {
                groups.push(
                    preferences_group(
                        gettext("Low Battery"),
                        gettext("While the computer runs on its battery"),
                        None,
                        [boxed_list(
                            style,
                            false,
                            None,
                            [
                                choices(
                                    ui,
                                    style,
                                    behaviour,
                                    "low-battery-level",
                                    gettext("Low At"),
                                    gettext("A notification warns of it"),
                                    percentages(&LOW_LEVELS),
                                    Some(describe_percentage),
                                ),
                                switch(
                                    style,
                                    behaviour,
                                    "low-battery-power-saver",
                                    gettext("Power Saver When Low"),
                                    gettext("Until the computer is plugged in"),
                                ),
                                choices(
                                    ui,
                                    style,
                                    behaviour,
                                    "critical-battery-level",
                                    gettext("Critical At"),
                                    gettext("A notification warns again"),
                                    percentages(&CRITICAL_LEVELS),
                                    Some(describe_percentage),
                                ),
                            ],
                        )],
                    )
                    .key("low"),
                );
            }
        }
        if let Some(session) = &self.session {
            let delays: &[u32] = if meridian_device::Device::current().handheld() {
                &[15, 30, 60, 120, 300, 600, 1800, 0]
            } else {
                &[60, 120, 180, 240, 300, 480, 600, 720, 900, 0]
            };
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
                            seconds(delays),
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
            if self.battery.is_some() {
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
            // A phone's or a tablet's button turns the screen off and on.
            if meridian_device::Device::current().handheld() {
                groups.push(
                    preferences_group(
                        "",
                        "",
                        None,
                        [boxed_list(
                            style,
                            false,
                            None,
                            [switch(
                                style,
                                behaviour,
                                "double-tap-to-wake",
                                gettext("Double Tap to Wake"),
                                gettext("Two quick taps on the dark screen turn it on"),
                            )],
                        )],
                    )
                    .key("wake"),
                );
            } else {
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
                                vec![
                                    Choice::new("power-off", gettext("Power Off")),
                                    Choice::new("suspend", gettext("Suspend")),
                                ],
                                None,
                            )],
                        )],
                    )
                    .key("button"),
                );
            }
        }
        preferences_page(groups)
    }
}

impl Power {
    fn battery_rows(&self, ui: &Ui, style: &Style, charge: &Charge) -> Vec<View<Shown>> {
        let mut rows = vec![
            property_row(gettext("Charge"), describe_charge(charge, self.on_battery)).key("charge"),
        ];
        if let Some((_, health)) = &self.device {
            if health.capacity > 0.0 {
                rows.push(
                    property_row(
                        gettext("Health"),
                        gettext_f(
                            "{percent} of what it held new",
                            &[("percent", &format!("{} %", health.capacity.round()))],
                        ),
                    )
                    .key("health"),
                );
            }
            if health.cycles > 0 {
                rows.push(
                    property_row(gettext("Charge Cycles"), health.cycles.to_string()).key("cycles"),
                );
            }
            if let Some((on, start, end)) = health.limit {
                rows.push(
                    switch_row(
                        style,
                        gettext("Limit Charging"),
                        gettext_f(
                            "Stops at {end} and starts again below {start}, for the battery to last longer",
                            &[
                                ("end", &format!("{end} %")),
                                ("start", &format!("{start} %")),
                            ],
                        ),
                        on,
                        Shown::Power(Message::LimitCharging(!on)),
                    )
                    .key("limit"),
                );
            }
        }
        if let Some(interface) = &self.interface {
            rows.push(switch(
                style,
                interface,
                "show-battery-percentage",
                gettext("Show Battery Percentage"),
                gettext("In the top bar"),
            ));
            if interface.boolean("show-battery-percentage")
                && let Some(panel) = &self.panel
            {
                rows.push(choices(
                    ui,
                    style,
                    panel,
                    "battery-percentage-place",
                    gettext("Percentage"),
                    "",
                    vec![
                        Choice::new("beside", gettext("Beside the Battery")),
                        Choice::new("inside", gettext("Inside the Battery")),
                    ],
                    None,
                ));
            }
        }
        rows
    }
}

fn describe_charge(charge: &Charge, on_battery: bool) -> String {
    let mut parts = vec![format!("{} %", charge.percentage.round())];
    if let Some((_, state)) = STATES.iter().find(|(state, _)| *state == charge.state) {
        parts.push(gettext(*state));
    }
    let left = match charge.state {
        1 if charge.to_full > 0 => Some(gettext_f(
            "{time} to full",
            &[("time", &describe_time(charge.to_full))],
        )),
        2 | 6 if on_battery && charge.to_empty > 0 => Some(gettext_f(
            "{time} left",
            &[("time", &describe_time(charge.to_empty))],
        )),
        _ => None,
    };
    parts.extend(left);
    parts.join(" · ")
}

fn describe_time(seconds: i64) -> String {
    let minutes = (seconds + 30) / 60;
    let (hours, minutes) = (minutes / 60, minutes % 60);
    if hours > 0 {
        gettext_f(
            "{hours} h {minutes} min",
            &[
                ("hours", &hours.to_string()),
                ("minutes", &minutes.to_string()),
            ],
        )
    } else {
        gettext_f("{minutes} min", &[("minutes", &minutes.to_string())])
    }
}

fn percentages(levels: &[u32]) -> Vec<Choice> {
    levels
        .iter()
        .map(|&level| Choice::new(level, format!("{level} %")))
        .collect()
}

fn describe_percentage(level: &glib::Variant) -> String {
    format!("{} %", level.get::<u32>().unwrap_or_default())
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

fn limit_charging(device: &gio::DBusProxy, on: bool) {
    let device = device.clone();
    glib::spawn_future_local(async move {
        if let Err(error) = device
            .call_future(
                "EnableChargeThreshold",
                Some(&(on,).to_variant()),
                gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
                -1,
            )
            .await
        {
            tracing::warn!("the battery's charge limit was not turned {on}: {error}");
        }
    });
}

fn follow_device(sender: &Sender<Shown>) {
    let sender = sender.clone();
    glib::spawn_future_local(async move {
        let Ok(bus) = gio::bus_get_future(gio::BusType::System).await else {
            return;
        };
        let Ok(paths) = bus
            .call_future(
                Some(UPOWER),
                UPOWER_PATH,
                UPOWER,
                "EnumerateDevices",
                None,
                glib::VariantTy::new("(ao)").ok(),
                gio::DBusCallFlags::NO_AUTO_START,
                -1,
            )
            .await
        else {
            return;
        };
        let Some((paths,)) = paths.get::<(Vec<glib::variant::ObjectPath>,)>() else {
            return;
        };
        for path in paths {
            let Ok(device) = gio::DBusProxy::for_bus_future(
                gio::BusType::System,
                gio::DBusProxyFlags::DO_NOT_AUTO_START,
                None,
                UPOWER,
                path.as_str(),
                DEVICE,
            )
            .await
            else {
                continue;
            };
            let cached = |name| device.cached_property(name);
            let battery = cached("Type").and_then(|kind| kind.get::<u32>()) == Some(BATTERY)
                && cached("PowerSupply").and_then(|supply| supply.get()) == Some(true);
            if !battery {
                continue;
            }
            let sender = sender.clone();
            follow(&device, move |device| {
                let cached = |name| device.cached_property(name);
                let limit = cached("ChargeThresholdSupported")
                    .and_then(|supported| supported.get::<bool>())
                    .filter(|&supported| supported)
                    .map(|_| {
                        let percent = |name| {
                            cached(name)
                                .and_then(|percent| percent.get::<u32>())
                                .unwrap_or_default()
                        };
                        (
                            cached("ChargeThresholdEnabled")
                                .and_then(|on| on.get())
                                .unwrap_or(false),
                            percent("ChargeStartThreshold"),
                            percent("ChargeEndThreshold"),
                        )
                    });
                let health = Health {
                    capacity: cached("Capacity")
                        .and_then(|capacity| capacity.get())
                        .unwrap_or_default(),
                    cycles: cached("ChargeCycles")
                        .and_then(|cycles| cycles.get())
                        .unwrap_or_default(),
                    limit,
                };
                sender.send(Shown::Power(Message::Device(device.clone(), health)));
            });
            return;
        }
    });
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
            let cached = |name| proxy.cached_property(name);
            let present = cached("IsPresent")
                .and_then(|present| present.get())
                .unwrap_or(false);
            let charge = (proxy.name_owner().is_some() && present).then(|| Charge {
                percentage: cached("Percentage")
                    .and_then(|percentage| percentage.get())
                    .unwrap_or_default(),
                state: cached("State")
                    .and_then(|state| state.get())
                    .unwrap_or_default(),
                to_empty: cached("TimeToEmpty")
                    .and_then(|time| time.get())
                    .unwrap_or_default(),
                to_full: cached("TimeToFull")
                    .and_then(|time| time.get())
                    .unwrap_or_default(),
            });
            sender.send(Shown::Power(Message::Battery(charge)));
        });
    });
}

fn follow_on_battery(sender: &Sender<Shown>) {
    let sender = sender.clone();
    glib::spawn_future_local(async move {
        let Ok(proxy) = gio::DBusProxy::for_bus_future(
            gio::BusType::System,
            gio::DBusProxyFlags::DO_NOT_AUTO_START,
            None,
            UPOWER,
            UPOWER_PATH,
            UPOWER,
        )
        .await
        else {
            return;
        };
        follow(&proxy, move |proxy| {
            let on_battery = proxy
                .cached_property("OnBattery")
                .and_then(|on| on.get())
                .unwrap_or(false);
            sender.send(Shown::Power(Message::OnBattery(on_battery)));
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held_at_its_limit() -> Charge {
        Charge {
            percentage: 81.0,
            state: 2,
            to_empty: 7_948_800,
            to_full: 0,
        }
    }

    #[test]
    fn the_time_left_is_told_while_the_computer_runs_on_the_battery() {
        assert_eq!(
            describe_charge(&held_at_its_limit(), true),
            "81 % · Discharging · 2208 h 0 min left"
        );
    }

    #[test]
    fn no_time_left_is_told_while_plugged_in() {
        assert_eq!(
            describe_charge(&held_at_its_limit(), false),
            "81 % · Discharging"
        );
    }
}
