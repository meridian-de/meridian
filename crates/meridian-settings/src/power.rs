//! The power mode power-profiles-daemon keeps; while `UPower` tells of a
//! battery, how it is, the limit to its charge, its percentage in the top
//! bar and what happens as it runs low; when the computer suspends, when
//! the screen blanks and what the power button does.

use meridian_toolkit::{Widget, WidgetInput};

use gio::prelude::*;
use meridian_config::groups;
use meridian_i18n::{gettext, gettext_f, gettext_noop};
use meridian_toolkit::{Sender, View, list_row, radio, section, sections, switch_row};
use zbus::{
    Proxy,
    proxy::{CacheProperties, MethodFlags},
    zvariant::OwnedObjectPath,
};

use crate::{
    bus::{self, Properties, get, owned},
    config,
    rows::{describe_seconds, property_row},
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
    Modes {
        offered: Vec<String>,
        active: Option<String>,
    },
    Battery(Option<Charge>),
    OnBattery(bool),
    /// The battery's own device, by its path, and what it tells.
    Device(String, Health),
    SetMode(&'static str),
    LimitCharging(bool),
}

struct Power {
    offered: Vec<String>,
    active: Option<String>,
    battery: Option<Charge>,
    on_battery: bool,
    device: Option<(String, Health)>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    follow_power_mode(sender);
    follow_battery(sender);
    follow_on_battery(sender);
    follow_device(sender);
    Box::new(Power {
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
                // Offered once the service is there.
                if self.active.as_deref() != Some(mode) && !self.offered.is_empty() {
                    set_mode(mode);
                    self.active = Some(mode.to_owned());
                }
            }
        }
    }

    #[expect(clippy::too_many_lines, reason = "a row for each setting it shows")]
    fn view(&self, _: &Ui) -> View<Shown> {
        let mut groups = Vec::new();
        if !self.offered.is_empty() {
            let rows = MODES
                .iter()
                .filter(|(mode, ..)| self.offered.iter().any(|offered| offered == mode))
                .map(|&(mode, title, subtitle)| {
                    list_row(gettext(title))
                        .subtitle(gettext(subtitle))
                        .prefix(radio(self.active.as_deref() == Some(mode)))
                        .on_press(Shown::Power(Message::SetMode(mode)))
                        .key(mode)
                });
            groups.push(section(gettext("Power Mode")).rows(rows).key("mode"));
        }
        if let Some(charge) = &self.battery {
            groups.push(
                section(gettext("Battery"))
                    .rows(self.battery_rows(charge))
                    .key("battery"),
            );
            groups.push(
                section(gettext("Low Battery"))
                    .description(gettext("While the computer runs on its battery"))
                    .rows([
                        config::number_choices::<groups::Power>(
                            |power| &mut power.low_battery_level,
                            "low-battery-level",
                            gettext("Low At"),
                            gettext("A notification warns of it"),
                            &LOW_LEVELS,
                            percentage,
                        ),
                        config::switch::<groups::Power>(
                            |power| &mut power.low_battery_power_saver,
                            "low-battery-power-saver",
                            gettext("Power Saver When Low"),
                            gettext("Until the computer is plugged in"),
                        ),
                        config::number_choices::<groups::Power>(
                            |power| &mut power.critical_battery_level,
                            "critical-battery-level",
                            gettext("Critical At"),
                            gettext("A notification warns again"),
                            &CRITICAL_LEVELS,
                            percentage,
                        ),
                    ])
                    .key("low"),
            );
        }
        let blank_delays: &[u32] = if meridian_device::current().handheld() {
            &[15, 30, 60, 120, 300, 600, 1800, 0]
        } else {
            &[60, 120, 180, 240, 300, 480, 600, 720, 900, 0]
        };
        groups.push(
            section(gettext("Screen"))
                .rows([config::number_choices::<groups::Power>(
                    |power| &mut power.blank_screen_delay,
                    "idle-delay",
                    gettext("Blank Screen Delay"),
                    gettext("How long without input before the screen turns off"),
                    blank_delays,
                    delay,
                )])
                .key("blank"),
        );
        let delays = [300u32, 600, 900, 1200, 1800, 2700, 3600, 0];
        let mut rows = Vec::new();
        if self.battery.is_some() {
            rows.push(config::number_choices::<groups::Power>(
                |power| &mut power.idle_suspend_on_battery,
                "idle-suspend-on-battery",
                gettext("On Battery"),
                "",
                &delays,
                delay,
            ));
        }
        rows.push(config::number_choices::<groups::Power>(
            |power| &mut power.idle_suspend_plugged_in,
            "idle-suspend-plugged-in",
            gettext("Plugged In"),
            "",
            &delays,
            delay,
        ));
        groups.push(
            section(gettext("Automatic Suspend"))
                .description(gettext(
                    "How long without input before the computer suspends",
                ))
                .rows(rows)
                .key("suspend"),
        );
        // A phone's or a tablet's button turns the screen off and on.
        if meridian_device::current().handheld() {
            groups.push(
                section("")
                    .rows([config::switch::<groups::DeviceSettings>(
                        |device| &mut device.double_tap_to_wake,
                        "double-tap-to-wake",
                        gettext("Double Tap to Wake"),
                        gettext("Two quick taps on the dark screen turn it on"),
                    )])
                    .key("wake"),
            );
        } else {
            groups.push(
                section("")
                    .rows([config::choices::<groups::Power, _>(
                        |power| &mut power.power_button,
                        "power-button",
                        gettext("Power Button"),
                        gettext("What pressing it does"),
                        vec![
                            (groups::PowerButton::PowerOff, gettext("Power Off")),
                            (groups::PowerButton::Suspend, gettext("Suspend")),
                        ],
                    )])
                    .key("button"),
            );
        }
        sections(groups).into()
    }
}

impl Power {
    fn battery_rows(&self, charge: &Charge) -> Vec<View<Shown>> {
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
                    switch_row(gettext("Limit Charging"), on, Shown::Power(Message::LimitCharging(!on))).subtitle(gettext_f(
                            "Stops at {end} and starts again below {start}, for the battery to last longer",
                            &[
                                ("end", &format!("{end} %")),
                                ("start", &format!("{start} %")),
                            ],
                        ))
                    .key("limit").into(),
                );
            }
        }
        rows.push(config::switch::<groups::Panel>(
            |panel| &mut panel.battery_percentage,
            "show-battery-percentage",
            gettext("Show Battery Percentage"),
            gettext("In the top bar"),
        ));
        if config::get::<groups::Panel>().battery_percentage {
            rows.push(config::choices::<groups::Panel, _>(
                |panel| &mut panel.battery_percentage_place,
                "battery-percentage-place",
                gettext("Percentage"),
                "",
                vec![
                    (
                        groups::BatteryPercentagePlace::Beside,
                        gettext("Beside the Battery"),
                    ),
                    (
                        groups::BatteryPercentagePlace::Inside,
                        gettext("Inside the Battery"),
                    ),
                ],
            ));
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

fn percentage(level: u32) -> String {
    format!("{level} %")
}

fn delay(seconds: u32) -> String {
    if seconds == 0 {
        gettext("Never")
    } else {
        describe_seconds(&seconds.to_variant())
    }
}

fn follow_power_mode(sender: &Sender<Shown>) {
    let sender = sender.clone();
    bus::watch((PROFILES, PROFILES_PATH, PROFILES), true, move |profiles| {
        let offered: Vec<String> = get::<Vec<Properties>>(profiles, "Profiles")
            .unwrap_or_default()
            .iter()
            .filter_map(|profile| get(profile, "Profile"))
            .collect();
        let active = get(profiles, "ActiveProfile");
        sender.send(Shown::Power(Message::Modes { offered, active }));
    });
}

fn set_mode(mode: &'static str) {
    glib::spawn_future_local(async move {
        let set = match meridian_loop::bus::system().await {
            Ok(connection) => connection
                .call_method(
                    Some(PROFILES),
                    PROFILES_PATH,
                    Some("org.freedesktop.DBus.Properties"),
                    "Set",
                    &(PROFILES, "ActiveProfile", owned(mode)),
                )
                .await
                .map(drop),
            Err(error) => Err(error),
        };
        if let Err(error) = set {
            tracing::warn!("the power mode was not set to {mode}: {error}");
        }
    });
}

fn limit_charging(device: &str, on: bool) {
    let device = device.to_owned();
    glib::spawn_future_local(async move {
        if let Err(error) = ask_limit(&device, on).await {
            tracing::warn!("the battery's charge limit was not turned {on}: {error}");
        }
    });
}

async fn ask_limit(device: &str, on: bool) -> zbus::Result<()> {
    let connection = meridian_loop::bus::system().await?;
    let device: Proxy<'_> = zbus::proxy::Builder::new(&connection)
        .destination(UPOWER)?
        .path(device)?
        .interface(DEVICE)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    device
        .call_with_flags::<_, _, ()>(
            "EnableChargeThreshold",
            MethodFlags::AllowInteractiveAuth.into(),
            &(on,),
        )
        .await
        .map(drop)
}

fn follow_device(sender: &Sender<Shown>) {
    let sender = sender.clone();
    glib::spawn_future_local(async move {
        let Ok(connection) = meridian_loop::bus::system().await else {
            return;
        };
        // Not started for the asking: without it there is no battery.
        if !connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "NameHasOwner",
                &(UPOWER,),
            )
            .await
            .and_then(|reply| reply.body().deserialize::<(bool,)>())
            .is_ok_and(|(owned,)| owned)
        {
            return;
        }
        let Ok((paths,)) = connection
            .call_method(
                Some(UPOWER),
                UPOWER_PATH,
                Some(UPOWER),
                "EnumerateDevices",
                &(),
            )
            .await
            .and_then(|reply| reply.body().deserialize::<(Vec<OwnedObjectPath>,)>())
        else {
            return;
        };
        for path in paths {
            let device = bus::properties(&connection, UPOWER, path.as_str(), DEVICE).await;
            let battery = get::<u32>(&device, "Type") == Some(BATTERY)
                && get::<bool>(&device, "PowerSupply") == Some(true);
            if !battery {
                continue;
            }
            let (sender, path) = (sender.clone(), path.to_string());
            let at = path.clone();
            bus::watch((UPOWER, &at, DEVICE), false, move |device| {
                if device.is_empty() {
                    return;
                }
                let percent = |name| get::<u32>(device, name).unwrap_or_default();
                let limit = get::<bool>(device, "ChargeThresholdSupported")
                    .filter(|&supported| supported)
                    .map(|_| {
                        (
                            get(device, "ChargeThresholdEnabled").unwrap_or(false),
                            percent("ChargeStartThreshold"),
                            percent("ChargeEndThreshold"),
                        )
                    });
                let health = Health {
                    capacity: get(device, "Capacity").unwrap_or_default(),
                    cycles: get(device, "ChargeCycles").unwrap_or_default(),
                    limit,
                };
                sender.send(Shown::Power(Message::Device(path.clone(), health)));
            });
            return;
        }
    });
}

fn follow_battery(sender: &Sender<Shown>) {
    let sender = sender.clone();
    bus::watch(
        (
            UPOWER,
            "/org/freedesktop/UPower/devices/DisplayDevice",
            DEVICE,
        ),
        false,
        move |battery| {
            let present = get(battery, "IsPresent").unwrap_or(false);
            let charge = present.then(|| Charge {
                percentage: get(battery, "Percentage").unwrap_or_default(),
                state: get(battery, "State").unwrap_or_default(),
                to_empty: get(battery, "TimeToEmpty").unwrap_or_default(),
                to_full: get(battery, "TimeToFull").unwrap_or_default(),
            });
            sender.send(Shown::Power(Message::Battery(charge)));
        },
    );
}

fn follow_on_battery(sender: &Sender<Shown>) {
    let sender = sender.clone();
    bus::watch((UPOWER, UPOWER_PATH, UPOWER), false, move |upower| {
        let on_battery = get(upower, "OnBattery").unwrap_or(false);
        sender.send(Shown::Power(Message::OnBattery(on_battery)));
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
