//! The display turning with the device in tablet mode, as a stand-in for
//! iio-sensor-proxy on the session's own system bus tells it.

use glib::prelude::*;
use meridian_testing::{Chassis, Fake, Service, Session, wait_until};

const SENSORS: &str = "net.hadess.SensorProxy";
const SENSORS_PATH: &str = "/net/hadess/SensorProxy";
const INTROSPECTION: &str = r#"<node><interface name="net.hadess.SensorProxy">
  <method name="ClaimAccelerometer"/>
  <method name="ReleaseAccelerometer"/>
  <property name="HasAccelerometer" type="b" access="read"/>
  <property name="AccelerometerOrientation" type="s" access="read"/>
</interface></node>"#;

fn sensors(session: &Session) -> Service {
    Service::builder(SENSORS)
        .object_with_properties(
            SENSORS_PATH,
            INTROSPECTION,
            &[
                ("HasAccelerometer", true.to_variant()),
                ("AccelerometerOrientation", "normal".to_variant()),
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

fn tablet(session: &Session, on: bool) {
    let compositor = session.compositor();
    compositor.fake(Fake::Chassis(Chassis::Tablet));
    compositor.fake(Fake::Touchscreen(true));
    compositor.fake(Fake::Keyboard(!on));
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
fn in_tablet_mode_the_display_turns_with_the_device_and_back_after() {
    let session = Session::builder().system_bus().start();
    let sensors = sensors(&session);
    turn(&sensors, "left-up");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        sensors.calls_to("ClaimAccelerometer").is_empty(),
        "claimed out of tablet mode"
    );
    tablet(&session, true);
    wait_until("the display standing", || size(&session) == (640, 960));
    turn(&sensors, "bottom-up");
    wait_until("the display lying", || size(&session) == (960, 640));
    turn(&sensors, "right-up");
    wait_until("the display standing again", || {
        size(&session) == (640, 960)
    });
    tablet(&session, false);
    wait_until("the display as it was", || size(&session) == (960, 640));
    wait_until("the accelerometer let go of", || {
        !sensors.calls_to("ReleaseAccelerometer").is_empty()
    });
    turn(&sensors, "left-up");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(size(&session), (960, 640), "turned out of tablet mode");
}

#[test]
fn the_rotation_lock_holds_the_display_as_it_is() {
    let session = Session::builder()
        .system_bus()
        .setting("org/meridian/behaviour", "rotation-locked", "true")
        .start();
    let sensors = sensors(&session);
    tablet(&session, true);
    turn(&sensors, "left-up");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(size(&session), (960, 640), "turned while held");
    assert!(
        sensors.calls_to("ClaimAccelerometer").is_empty(),
        "claimed while held"
    );
}

#[test]
fn held_once_turned_the_display_stays_turned_until_tablet_mode_ends() {
    let session = Session::builder().system_bus().start();
    let sensors = sensors(&session);
    turn(&sensors, "left-up");
    tablet(&session, true);
    wait_until("the display standing", || size(&session) == (640, 960));
    hold(&session, true);
    wait_until("the accelerometer let go of", || {
        !sensors.calls_to("ReleaseAccelerometer").is_empty()
    });
    assert_eq!(size(&session), (640, 960), "turned back as it was held");
    turn(&sensors, "bottom-up");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(size(&session), (640, 960), "turned while held");
    tablet(&session, false);
    wait_until("the display as it was", || size(&session) == (960, 640));
}
