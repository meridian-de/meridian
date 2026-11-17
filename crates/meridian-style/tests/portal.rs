//! The look read from a Settings portal on a bus of the test's own.

use std::{
    cell::Cell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use gio::glib::{self, Variant, prelude::*};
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
    let context = glib::MainContext::default();
    let _owned = context.acquire().expect("the main context");

    let session = Session::portal(&connection).expect("the portal read");
    let chosen = session.choices();
    assert_eq!((chosen.scheme, chosen.accent), (Scheme::Dark, 0x0080ff));
    let told = Rc::new(Cell::new(0));
    let counted = Rc::clone(&told);
    session.connect_changed(move || counted.set(counted.get() + 1));

    portal.emit(
        PORTAL_PATH,
        SETTINGS,
        "SettingChanged",
        Some(&(APPEARANCE, "color-scheme", 0u32.to_variant()).to_variant()),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while told.get() == 0 {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the change"
        );
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(session.choices().scheme, Scheme::Light);
}
