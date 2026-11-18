use std::collections::HashMap;

use glib::prelude::*;

use super::*;

const BLANK_DELAY: i32 = 137;
const SUSPEND_PLUGGED_IN: i32 = 270;

fn settings() -> Settings {
    let settings = Settings::start(
        Session::builder()
            .size(1600, 900)
            .config::<groups::Power>(|power| power.blank_screen_delay = 420),
    )
    .tall(900);
    settings.open(Page::Power);
    settings
}

#[test]
fn a_delay_not_offered_is_kept_and_listed() {
    let settings = settings();
    assert_eq!(power(&settings).blank_screen_delay, 420);
    // Seven minutes is an item of its own after Never.
    settings.pick(BLANK_DELAY, &["End", "Up"]);
    wait_until("the screen never blanked", || {
        power(&settings).blank_screen_delay == 0
    });
}

#[test]
fn suspending_while_plugged_in() {
    let settings = settings();
    assert_eq!(power(&settings).idle_suspend_plugged_in, 0);
    settings.pick(SUSPEND_PLUGGED_IN, &["Home", "Down"]);
    wait_until("ten minutes", || {
        power(&settings).idle_suspend_plugged_in == 600
    });
}

const PROFILES: &str = "org.freedesktop.UPower.PowerProfiles";
const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const PROFILES_XML: &str = r#"<node><interface name="org.freedesktop.UPower.PowerProfiles">
  <property name="ActiveProfile" type="s" access="readwrite"/>
  <property name="Profiles" type="aa{sv}" access="read"/>
</interface></node>"#;
const BATTERY_PATH: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const BATTERY_XML: &str = r#"<node><interface name="org.freedesktop.UPower.Device">
  <property name="IsPresent" type="b" access="read"/>
  <property name="Percentage" type="d" access="read"/>
  <property name="State" type="u" access="read"/>
  <property name="TimeToEmpty" type="x" access="read"/>
  <property name="TimeToFull" type="x" access="read"/>
</interface></node>"#;
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_XML: &str = r#"<node><interface name="org.freedesktop.UPower">
  <method name="EnumerateDevices"><arg type="ao" direction="out"/></method>
  <property name="OnBattery" type="b" access="read"/>
</interface></node>"#;
const CELL_PATH: &str = "/org/freedesktop/UPower/devices/battery_BAT0";
const CELL_XML: &str = r#"<node><interface name="org.freedesktop.UPower.Device">
  <method name="EnableChargeThreshold"><arg type="b" direction="in"/></method>
  <property name="Type" type="u" access="read"/>
  <property name="PowerSupply" type="b" access="read"/>
  <property name="Capacity" type="d" access="read"/>
  <property name="ChargeCycles" type="i" access="read"/>
  <property name="ChargeThresholdSupported" type="b" access="read"/>
  <property name="ChargeThresholdEnabled" type="b" access="read"/>
  <property name="ChargeStartThreshold" type="u" access="read"/>
  <property name="ChargeEndThreshold" type="u" access="read"/>
</interface></node>"#;

fn with_services(services: &mut Vec<Service>) -> Settings {
    let settings = Settings::prepared(
        Session::builder().size(1600, 1400).system_bus(),
        |session| {
            let bus = session.system_bus().address();
            let profiles = ["power-saver", "balanced", "performance"]
                .iter()
                .map(|profile| HashMap::from([("Profile", profile.to_variant())]))
                .collect::<Vec<_>>();
            services.push(
                Service::builder(PROFILES)
                    .properties(
                        PROFILES_PATH,
                        PROFILES_XML,
                        &[
                            ("ActiveProfile", "balanced".to_variant()),
                            ("Profiles", profiles.to_variant()),
                        ],
                    )
                    .start(bus),
            );
            services.push(
                Service::builder("org.freedesktop.UPower")
                    .properties(
                        BATTERY_PATH,
                        BATTERY_XML,
                        &[
                            ("IsPresent", true.to_variant()),
                            ("Percentage", 77.0.to_variant()),
                            // Discharging, three hours and twenty
                            // minutes left.
                            ("State", 2u32.to_variant()),
                            ("TimeToEmpty", 12_000i64.to_variant()),
                            ("TimeToFull", 0i64.to_variant()),
                        ],
                    )
                    .object_with_properties(
                        UPOWER_PATH,
                        UPOWER_XML,
                        &[("OnBattery", true.to_variant())],
                        |_, _| {
                            let paths = vec![
                                glib::variant::ObjectPath::try_from(CELL_PATH).expect("a path"),
                            ];
                            Ok(Some((paths,).to_variant()))
                        },
                    )
                    .object_with_properties(
                        CELL_PATH,
                        CELL_XML,
                        &[
                            ("Type", 2u32.to_variant()),
                            ("PowerSupply", true.to_variant()),
                            ("Capacity", 96.0.to_variant()),
                            ("ChargeCycles", 145i32.to_variant()),
                            ("ChargeThresholdSupported", true.to_variant()),
                            ("ChargeThresholdEnabled", false.to_variant()),
                            ("ChargeStartThreshold", 75u32.to_variant()),
                            ("ChargeEndThreshold", 80u32.to_variant()),
                        ],
                        |call, properties| {
                            if let Some((on,)) = call.parameters.get::<(bool,)>() {
                                properties.set("ChargeThresholdEnabled", on.to_variant());
                            }
                            Ok(None)
                        },
                    )
                    .start(bus),
            );
        },
    )
    .tall(1400);
    settings.open(Page::Power);
    settings
}

const PERFORMANCE: i32 = 136;
const BALANCED: i32 = 191;
const POWER_SAVER: i32 = 246;
const LIMIT_CHARGING: i32 = 522;
const BATTERY_PERCENTAGE: i32 = 577;
const PERCENTAGE_PLACE: i32 = 632;
const LOW_AT: i32 = 708;
const POWER_SAVER_WHEN_LOW: i32 = 764;
const CRITICAL_AT: i32 = 818;
const SUSPEND_ON_BATTERY: i32 = 1068;
const CHECK_X: i32 = 342;
const CHECKED: [u8; 3] = [0x0F, 0x8B, 0x8D];

#[track_caller]
fn wait_mode(services: &[Service], mode: &str) {
    wait_until(&format!("the {mode} mode"), || {
        services[0].properties(PROFILES_PATH).get("ActiveProfile") == Some(mode.to_variant())
    });
}

#[test]
fn the_power_saver_mode() {
    let mut services = Vec::new();
    let settings = with_services(&mut services);
    settings.click(ROW_X, POWER_SAVER);
    wait_mode(&services, "power-saver");
}

#[test]
fn a_mode_set_elsewhere_is_checked() {
    let mut services = Vec::new();
    let settings = with_services(&mut services);
    services[0]
        .properties(PROFILES_PATH)
        .set("ActiveProfile", "performance".to_variant());
    wait_until("performance checked", || {
        settings.pixel(CHECK_X, PERFORMANCE) == CHECKED
    });
    settings.click(ROW_X, BALANCED);
    wait_mode(&services, "balanced");
}

#[test]
fn the_battery_percentage_in_the_top_bar_inside_the_battery() {
    let mut services = Vec::new();
    let settings = with_services(&mut services);
    settings.click(SWITCH_X, BATTERY_PERCENTAGE);
    wait_until("the percentage shown", || {
        panel(&settings).battery_percentage
    });
    settings.pick(PERCENTAGE_PLACE, &["End"]);
    wait_until("the percentage inside", || {
        panel(&settings).battery_percentage_place == groups::BatteryPercentagePlace::Inside
    });
}

#[test]
fn the_limit_to_the_battery_s_charge() {
    let mut services = Vec::new();
    let settings = with_services(&mut services);
    let enabled = || {
        services[1]
            .properties(CELL_PATH)
            .get("ChargeThresholdEnabled")
            .and_then(|on| on.get::<bool>())
    };
    assert_eq!(enabled(), Some(false));
    settings.click(SWITCH_X, LIMIT_CHARGING);
    wait_until("the limit on", || enabled() == Some(true));
    settings.click(SWITCH_X, LIMIT_CHARGING);
    wait_until("the limit off", || enabled() == Some(false));
}

#[test]
fn the_battery_s_low_and_critical_levels() {
    let mut services = Vec::new();
    let settings = with_services(&mut services);
    assert_eq!(power(&settings).low_battery_level, 20);
    settings.pick(LOW_AT, &["Home"]);
    wait_until("low at 10%", || power(&settings).low_battery_level == 10);
    settings.click(SWITCH_X, POWER_SAVER_WHEN_LOW);
    wait_until("no Power Saver", || {
        !power(&settings).low_battery_power_saver
    });
    settings.pick(CRITICAL_AT, &["End"]);
    wait_until("critical at 10%", || {
        power(&settings).critical_battery_level == 10
    });
}

#[test]
fn suspending_on_battery() {
    let mut services = Vec::new();
    let settings = with_services(&mut services);
    assert_eq!(power(&settings).idle_suspend_on_battery, 900);
    settings.pick(SUSPEND_ON_BATTERY, &["Home"]);
    wait_until("five minutes", || {
        power(&settings).idle_suspend_on_battery == 300
    });
}

const POWER_BUTTON: i32 = 348;

#[test]
fn the_power_button_suspends_or_powers_off() {
    let settings = settings();
    assert_eq!(power(&settings).power_button, groups::PowerButton::Suspend);
    settings.pick(POWER_BUTTON, &["Home"]);
    wait_until("Power Off", || {
        power(&settings).power_button == groups::PowerButton::PowerOff
    });
}
