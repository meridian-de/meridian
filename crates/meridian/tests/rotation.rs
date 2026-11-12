//! The display turning with the device, as a stand-in for iio-sensor-proxy
//! on the session's own system bus tells it.

use glib::prelude::*;
use meridian_testing::{Locker, Locking, Service, Session, Window, wait_until};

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

#[test]
fn the_accelerometer_is_let_go_of_while_the_display_is_dark() {
    use meridian::control::Request;
    let session = Session::builder().system_bus().start();
    let sensors = sensors(&session);
    let calls = |method| sensors.calls_to(method).len();
    wait_until("the accelerometer claimed", || {
        calls("ClaimAccelerometer") == 1
    });
    let power = |on| {
        session
            .compositor()
            .request(Request::OutputPower { output: None, on });
    };
    power(false);
    wait_until("the accelerometer let go of in the dark", || {
        calls("ReleaseAccelerometer") == 1
    });
    turn(&sensors, "left-up");
    power(true);
    wait_until("the accelerometer claimed once lit", || {
        calls("ClaimAccelerometer") == 2
    });
    wait_until(
        "the display standing as the device turned in the dark",
        || size(&session) == (640, 960),
    );
}

#[test]
fn the_overview_open_as_the_display_turns_is_laid_out_on_it_again() {
    use meridian::control::{Request, Response, Switch};
    let session = Session::builder().system_bus().start();
    let sensors = sensors(&session);
    let compositor = session.compositor();
    let _windows = [
        Window::open(compositor, "one"),
        Window::open(compositor, "two"),
    ];
    wait_until("both windows", || compositor.windows().len() == 2);
    compositor.request(Request::Overview(Some(Switch::On)));
    turn(&sensors, "left-up");
    wait_until("the display standing", || size(&session) == (640, 960));
    wait_until(
        "each window laid out on the display standing",
        || match compositor.request(Request::Overview(None)) {
            Response::Overview { places, .. } => {
                places.len() == 2
                    && places
                        .iter()
                        .all(|place| place.x >= 0 && place.x + place.width <= 640)
            }
            other => panic!("overview: {other:?}"),
        },
    );
}

#[test]
fn a_window_in_the_overview_takes_the_shape_its_turned_display_gives_it() {
    use meridian::control::{Request, Response, Switch};
    let session = Session::builder().system_bus().start();
    let sensors = sensors(&session);
    let compositor = session.compositor();
    let _window = Window::open(compositor, "one");
    let id = compositor.wait_window("one").id;
    compositor.maximize(id, true);
    wait_until("the window lying wide", || {
        let window = compositor.window(id);
        window.maximized && window.width > window.height
    });
    compositor.request(Request::Overview(Some(Switch::On)));
    turn(&sensors, "left-up");
    wait_until("the window standing", || {
        let window = compositor.window(id);
        window.height > window.width
    });
    wait_until(
        "its place in the overview standing too",
        || match compositor.request(Request::Overview(None)) {
            Response::Overview { places, .. } => {
                places.len() == 1 && places[0].height > places[0].width
            }
            other => panic!("overview: {other:?}"),
        },
    );
}

#[test]
fn a_phone_on_its_side_keeps_home_upright_and_turns_an_app() {
    let session = Session::builder()
        .system_bus()
        .size(640, 960)
        .setting("org/meridian/behaviour", "device-type", "'phone'")
        .start();
    let sensors = sensors(&session);
    turn(&sensors, "left-up");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(size(&session), (640, 960), "home turned on its side");
    let compositor = session.compositor();
    let window = Window::open(compositor, "app");
    wait_until("the app on its side", || size(&session) == (960, 640));
    drop(window);
    wait_until("home upright again", || size(&session) == (640, 960));
}

#[test]
fn a_phone_on_its_side_shows_the_lock_screen_upright() {
    let session = Session::builder()
        .system_bus()
        .size(640, 960)
        .setting("org/meridian/behaviour", "device-type", "'phone'")
        .start();
    let sensors = sensors(&session);
    turn(&sensors, "left-up");
    let compositor = session.compositor();
    let _window = Window::open(compositor, "app");
    wait_until("the app on its side", || size(&session) == (960, 640));
    let locker = Locker::lock(compositor, 0x20_40_60);
    locker.wait_for(Locking::Locked);
    wait_until("the lock screen upright", || size(&session) == (640, 960));
    locker.unlock();
    wait_until("the app on its side again", || size(&session) == (960, 640));
}

const ROTATE_BUTTON: (i32, i32) = (960 - 16 - 24, 640 - 16 - 24);

fn held_with_an_app() -> (Session, Service, Window) {
    let session = Session::builder()
        .system_bus()
        .setting("org/meridian/behaviour", "rotation-locked", "true")
        .start();
    let sensors = sensors(&session);
    let window = Window::open(session.compositor(), "app");
    wait_until("the accelerometer claimed for the app", || {
        !sensors.calls_to("ClaimAccelerometer").is_empty()
    });
    session.compositor().settle();
    (session, sensors, window)
}

fn at_the_button(session: &Session) -> [u8; 3] {
    session
        .compositor()
        .screenshot()
        .pixel(ROTATE_BUTTON.0, ROTATE_BUTTON.1)
}

#[test]
fn held_with_an_app_in_front_a_button_turns_the_display_once() {
    let (session, sensors, _window) = held_with_an_app();
    let before = at_the_button(&session);
    turn(&sensors, "left-up");
    wait_until("the button offered", || at_the_button(&session) != before);
    assert_eq!(size(&session), (960, 640), "turned while held");
    session.compositor().click(ROTATE_BUTTON.0, ROTATE_BUTTON.1);
    wait_until("the display standing", || size(&session) == (640, 960));
    let held = session
        .command("gsettings")
        .args(["get", "org.meridian.behaviour", "rotation-locked"])
        .output()
        .expect("gsettings runs");
    assert_eq!(String::from_utf8_lossy(&held.stdout).trim(), "true");
    turn(&sensors, "normal");
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(size(&session), (640, 960), "turned back while held");
}

#[test]
fn the_button_goes_as_the_device_is_turned_back() {
    let (session, sensors, _window) = held_with_an_app();
    let before = at_the_button(&session);
    turn(&sensors, "left-up");
    wait_until("the button offered", || at_the_button(&session) != before);
    turn(&sensors, "normal");
    // Well before the while it is offered for runs out.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while at_the_button(&session) != before {
        assert!(
            std::time::Instant::now() < until,
            "the button still offered"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
