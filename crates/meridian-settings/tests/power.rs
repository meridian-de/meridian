use std::collections::HashMap;

use glib::prelude::*;

use super::*;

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
    settings.choose("Blank Screen Delay", &["End", "Up"]);
    wait_until("the screen never blanked", || {
        power(&settings).blank_screen_delay == 0
    });
}

#[test]
fn suspending_while_plugged_in() {
    let settings = settings();
    assert_eq!(power(&settings).idle_suspend_plugged_in, 0);
    settings.choose("Plugged In", &["Home", "Down"]);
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
    settings.click_on(Role::RadioButton, "Power Saver");
    wait_mode(&services, "power-saver");
}

#[test]
fn a_mode_set_elsewhere_is_checked() {
    let mut services = Vec::new();
    let settings = with_services(&mut services);
    services[0]
        .properties(PROFILES_PATH)
        .set("ActiveProfile", "performance".to_variant());
    let performance = settings.view(&[], Role::RadioButton, "Performance");
    let (_, y) = performance.middle();
    wait_until("performance checked", || {
        settings.pixel(performance.x + 17, y) == CHECKED
    });
    settings.click_on(Role::RadioButton, "Balanced");
    wait_mode(&services, "balanced");
}

#[test]
fn the_battery_percentage_in_the_top_bar_inside_the_battery() {
    let mut services = Vec::new();
    let settings = with_services(&mut services);
    settings.click_on(Role::ToggleButton, "Show Battery Percentage");
    wait_until("the percentage shown", || {
        panel(&settings).battery_percentage
    });
    settings.choose("Battery Percentage", &["End"]);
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
    settings.click_on(Role::ToggleButton, "Limit Charging");
    wait_until("the limit on", || enabled() == Some(true));
    settings.click_on(Role::ToggleButton, "Limit Charging");
    wait_until("the limit off", || enabled() == Some(false));
}

#[test]
fn the_battery_s_low_and_critical_levels() {
    let mut services = Vec::new();
    let settings = with_services(&mut services);
    assert_eq!(power(&settings).low_battery_level, 20);
    settings.choose("Low At", &["Home"]);
    wait_until("low at 10%", || power(&settings).low_battery_level == 10);
    settings.click_on(Role::ToggleButton, "Power Saver When Low");
    wait_until("no Power Saver", || {
        !power(&settings).low_battery_power_saver
    });
    settings.choose("Critical At", &["End"]);
    wait_until("critical at 10%", || {
        power(&settings).critical_battery_level == 10
    });
}

#[test]
fn suspending_on_battery() {
    let mut services = Vec::new();
    let settings = with_services(&mut services);
    assert_eq!(power(&settings).idle_suspend_on_battery, 900);
    settings.choose("On Battery", &["Home"]);
    wait_until("five minutes", || {
        power(&settings).idle_suspend_on_battery == 300
    });
}

#[test]
fn the_power_button_suspends_or_powers_off() {
    let settings = settings();
    assert_eq!(power(&settings).power_button, groups::PowerButton::Suspend);
    settings.choose("Power Button", &["Home"]);
    wait_until("Power Off", || {
        power(&settings).power_button == groups::PowerButton::PowerOff
    });
}
