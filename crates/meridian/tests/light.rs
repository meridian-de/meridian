//! Automatic brightness, as stand-ins for iio-sensor-proxy on the
//! session's own system bus and for meridian-daemon's brightness on its
//! session bus tell it.

use std::time::Duration;

use glib::prelude::*;
use meridian::control::Request;
use meridian_testing::{Service, Session, wait_until};

const SENSORS: &str = "net.hadess.SensorProxy";
const SENSORS_PATH: &str = "/net/hadess/SensorProxy";
const SENSORS_XML: &str = r#"<node><interface name="net.hadess.SensorProxy">
  <method name="ClaimLight"/>
  <method name="ReleaseLight"/>
  <property name="HasAmbientLight" type="b" access="read"/>
  <property name="LightLevelUnit" type="s" access="read"/>
  <property name="LightLevel" type="d" access="read"/>
</interface></node>"#;
const DAEMON: &str = "org.meridian.Daemon";
const BRIGHTNESS_PATH: &str = "/org/meridian/Brightness";
const BRIGHTNESS_XML: &str = r#"<node><interface name="org.meridian.Brightness">
  <method name="SetBrightness"><arg type="d" direction="in"/></method>
  <method name="SetAutomaticBrightness">
    <arg type="d" direction="in"/><arg type="u" direction="in"/>
  </method>
  <property name="Brightness" type="d" access="read"/>
  <property name="SetByHand" type="(ud)" access="read"/>
</interface></node>"#;
const BY_LIGHT: &str = "SetAutomaticBrightness";
const DISPLAYS: &str = "org/meridian/displays";

fn session(on: bool) -> Session {
    Session::builder()
        .system_bus()
        .setting(
            DISPLAYS,
            "auto-brightness",
            if on { "true" } else { "false" },
        )
        .start()
}

fn sensors(session: &Session, found: bool, lux: f64) -> Service {
    sensors_reading(session, found, Some(lux))
}

fn sensors_reading(session: &Session, found: bool, lux: Option<f64>) -> Service {
    Service::builder(SENSORS)
        .object_with_properties(
            SENSORS_PATH,
            SENSORS_XML,
            &[
                ("HasAmbientLight", found.to_variant()),
                ("LightLevelUnit", "lux".to_variant()),
                ("LightLevel", 0.0.to_variant()),
            ],
            move |call, properties| {
                if call.method == "ClaimLight"
                    && let Some(lux) = lux
                {
                    properties.set("LightLevel", lux.to_variant());
                }
                Ok(None)
            },
        )
        .start(session.system_bus().address())
}

fn sensors_first_telling_none(session: &Session, lux: Option<f64>) -> Service {
    Service::builder(SENSORS)
        .object_with_properties(
            SENSORS_PATH,
            SENSORS_XML,
            &[
                ("HasAmbientLight", true.to_variant()),
                ("LightLevelUnit", "lux".to_variant()),
                ("LightLevel", 4.0.to_variant()),
            ],
            move |call, properties| {
                if call.method == "ClaimLight" {
                    properties.set("LightLevel", 0.0.to_variant());
                    if let Some(lux) = lux {
                        let later = properties.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(400));
                            later.set("LightLevel", lux.to_variant());
                        });
                    }
                }
                Ok(None)
            },
        )
        .start(session.system_bus().address())
}

fn daemon(session: &Session) -> Service {
    daemon_having_counted(session, 0)
}

fn daemon_having_counted(session: &Session, times: u32) -> Service {
    Service::builder(DAEMON)
        .object_with_properties(
            BRIGHTNESS_PATH,
            BRIGHTNESS_XML,
            &[
                ("Brightness", 0.5.to_variant()),
                ("SetByHand", (times, 0.0f64).to_variant()),
            ],
            move |call, properties| {
                let set_by_hand = || {
                    properties
                        .get("SetByHand")
                        .and_then(|set| set.get::<(u32, f64)>())
                        .expect("a count")
                };
                if call.method == "SetBrightness"
                    && let Some((level,)) = call.parameters.get::<(f64,)>()
                {
                    properties.set("Brightness", level.to_variant());
                    properties.set("SetByHand", (set_by_hand().0 + 1, level).to_variant());
                }
                if call.method == "SetAutomaticBrightness"
                    && let Some((level, times)) = call.parameters.get::<(f64, u32)>()
                    && times == set_by_hand().0
                {
                    properties.set("Brightness", level.to_variant());
                }
                Ok(None)
            },
        )
        .start(session.session_bus().address())
}

fn levels_asked(daemon: &Service) -> Vec<f64> {
    daemon
        .calls_to(BY_LIGHT)
        .iter()
        .map(|call| call.parameters.get::<(f64, u32)>().expect("a level").0)
        .collect()
}

fn slide(session: &Session, level: f64) {
    session
        .session_bus()
        .connect()
        .call_sync(
            Some(DAEMON),
            BRIGHTNESS_PATH,
            "org.meridian.Brightness",
            "SetBrightness",
            Some(&(level,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("the brightness set");
}

fn keep_wait() {
    std::thread::sleep(Duration::from_millis(1200));
}

fn offset(session: &Session) -> f64 {
    setting(session, "auto-brightness-offset")
        .parse()
        .expect("an offset")
}

fn brightness(daemon: &Service) -> f64 {
    daemon
        .properties(BRIGHTNESS_PATH)
        .get("Brightness")
        .and_then(|level| level.get())
        .expect("a brightness")
}

fn light(sensors: &Service, lux: f64) {
    sensors
        .properties(SENSORS_PATH)
        .set("LightLevel", lux.to_variant());
}

fn settled(daemon: &Service) -> f64 {
    let mut last = f64::NAN;
    wait_until("the brightness to settle", || {
        std::thread::sleep(Duration::from_millis(300));
        let now = brightness(daemon);
        let still = (now - last).abs() < 1e-9;
        last = now;
        still
    });
    last
}

fn calls(service: &Service, method: &str) -> usize {
    service.calls_to(method).len()
}

fn setting(session: &Session, key: &str) -> String {
    let output = session
        .command("gsettings")
        .args(["get", "org.meridian.displays", key])
        .output()
        .expect("gsettings runs");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[test]
fn the_brightness_follows_the_light() {
    let session = session(true);
    let daemon = daemon(&session);
    let sensors = sensors(&session, true, 5.0);
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") > 0
    });
    let dim = settled(&daemon);
    light(&sensors, 20_000.0);
    wait_until("a brighter display", || brightness(&daemon) > dim + 0.3);
    let bright = settled(&daemon);
    light(&sensors, 5.0);
    wait_until("the display dim again", || brightness(&daemon) < dim + 0.02);
    assert!((settled(&daemon) - dim).abs() < 0.02);
    assert!(bright > dim);
}

#[test]
fn light_about_the_same_leaves_the_brightness_be() {
    let session = session(true);
    let daemon = daemon(&session);
    let sensors = sensors(&session, true, 300.0);
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") > 0
    });
    let level = settled(&daemon);
    let set = calls(&daemon, BY_LIGHT);
    for lux in [320.0, 290.0, 330.0, 300.0] {
        light(&sensors, lux);
        session.compositor().settle();
    }
    assert!((settled(&daemon) - level).abs() < 1e-9);
    assert_eq!(calls(&daemon, BY_LIGHT), set);
}

#[test]
fn a_brightness_set_by_hand_moves_the_curve_and_stays() {
    let session = session(true);
    let daemon = daemon(&session);
    let sensors = sensors(&session, true, 50.0);
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") > 0
    });
    let level = settled(&daemon);
    slide(&session, level + 0.3);
    wait_until("the offset kept", || {
        setting(&session, "auto-brightness-offset")
            .parse::<f64>()
            .is_ok_and(|offset| offset > 0.0)
    });
    assert_eq!(setting(&session, "auto-brightness"), "true");
    assert!((settled(&daemon) - (level + 0.3)).abs() < 1e-9);
    // Light about the same leaves it there.
    let set = calls(&daemon, BY_LIGHT);
    light(&sensors, 55.0);
    session.compositor().settle();
    assert!((settled(&daemon) - (level + 0.3)).abs() < 1e-9);
    assert_eq!(calls(&daemon, BY_LIGHT), set);
    // Brighter light goes on from there, and the same light comes back to it.
    light(&sensors, 5_000.0);
    wait_until("brighter still", || brightness(&daemon) > level + 0.35);
    settled(&daemon);
    light(&sensors, 50.0);
    wait_until("the level set by hand again", || {
        brightness(&daemon) < level + 0.32
    });
    assert!((settled(&daemon) - (level + 0.3)).abs() < 0.02);
}

#[test]
fn a_change_eased_to_leaves_the_offset_and_only_moves_one_way() {
    let session = session(true);
    let daemon = daemon(&session);
    let sensors = sensors(&session, true, 5.0);
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") > 0
    });
    let dim = settled(&daemon);
    let from = calls(&daemon, BY_LIGHT);
    light(&sensors, 20_000.0);
    wait_until("a brighter display", || brightness(&daemon) > dim + 0.3);
    settled(&daemon);
    keep_wait();
    assert!(offset(&session).abs() < f64::EPSILON, "the offset moved");
    let levels = levels_asked(&daemon).split_off(from);
    assert!(
        levels.windows(2).all(|pair| pair[0] <= pair[1]),
        "the levels went back: {levels:?}"
    );
}

#[test]
fn a_daemon_that_counted_before_it_was_followed_takes_the_levels() {
    let session = session(true);
    let daemon = daemon_having_counted(&session, 3);
    session.compositor().settle();
    let _sensors = sensors(&session, true, 14.0);
    wait_until("the light followed", || calls(&daemon, BY_LIGHT) > 0);
    assert!(
        (settled(&daemon) - 0.5).abs() > 0.1,
        "the level was dropped"
    );
    assert!(offset(&session).abs() < f64::EPSILON, "the offset moved");
}

#[test]
fn short_pulses_leave_the_brightness_and_the_offset_alone() {
    let session = session(true);
    let daemon = daemon(&session);
    let sensors = sensors(&session, true, 14.0);
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") > 0
    });
    let level = settled(&daemon);
    let set = calls(&daemon, BY_LIGHT);
    for millis in [300, 1000, 100, 700, 500] {
        light(&sensors, 47.0);
        std::thread::sleep(Duration::from_millis(millis));
        light(&sensors, 14.0);
        std::thread::sleep(Duration::from_millis(1500));
    }
    assert_eq!(calls(&daemon, BY_LIGHT), set, "{:?}", levels_asked(&daemon));
    assert!((brightness(&daemon) - level).abs() < 1e-9);
    assert!(offset(&session).abs() < f64::EPSILON, "the offset moved");
}

#[test]
fn a_slider_move_in_a_pulse_holds_once_it_ends() {
    let session = session(true);
    let daemon = daemon(&session);
    let sensors = sensors(&session, true, 14.0);
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") > 0
    });
    settled(&daemon);
    let set = calls(&daemon, BY_LIGHT);
    light(&sensors, 47.0);
    std::thread::sleep(Duration::from_millis(100));
    slide(&session, 0.6);
    std::thread::sleep(Duration::from_millis(300));
    light(&sensors, 14.0);
    keep_wait();
    let kept = offset(&session);
    assert!(kept > 0.3, "by the pulse: {kept}");
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(calls(&daemon, BY_LIGHT), set, "{:?}", levels_asked(&daemon));
    assert!((brightness(&daemon) - 0.6).abs() < 1e-9);
    assert!((offset(&session) - kept).abs() < f64::EPSILON);
}

#[test]
fn a_lasting_change_is_followed_and_keeps_the_slider_s_offset() {
    let session = session(true);
    let daemon = daemon(&session);
    let sensors = sensors(&session, true, 14.0);
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") > 0
    });
    let level = settled(&daemon);
    slide(&session, level + 0.2);
    keep_wait();
    let kept = offset(&session);
    assert!(kept > 0.0);
    light(&sensors, 5_000.0);
    wait_until("a brighter display", || brightness(&daemon) > level + 0.3);
    settled(&daemon);
    keep_wait();
    assert!((offset(&session) - kept).abs() < f64::EPSILON, "it moved");
}

#[test]
fn a_slider_move_before_the_first_reading_holds_from_it() {
    let session = session(true);
    let daemon = daemon(&session);
    let sensors = sensors_reading(&session, true, None);
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") > 0
    });
    session.compositor().settle();
    slide(&session, 0.6);
    session.compositor().settle();
    light(&sensors, 14.0);
    keep_wait();
    assert!(offset(&session) > 0.3, "{}", offset(&session));
    assert!((settled(&daemon) - 0.6).abs() < 1e-9);
    assert_eq!(calls(&daemon, BY_LIGHT), 0);
}

#[test]
fn a_slider_move_with_it_off_holds_once_it_is_on() {
    let session = session(false);
    let daemon = daemon(&session);
    let sensors = sensors(&session, true, 14.0);
    session.compositor().settle();
    slide(&session, 0.6);
    session.compositor().settle();
    let status = session
        .command("gsettings")
        .args(["set", "org.meridian.displays", "auto-brightness", "true"])
        .status()
        .expect("gsettings runs");
    assert!(status.success());
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") > 0
    });
    keep_wait();
    assert!(offset(&session) > 0.3, "{}", offset(&session));
    assert!((settled(&daemon) - 0.6).abs() < 1e-9);
    assert_eq!(calls(&daemon, BY_LIGHT), 0);
}

#[test]
fn settings_read_before_the_offset_is_kept_do_not_put_the_old_one_back() {
    let session = session(true);
    let daemon = daemon(&session);
    let sensors = sensors(&session, true, 14.0);
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") > 0
    });
    settled(&daemon);
    let set = calls(&daemon, BY_LIGHT);
    slide(&session, 0.6);
    session.compositor().settle();
    let status = session
        .command("gsettings")
        .args(["set", "org.meridian.displays", "lowest-brightness", "0.02"])
        .status()
        .expect("gsettings runs");
    assert!(status.success());
    keep_wait();
    assert!((settled(&daemon) - 0.6).abs() < 1e-9);
    assert_eq!(calls(&daemon, BY_LIGHT), set);
    assert!(offset(&session) > 0.3, "{}", offset(&session));
}

#[test]
fn a_false_reading_of_no_light_is_not_followed() {
    // The level 4 lux calls for, and 0 lux.
    const AT_4_LUX: f64 = 0.0799;
    let session = session(true);
    let daemon = daemon(&session);
    let sensors = sensors_first_telling_none(&session, Some(4.0));
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") > 0
    });
    wait_until("the light followed", || calls(&daemon, BY_LIGHT) > 0);
    settled(&daemon);
    let levels = levels_asked(&daemon);
    assert!(
        levels.iter().all(|level| (level - AT_4_LUX).abs() < 0.005),
        "went by the 0 lux told first: {levels:?}"
    );
}

#[test]
fn a_dark_room_is_believed_in_a_moment() {
    // The level 0 lux calls for.
    const AT_0_LUX: f64 = 0.0299;
    let session = session(true);
    let daemon = daemon(&session);
    let sensors = sensors_first_telling_none(&session, None);
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") > 0
    });
    wait_until("the dark followed", || calls(&daemon, BY_LIGHT) > 0);
    assert!((settled(&daemon) - AT_0_LUX).abs() < 0.005);
}

#[test]
fn the_sensor_is_let_go_of_while_off_or_dark() {
    let session = session(false);
    let _daemon = daemon(&session);
    let sensors = sensors(&session, true, 100.0);
    session.compositor().settle();
    assert_eq!(calls(&sensors, "ClaimLight"), 0, "claimed while off");
    let set = |value: &str| {
        let status = session
            .command("gsettings")
            .args(["set", "org.meridian.displays", "auto-brightness", value])
            .status()
            .expect("gsettings runs");
        assert!(status.success());
    };
    set("true");
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") == 1
    });
    session.compositor().request(Request::OutputPower {
        output: None,
        on: false,
    });
    wait_until("the light sensor let go of in the dark", || {
        calls(&sensors, "ReleaseLight") == 1
    });
    session.compositor().request(Request::OutputPower {
        output: None,
        on: true,
    });
    wait_until("the light sensor claimed once lit", || {
        calls(&sensors, "ClaimLight") == 2
    });
    set("false");
    wait_until("the light sensor let go of once off", || {
        calls(&sensors, "ReleaseLight") == 2
    });
}

#[test]
fn sensors_coming_late_and_starting_again_are_followed() {
    let session = session(true);
    let daemon = daemon(&session);
    session.compositor().settle();
    let first = sensors(&session, true, 5.0);
    wait_until("the light sensor claimed", || {
        calls(&first, "ClaimLight") > 0
    });
    let dim = settled(&daemon);
    drop(first);
    let again = sensors(&session, true, 20_000.0);
    wait_until("the light sensor claimed again", || {
        calls(&again, "ClaimLight") > 0
    });
    wait_until("a brighter display", || brightness(&daemon) > dim + 0.3);
}

#[test]
fn without_a_light_sensor_the_brightness_is_left_alone() {
    let session = session(true);
    let daemon = daemon(&session);
    let sensors = sensors(&session, false, 0.0);
    wait_until("the sensors asked", || calls(&sensors, "ClaimLight") > 0);
    session.compositor().settle();
    assert_eq!(calls(&daemon, BY_LIGHT), 0);
}

#[test]
fn a_level_not_read_since_the_claim_is_not_followed() {
    let session = session(true);
    let daemon = daemon(&session);
    let sensors = sensors_reading(&session, true, None);
    wait_until("the light sensor claimed", || {
        calls(&sensors, "ClaimLight") > 0
    });
    session.compositor().settle();
    assert_eq!(calls(&daemon, BY_LIGHT), 0);
}
