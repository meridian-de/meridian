//! The power mode power-profiles-daemon keeps; while `UPower` tells of a
//! battery, how it is, the limit to its charge, its percentage in the top
//! bar and what happens as it runs low; when the computer suspends, when
//! the screen blanks and what the power button does.

use meridian_i18n::{tr, tr_noop};
use meridian_toolkit::{Widget, WidgetInput};

use meridian_config::groups;
use meridian_toolkit::{Sender, View, list_row, radio, section, sections, switch_row};
use zbus::zvariant::OwnedObjectPath;

use crate::{
    bus::{self, Properties, get, owned},
    config,
    rows::{describe_seconds, property_row},
    window::{Message as Shown, Page, Ui},
};

use meridian_services::upower::{
    DEVICE, PATH as UPOWER_PATH, PROFILES, PROFILES_PATH, SERVICE as UPOWER,
};

const MODES: [(&str, &str, &str); 3] = [
    (
        "performance",
        tr_noop!("performance"),
        tr_noop!("fastest-using-the-most-power"),
    ),
    (
        "balanced",
        tr_noop!("balanced"),
        tr_noop!("fast-when-needed-saving-power-otherwise"),
    ),
    (
        "power-saver",
        tr_noop!("power-saver"),
        tr_noop!("slower-and-cooler-for-the-battery"),
    ),
];

const BATTERY: u32 = 2;
const STATES: [(u32, &str); 6] = [
    (1, tr_noop!("charging")),
    (2, tr_noop!("discharging")),
    (3, tr_noop!("empty")),
    (4, tr_noop!("fully-charged")),
    (5, tr_noop!("not-charging")),
    (6, tr_noop!("discharging")),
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
    ModeResult {
        request: u64,
        applied: Result<String, Option<String>>,
    },
    LimitCharging(bool),
    LimitResult {
        request: u64,
        applied: Result<bool, Option<bool>>,
    },
}

#[cfg_attr(test, derive(Clone))]
struct Power {
    sender: Sender<Shown>,
    bus: Option<zbus::Connection>,
    offered: Vec<String>,
    active: Option<String>,
    confirmed_active: Option<String>,
    mode_request: u64,
    battery: Option<Charge>,
    on_battery: bool,
    device: Option<(String, Health)>,
    confirmed_limit: Option<bool>,
    limit_request: u64,
}

impl Power {
    fn new(sender: &Sender<Shown>, bus: Option<zbus::Connection>) -> Self {
        Self {
            sender: sender.clone(),
            bus,
            offered: Vec::new(),
            active: None,
            confirmed_active: None,
            mode_request: 0,
            battery: None,
            on_battery: false,
            device: None,
            confirmed_limit: None,
            limit_request: 0,
        }
    }
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    follow_power_mode(sender);
    follow_battery(sender);
    follow_on_battery(sender);
    follow_device(sender);
    Box::new(Power::new(sender, None))
}

impl Page for Power {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let Shown::Power(message) = message else {
            return;
        };
        match message {
            Message::Modes { offered, active } => {
                self.mode_request += 1;
                self.offered.clone_from(offered);
                self.active.clone_from(active);
                self.confirmed_active.clone_from(active);
            }
            Message::Battery(battery) => self.battery.clone_from(battery),
            &Message::OnBattery(on_battery) => self.on_battery = on_battery,
            Message::Device(device, health) => {
                self.limit_request += 1;
                self.confirmed_limit = health.limit.map(|(on, ..)| on);
                self.device = Some((device.clone(), health.clone()));
            }
            &Message::LimitCharging(on) => self.request_limit(on),
            Message::LimitResult { request, applied } if *request == self.limit_request => {
                self.apply_limit_result(*applied);
            }
            &Message::SetMode(mode) => self.request_mode(mode),
            Message::ModeResult { request, applied } if *request == self.mode_request => {
                self.apply_mode_result(applied);
            }
            Message::LimitResult { .. } | Message::ModeResult { .. } => {}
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
                    list_row(tr!(title))
                        .subtitle(tr!(subtitle))
                        .prefix(radio(self.active.as_deref() == Some(mode)))
                        .on_press(Shown::Power(Message::SetMode(mode)))
                        .key(mode)
                });
            groups.push(section(tr!("power-mode")).rows(rows).key("mode"));
        }
        if let Some(charge) = &self.battery {
            groups.push(
                section(tr!("battery"))
                    .rows(self.battery_rows(charge))
                    .key("battery"),
            );
            groups.push(
                section(tr!("low-battery"))
                    .description(tr!("while-the-computer-runs-on-its"))
                    .rows([
                        config::number_choices::<groups::Power>(
                            |power| &mut power.low_battery_level,
                            "low-battery-level",
                            tr!("low-at"),
                            tr!("a-notification-warns-of-it"),
                            &LOW_LEVELS,
                            percentage,
                        ),
                        config::switch::<groups::Power>(
                            |power| &mut power.low_battery_power_saver,
                            "low-battery-power-saver",
                            tr!("power-saver-when-low"),
                            tr!("until-the-computer-is-plugged-in"),
                        ),
                        config::number_choices::<groups::Power>(
                            |power| &mut power.critical_battery_level,
                            "critical-battery-level",
                            tr!("critical-at"),
                            tr!("a-notification-warns-again"),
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
            section(tr!("screen"))
                .rows([config::number_choices::<groups::Power>(
                    |power| &mut power.blank_screen_delay,
                    "idle-delay",
                    tr!("blank-screen-delay"),
                    tr!("how-long-without-input-before-the"),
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
                tr!("on-battery"),
                "",
                &delays,
                delay,
            ));
        }
        rows.push(config::number_choices::<groups::Power>(
            |power| &mut power.idle_suspend_plugged_in,
            "idle-suspend-plugged-in",
            tr!("plugged-in"),
            "",
            &delays,
            delay,
        ));
        groups.push(
            section(tr!("automatic-suspend"))
                .description(tr!("how-long-without-input-before-the-2"))
                .rows(rows)
                .key("suspend"),
        );
        // A tablet's button turns the screen off and on.
        if meridian_device::current().handheld() {
            groups.push(
                section("")
                    .rows([config::switch::<groups::DeviceSettings>(
                        |device| &mut device.double_tap_to_wake,
                        "double-tap-to-wake",
                        tr!("double-tap-to-wake"),
                        tr!("two-quick-taps-on-the-dark"),
                    )])
                    .key("wake"),
            );
        } else {
            groups.push(
                section("")
                    .rows([config::choices::<groups::Power, _>(
                        |power| &mut power.power_button,
                        "power-button",
                        tr!("power-button"),
                        "",
                        vec![
                            (groups::PowerButton::PowerOff, tr!("power-off")),
                            (groups::PowerButton::Suspend, tr!("suspend")),
                        ],
                    )])
                    .key("button"),
            );
        }
        sections(groups).into()
    }
}

impl Power {
    fn request_mode(&mut self, mode: &'static str) {
        // Offered once the service is there.
        if self.active.as_deref() == Some(mode) || self.offered.is_empty() {
            return;
        }
        self.mode_request += 1;
        self.active = Some(mode.to_owned());
        set_mode(
            self.bus.clone(),
            self.sender.clone(),
            self.mode_request,
            mode,
        );
    }

    fn request_limit(&mut self, on: bool) {
        let Some((device, health)) = &mut self.device else {
            return;
        };
        let Some(limit) = &mut health.limit else {
            return;
        };
        self.limit_request += 1;
        limit.0 = on;
        limit_charging(
            self.bus.clone(),
            self.sender.clone(),
            self.limit_request,
            device,
            on,
        );
    }

    fn apply_mode_result(&mut self, applied: &Result<String, Option<String>>) {
        match applied {
            Ok(mode) => self.confirmed_active = Some(mode.clone()),
            Err(Some(actual)) => {
                self.confirmed_active = Some(actual.clone());
                self.active = Some(actual.clone());
            }
            Err(None) => self.active.clone_from(&self.confirmed_active),
        }
    }

    fn apply_limit_result(&mut self, applied: Result<bool, Option<bool>>) {
        match applied {
            Ok(on) => self.confirmed_limit = Some(on),
            Err(actual) => {
                if let Some(actual) = actual {
                    self.confirmed_limit = Some(actual);
                }
                if let (Some(reverted), Some((_, health))) =
                    (actual.or(self.confirmed_limit), &mut self.device)
                    && let Some(limit) = &mut health.limit
                {
                    limit.0 = reverted;
                }
            }
        }
    }

    fn battery_rows(&self, charge: &Charge) -> Vec<View<Shown>> {
        let mut rows = vec![
            property_row(tr!("charge"), describe_charge(charge, self.on_battery)).key("charge"),
        ];
        if let Some((_, health)) = &self.device {
            if health.capacity > 0.0 {
                rows.push(
                    property_row(
                        tr!("health"),
                        tr!(
                            "percent-of-what-it-held-new",
                            percent = &format!("{}%", health.capacity.round())
                        ),
                    )
                    .key("health"),
                );
            }
            if health.cycles > 0 {
                rows.push(
                    property_row(tr!("charge-cycles"), health.cycles.to_string()).key("cycles"),
                );
            }
            if let Some((on, start, end)) = health.limit {
                rows.push(
                    switch_row(
                        tr!("limit-charging"),
                        on,
                        Shown::Power(Message::LimitCharging(!on)),
                    )
                    .subtitle(tr!(
                        "stops-at-end-and-starts-again",
                        end = &format!("{end}%"),
                        start = &format!("{start}%")
                    ))
                    .key("limit")
                    .into(),
                );
            }
        }
        rows.push(config::switch::<groups::Panel>(
            |panel| &mut panel.battery_percentage,
            "show-battery-percentage",
            tr!("show-battery-percentage"),
            tr!("in-the-top-bar"),
        ));
        if config::get::<groups::Panel>().battery_percentage {
            rows.push(config::choices::<groups::Panel, _>(
                |panel| &mut panel.battery_percentage_place,
                "battery-percentage-place",
                tr!("percentage"),
                "",
                vec![
                    (
                        groups::BatteryPercentagePlace::Beside,
                        tr!("beside-the-battery"),
                    ),
                    (
                        groups::BatteryPercentagePlace::Inside,
                        tr!("inside-the-battery"),
                    ),
                ],
            ));
        }
        rows
    }
}

fn describe_charge(charge: &Charge, on_battery: bool) -> String {
    let mut parts = vec![format!("{}%", charge.percentage.round())];
    if let Some((_, state)) = STATES.iter().find(|(state, _)| *state == charge.state) {
        parts.push(tr!(*state));
    }
    let left = match charge.state {
        1 if charge.to_full > 0 => Some(tr!("time-to-full", time = &describe_time(charge.to_full))),
        2 | 6 if on_battery && charge.to_empty > 0 => {
            Some(tr!("time-left", time = &describe_time(charge.to_empty)))
        }
        _ => None,
    };
    parts.extend(left);
    parts.join(" · ")
}

fn describe_time(seconds: i64) -> String {
    let minutes = (seconds + 30) / 60;
    let (hours, minutes) = (minutes / 60, minutes % 60);
    if hours > 0 && minutes == 0 {
        tr!("hours-h", hours = &hours.to_string())
    } else if hours > 0 {
        tr!(
            "hours-h-minutes-min",
            hours = &hours.to_string(),
            minutes = &minutes.to_string()
        )
    } else {
        tr!("minutes-min", minutes = &minutes.to_string())
    }
}

fn percentage(level: u32) -> String {
    format!("{level}%")
}

fn delay(seconds: u32) -> String {
    if seconds == 0 {
        tr!("never")
    } else {
        describe_seconds(seconds)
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

async fn connection_or_system(bus: Option<zbus::Connection>) -> zbus::Result<zbus::Connection> {
    match bus {
        Some(connection) => Ok(connection),
        None => meridian_loop::bus::system().await,
    }
}

fn set_mode(
    bus: Option<zbus::Connection>,
    sender: Sender<Shown>,
    request: u64,
    mode: &'static str,
) {
    meridian_loop::spawn(async move {
        let applied = apply_mode(bus, mode).await;
        sender.send(Shown::Power(Message::ModeResult { request, applied }));
    });
}

async fn apply_mode(
    bus: Option<zbus::Connection>,
    mode: &'static str,
) -> Result<String, Option<String>> {
    let connection = match connection_or_system(bus).await {
        Ok(connection) => connection,
        Err(error) => {
            tracing::warn!("the power mode was not set to {mode}: {error}");
            return Err(None);
        }
    };
    let set = connection
        .call_method(
            Some(PROFILES),
            PROFILES_PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Set",
            &(PROFILES, "ActiveProfile", owned(mode)),
        )
        .await;
    if let Err(error) = set {
        tracing::warn!("the power mode was not set to {mode}: {error}");
        let properties = bus::properties(&connection, PROFILES, PROFILES_PATH, PROFILES).await;
        return Err(get::<String>(&properties, "ActiveProfile"));
    }
    Ok(mode.to_owned())
}

fn limit_charging(
    bus: Option<zbus::Connection>,
    sender: Sender<Shown>,
    request: u64,
    device: &str,
    on: bool,
) {
    let device = device.to_owned();
    meridian_loop::spawn(async move {
        let applied = apply_limit(bus, &device, on).await;
        sender.send(Shown::Power(Message::LimitResult { request, applied }));
    });
}

async fn apply_limit(
    bus: Option<zbus::Connection>,
    device: &str,
    on: bool,
) -> Result<bool, Option<bool>> {
    let connection = match connection_or_system(bus).await {
        Ok(connection) => connection,
        Err(error) => {
            tracing::warn!("the battery's charge limit was not turned {on}: {error}");
            return Err(None);
        }
    };
    if let Err(error) = ask_limit(&connection, device, on).await {
        tracing::warn!("the battery's charge limit was not turned {on}: {error}");
        let properties = bus::properties(&connection, UPOWER, device, DEVICE).await;
        return Err(get::<bool>(&properties, "ChargeThresholdEnabled"));
    }
    Ok(on)
}

async fn ask_limit(connection: &zbus::Connection, device: &str, on: bool) -> zbus::Result<()> {
    let names = (UPOWER, device, DEVICE);
    meridian_loop::bus::ask_authorized(connection, names, "EnableChargeThreshold", &(on,)).await
}

fn follow_device(sender: &Sender<Shown>) {
    let sender = sender.clone();
    meridian_loop::spawn(async move {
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
    use meridian_toolkit::{App, Body, Context, Page as ToolkitPage, testing::AppDriver};

    use super::*;

    struct PowerHarness {
        page: Power,
        ui: Ui,
        ignore_results: bool,
    }

    impl App for PowerHarness {
        type Message = Shown;

        fn update(&mut self, message: Self::Message) {
            if self.ignore_results
                && matches!(
                    message,
                    Shown::Power(Message::ModeResult { .. } | Message::LimitResult { .. })
                )
            {
                return;
            }
            self.page.update(&self.ui, &message);
        }

        fn body(&self, _cx: &Context) -> Body<Self::Message> {
            Body::page(ToolkitPage::new(self.page.view(&self.ui)))
        }
    }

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
            "81% · Discharging · 2208 h left"
        );
        assert_eq!(describe_time(5_400), "1 h 30 min");
    }

    #[test]
    fn no_time_left_is_told_while_plugged_in() {
        assert_eq!(
            describe_charge(&held_at_its_limit(), false),
            "81% · Discharging"
        );
    }

    struct FakeProfiles {
        active: String,
        reject: bool,
    }

    #[zbus::interface(name = "org.freedesktop.UPower.PowerProfiles")]
    impl FakeProfiles {
        #[zbus(property)]
        fn active_profile(&self) -> String {
            self.active.clone()
        }

        #[zbus(property)]
        fn set_active_profile(&mut self, profile: String) -> zbus::fdo::Result<()> {
            if self.reject {
                return Err(zbus::fdo::Error::AccessDenied("denied".to_owned()));
            }
            self.active = profile;
            Ok(())
        }
    }

    struct FakeBattery {
        limit_enabled: bool,
        reject: bool,
    }

    #[zbus::interface(name = "org.freedesktop.UPower.Device")]
    impl FakeBattery {
        #[zbus(property)]
        fn charge_threshold_enabled(&self) -> bool {
            self.limit_enabled
        }

        fn enable_charge_threshold(&mut self, enabled: bool) -> zbus::fdo::Result<()> {
            if self.reject {
                return Err(zbus::fdo::Error::AccessDenied("polkit canceled".to_owned()));
            }
            self.limit_enabled = enabled;
            Ok(())
        }
    }

    fn fake_power_bus(
        device_path: &str,
        active: &str,
        limit_enabled: bool,
    ) -> (
        tempfile::TempDir,
        meridian_testing::Bus,
        zbus::Connection,
        zbus::Connection,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let bus = meridian_testing::Bus::start(dir.path());
        let (server, client) = zbus::block_on(async {
            let server = zbus::connection::Builder::address(bus.address())
                .expect("server address")
                .serve_at(
                    PROFILES_PATH,
                    FakeProfiles {
                        active: active.to_owned(),
                        reject: true,
                    },
                )
                .expect("serve profiles")
                .serve_at(
                    device_path,
                    FakeBattery {
                        limit_enabled,
                        reject: true,
                    },
                )
                .expect("serve battery")
                .name(PROFILES)
                .expect("profiles bus name")
                .name(UPOWER)
                .expect("upower bus name")
                .build()
                .await
                .expect("server connection");
            let client = zbus::connection::Builder::address(bus.address())
                .expect("client address")
                .build()
                .await
                .expect("client connection");
            (server, client)
        });
        (dir, bus, server, client)
    }

    #[test]
    fn failed_set_mode_reverts_optimistic_active_mode() {
        let mut app = AppDriver::new(|sender| PowerHarness {
            page: Power::new(&sender, None),
            ui: Ui::default(),
            ignore_results: false,
        });
        app.send(Shown::Power(Message::Modes {
            offered: vec![
                "performance".to_owned(),
                "balanced".to_owned(),
                "power-saver".to_owned(),
            ],
            active: Some("balanced".to_owned()),
        }));
        app.send(Shown::Power(Message::SetMode("invalid-test-mode")));
        app.run_until("active power mode reverted", |driver| {
            driver.with(|harness| harness.page.active.as_deref() == Some("balanced"))
        });
    }

    #[test]
    fn failed_limit_charging_reverts_optimistic_switch() {
        let mut app = AppDriver::new(|sender| PowerHarness {
            page: Power::new(&sender, None),
            ui: Ui::default(),
            ignore_results: false,
        });
        app.send(Shown::Power(Message::Device(
            "/org/freedesktop/UPower/devices/battery_TEST_NONEXISTENT".to_owned(),
            Health {
                capacity: 95.0,
                cycles: 10,
                limit: Some((false, 75, 80)),
            },
        )));
        app.send(Shown::Power(Message::LimitCharging(true)));
        app.run_until("charge limit reverted", |driver| {
            driver.with(|harness| {
                harness
                    .page
                    .device
                    .as_ref()
                    .and_then(|(_, health)| health.limit)
                    .is_some_and(|(on, ..)| !on)
            })
        });
    }

    #[test]
    fn rejected_dbus_calls_requery_actual_daemon_state() {
        let device_path = "/org/freedesktop/UPower/devices/battery_BAT0";
        let (dir, bus, server, client) = fake_power_bus(device_path, "power-saver", false);
        let mut app = AppDriver::new(|sender| PowerHarness {
            page: Power::new(&sender, Some(client)),
            ui: Ui::default(),
            ignore_results: false,
        });
        app.send(Shown::Power(Message::Modes {
            offered: vec![
                "performance".to_owned(),
                "balanced".to_owned(),
                "power-saver".to_owned(),
            ],
            active: Some("balanced".to_owned()),
        }));
        app.send(Shown::Power(Message::SetMode("performance")));
        app.run_until("active mode synced from daemon", |driver| {
            driver.with(|harness| harness.page.active.as_deref() == Some("power-saver"))
        });

        app.send(Shown::Power(Message::Device(
            device_path.to_owned(),
            Health {
                capacity: 98.0,
                cycles: 12,
                limit: Some((false, 75, 80)),
            },
        )));
        app.send(Shown::Power(Message::LimitCharging(true)));
        app.run_until("charge limit synced from daemon", |driver| {
            driver.with(|harness| {
                harness
                    .page
                    .device
                    .as_ref()
                    .and_then(|(_, health)| health.limit)
                    .is_some_and(|(on, ..)| !on)
            })
        });
        drop((server, bus, dir));
    }

    #[test]
    fn stale_mode_failure_does_not_overwrite_newer_choice() {
        let (dir, bus, server, client) = fake_power_bus(
            "/org/freedesktop/UPower/devices/battery_BAT0",
            "balanced",
            false,
        );
        let mut app = AppDriver::new(|sender| PowerHarness {
            page: Power::new(&sender, Some(client)),
            ui: Ui::default(),
            ignore_results: true,
        });
        app.send(Shown::Power(Message::Modes {
            offered: vec![
                "performance".to_owned(),
                "balanced".to_owned(),
                "power-saver".to_owned(),
            ],
            active: Some("balanced".to_owned()),
        }));
        app.send(Shown::Power(Message::SetMode("performance")));
        let first = app.with(|harness| harness.page.mode_request);
        app.send(Shown::Power(Message::SetMode("power-saver")));
        let second = app.with(|harness| harness.page.mode_request);

        let ui = Ui::default();
        let stale = Shown::Power(Message::ModeResult {
            request: first,
            applied: Err(Some("balanced".to_owned())),
        });
        let latest = Shown::Power(Message::ModeResult {
            request: second,
            applied: Err(None),
        });
        app.with(|harness| assert_eq!(harness.page.active.as_deref(), Some("power-saver")));
        // Deliver out-of-order results directly so the background fake bus cannot race.
        let mut page = app.with(|harness| harness.page.clone());
        page.update(&ui, &stale);
        assert_eq!(page.active.as_deref(), Some("power-saver"));
        page.update(&ui, &latest);
        assert_eq!(page.active.as_deref(), Some("balanced"));
        drop((server, bus, dir));
    }

    #[test]
    fn stale_limit_failure_does_not_overwrite_newer_choice() {
        let (dir, bus, server, client) = fake_power_bus(
            "/org/freedesktop/UPower/devices/battery_BAT0",
            "balanced",
            false,
        );
        let mut app = AppDriver::new(|sender| PowerHarness {
            page: Power::new(&sender, Some(client)),
            ui: Ui::default(),
            ignore_results: true,
        });
        app.send(Shown::Power(Message::Device(
            "/org/freedesktop/UPower/devices/battery_BAT0".to_owned(),
            Health {
                capacity: 95.0,
                cycles: 10,
                limit: Some((false, 75, 80)),
            },
        )));
        app.send(Shown::Power(Message::LimitCharging(true)));
        let first = app.with(|harness| harness.page.limit_request);
        app.send(Shown::Power(Message::LimitCharging(false)));
        let second = app.with(|harness| harness.page.limit_request);

        let ui = Ui::default();
        let mut page = app.with(|harness| harness.page.clone());
        page.update(
            &ui,
            &Shown::Power(Message::LimitResult {
                request: first,
                applied: Err(Some(true)),
            }),
        );
        assert_eq!(
            page.device.as_ref().and_then(|(_, health)| health.limit),
            Some((false, 75, 80))
        );
        page.update(
            &ui,
            &Shown::Power(Message::LimitResult {
                request: second,
                applied: Ok(false),
            }),
        );
        assert_eq!(page.confirmed_limit, Some(false));
        page.update(
            &ui,
            &Shown::Power(Message::LimitResult {
                request: second,
                applied: Err(Some(true)),
            }),
        );
        assert_eq!(
            page.device.as_ref().and_then(|(_, health)| health.limit),
            Some((true, 75, 80))
        );
        drop((server, bus, dir));
    }
}
