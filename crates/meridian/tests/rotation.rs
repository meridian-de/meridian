//! The display turning with the device, as a stand-in for iio-sensor-proxy
//! on the session's own system bus tells it.

use glib::prelude::*;
use meridian_testing::{Service, Session, wait_until};

const SENSORS: &str = "net.hadess.SensorProxy";
const SENSORS_PATH: &str = "/net/hadess/SensorProxy";
const INTROSPECTION: &str = r#"<node><interface name="net.hadess.SensorProxy">
  <method name="ClaimAccelerometer"/>
  <method name="ReleaseAccelerometer"/>
  <property name="HasAccelerometer" type="b" access="read"/>
  <property name="AccelerometerOrientation" type="s" access="read"/>
</interface></node>"#;

fn sensors(session: &Session) -> Service {
    sensors_found(session, true, "normal")
}

fn sensors_found(session: &Session, found: bool, orientation: &str) -> Service {
    Service::builder(SENSORS)
        .object_with_properties(
            SENSORS_PATH,
            INTROSPECTION,
            &[
                ("HasAccelerometer", found.to_variant()),
                ("AccelerometerOrientation", orientation.to_variant()),
            ],
            |_, _| Ok(None),
        )
        .start(session.system_bus().address())
}

fn turn(sensors: &Service, orientation: &str) {
    sensors
        .properties(SENSORS_PATH)
        .set("AccelerometerOrientation", orientation.to_variant());
}

fn size(session: &Session) -> (i32, i32) {
    let output = &session.compositor().outputs()[0];
    (output.width, output.height)
}

fn hold(session: &Session, held: bool) {
    let set = session
        .command("gsettings")
        .args([
            "set",
            "org.meridian.behaviour",
            "rotation-locked",
            &held.to_string(),
        ])
        .status()
        .expect("gsettings runs");
    assert!(set.success(), "gsettings failed");
}

#[test]
fn the_display_turns_with_the_device() {
    let session = Session::builder().system_bus().start();
    let sensors = sensors(&session);
    turn(&sensors, "left-up");
    wait_until("the display standing", || size(&session) == (640, 960));
    turn(&sensors, "bottom-up");
    wait_until("the display lying", || size(&session) == (960, 640));
    turn(&sensors, "right-up");
    wait_until("the display standing again", || {
        size(&session) == (640, 960)
    });
}

#[test]
fn an_accelerometer_found_after_the_sensors_came_turns_the_display() {
    let session = Session::builder().system_bus().start();
    let sensors = sensors_found(&session, false, "undefined");
    wait_until("the accelerometer claimed", || {
        !sensors.calls_to("ClaimAccelerometer").is_empty()
    });
    sensors
        .properties(SENSORS_PATH)
        .set("HasAccelerometer", true.to_variant());
    turn(&sensors, "left-up");
    wait_until("the display standing", || size(&session) == (640, 960));
}

#[test]
fn the_rotation_lock_holds_the_display_as_it_is() {
    let session = Session::builder()
        .system_bus()
        .setting("org/meridian/behaviour", "rotation-locked", "true")
        .start();
    let sensors = sensors(&session);
    turn(&sensors, "left-up");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(size(&session), (960, 640), "turned while held");
    assert!(
        sensors.calls_to("ClaimAccelerometer").is_empty(),
        "claimed while held"
    );
}

#[test]
fn held_once_turned_the_display_stays_turned_and_follows_again_once_let_go() {
    let session = Session::builder().system_bus().start();
    let sensors = sensors(&session);
    turn(&sensors, "left-up");
    wait_until("the display standing", || size(&session) == (640, 960));
    hold(&session, true);
    wait_until("the accelerometer let go of", || {
        !sensors.calls_to("ReleaseAccelerometer").is_empty()
    });
    assert_eq!(size(&session), (640, 960), "turned back as it was held");
    turn(&sensors, "bottom-up");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(size(&session), (640, 960), "turned while held");
    hold(&session, false);
    wait_until("the display lying as the device is", || {
        size(&session) == (960, 640)
    });
}
