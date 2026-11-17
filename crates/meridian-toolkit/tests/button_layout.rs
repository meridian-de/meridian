use std::{cell::Cell, process::Stdio, rc::Rc};

use glib::prelude::*;
use meridian_testing::{Service, Session, wait_until};
use meridian_toolkit::ButtonLayout;

const AS_FOLLOWER: &str = "MERIDIAN_TOOLKIT_LAYOUT_FOLLOWER";

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SETTINGS: &str = "org.freedesktop.portal.Settings";
const SETTINGS_XML: &str = r#"<node><interface name="org.freedesktop.portal.Settings">
  <method name="ReadOne">
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/>
  </method>
  <signal name="SettingChanged">
    <arg type="s"/><arg type="s"/><arg type="v"/>
  </signal>
</interface></node>"#;
const WM: &str = "org.gnome.desktop.wm.preferences";

#[test]
fn follower() {
    if std::env::var_os(AS_FOLLOWER).is_none() {
        return;
    }
    let mut running = meridian_loop::Loop::new().expect("a loop");
    let told = Rc::new(Cell::new(0));
    let counted = Rc::clone(&told);
    let _following = ButtonLayout::follow(move |layout| {
        println!("layout: start {:?} end {:?}", layout.start, layout.end);
        counted.set(counted.get() + 1);
    });
    while told.get() < 2 {
        running.turn(None).expect("the loop turns");
    }
}

#[test]
fn the_layout_is_read_and_followed_through_the_portal() {
    let session = Session::start();
    let portal = Service::builder(PORTAL)
        .object(PORTAL_PATH, SETTINGS_XML, |_| {
            Ok(Some(("close:".to_variant(),).to_variant()))
        })
        .start(session.session_bus().address());
    let follower = session
        .command(std::env::current_exe().expect("the test binary"))
        .env(AS_FOLLOWER, "1")
        .args([
            "--exact",
            "button_layout::follower",
            "--nocapture",
            "--test-threads",
            "1",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .expect("the follower started");
    wait_until("the layout read", || !portal.calls_to("ReadOne").is_empty());
    let changed = |namespace: &str, key: &str, layout: &str| {
        // Put in the tuple as a variant.
        let value = layout.to_variant();
        portal.emit(
            PORTAL_PATH,
            SETTINGS,
            "SettingChanged",
            Some(&(namespace, key, value).to_variant()),
        );
    };
    changed(WM, "titlebar-font", "Sans Bold 11");
    changed(WM, "button-layout", ":minimize,close");
    let output = follower.wait_with_output().expect("the follower's output");
    assert!(output.status.success());
    let printed = String::from_utf8(output.stdout).expect("text printed");
    // The first shares its line with the test harness's.
    let told: Vec<&str> = printed
        .lines()
        .filter_map(|line| line.split_once("layout: ").map(|(_, told)| told))
        .collect();
    assert_eq!(
        told,
        ["start [Close] end []", "start [] end [Minimize, Close]"]
    );
}
