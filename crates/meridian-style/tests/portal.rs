//! The look read from a Settings portal on a bus of the test's own.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use glib::{Variant, prelude::*};
use meridian_style::{Scheme, Session};
use meridian_testing::{Bus, Service};

const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.portal.Settings";
const SETTINGS_XML: &str = r#"<node><interface name="org.freedesktop.portal.Settings">
  <method name="ReadAll">
    <arg type="as" direction="in"/><arg type="a{sa{sv}}" direction="out"/>
  </method>
  <signal name="SettingChanged">
    <arg type="s"/><arg type="s"/><arg type="v"/>
  </signal>
</interface></node>"#;
const APPEARANCE: &str = "org.freedesktop.appearance";

#[test]
fn the_look_is_read_and_followed_through_the_portal() {
    let directory = tempfile::tempdir().expect("a directory for the bus");
    let bus = Bus::start(directory.path());
    let portal = Service::builder("org.freedesktop.portal.Desktop")
        .object(PORTAL_PATH, SETTINGS_XML, |_| {
            let appearance: HashMap<&str, Variant> = HashMap::from([
                ("color-scheme", 1u32.to_variant()),
                ("accent-color", (0.0, 0.5, 1.0).to_variant()),
            ]);
            Ok(Some(
                (HashMap::from([(APPEARANCE, appearance)]),).to_variant(),
            ))
        })
        .start(bus.address());
    let connection = zbus::block_on(async {
        zbus::connection::Builder::address(bus.address())?
            .build()
            .await
    })
    .expect("connected to the bus");
    let mut running = meridian_loop::Loop::new().expect("a loop");

    let session = Session::portal(&connection, &connection);
    let told = Rc::new(Cell::new(0));
    let counted = Rc::clone(&told);
    session.connect_changed(move || counted.set(counted.get() + 1));
    running.turn_until(|| told.get() > 0);
    let chosen = session.choices();
    assert_eq!((chosen.scheme, chosen.accent), (Scheme::Dark, 0x0080ff));

    let before = told.get();
    portal.emit(
        PORTAL_PATH,
        SETTINGS,
        "SettingChanged",
        Some(&(APPEARANCE, "color-scheme", 0u32.to_variant()).to_variant()),
    );
    running.turn_until(|| told.get() > before);
    assert_eq!(session.choices().scheme, Scheme::Light);

    let before = told.get();
    portal.emit(
        PORTAL_PATH,
        SETTINGS,
        "SettingChanged",
        Some(&("org.meridian.glass", "enabled", false.to_variant()).to_variant()),
    );
    running.turn_until(|| told.get() > before);
    assert!(!session.choices().glass);
}

#[test]
fn portal_session_does_not_block_while_portal_is_slow() {
    use std::time::{Duration, Instant};

    let directory = tempfile::tempdir().expect("a directory for the bus");
    let bus = Bus::start(directory.path());
    let _portal = Service::builder("org.freedesktop.portal.Desktop")
        .object(PORTAL_PATH, SETTINGS_XML, |_| {
            std::thread::sleep(Duration::from_millis(600));
            let appearance: HashMap<&str, Variant> = HashMap::from([
                ("color-scheme", 1u32.to_variant()),
                ("accent-color", (0.0, 0.5, 1.0).to_variant()),
            ]);
            Ok(Some(
                (HashMap::from([(APPEARANCE, appearance)]),).to_variant(),
            ))
        })
        .start(bus.address());
    let connection = zbus::block_on(async {
        zbus::connection::Builder::address(bus.address())?
            .build()
            .await
    })
    .expect("connected to the bus");
    let mut running = meridian_loop::Loop::new().expect("a loop");

    let started = Instant::now();
    let session = Session::portal(&connection, &connection);
    assert!(
        started.elapsed() < Duration::from_millis(200),
        "Session::portal must not block the UI thread while portal ReadAll is pending (took {:?})",
        started.elapsed()
    );
    let told = Rc::new(Cell::new(0));
    let counted = Rc::clone(&told);
    session.connect_changed(move || counted.set(counted.get() + 1));
    running.turn_until(|| told.get() > 0);
    let chosen = session.choices();
    assert_eq!((chosen.scheme, chosen.accent), (Scheme::Dark, 0x0080ff));
}
