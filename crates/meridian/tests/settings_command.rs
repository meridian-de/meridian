//! `meridian settings`, the desktop's settings files from a terminal.

use std::process::Command;

use meridian_config::{
    Device, Store,
    groups::{DeviceSettings, DeviceType, Dock, DockVisibility},
};

const MERIDIAN: &str = env!("CARGO_BIN_EXE_meridian");

fn home() -> (tempfile::TempDir, Store) {
    let home = tempfile::tempdir().expect("a home");
    let store = Store::desktop_in(&home.path().join("config"), &home.path().join("state"));
    (home, store)
}

fn settings(home: &tempfile::TempDir, args: &[&str]) -> String {
    let output = Command::new(MERIDIAN)
        .arg("settings")
        .args(args)
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .output()
        .expect("meridian runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("text")
}

fn set_device(store: &Store, device_type: DeviceType) {
    store
        .update(|device: &mut DeviceSettings| device.device_type = device_type)
        .expect("the device type written");
}

#[test]
fn a_key_not_set_reads_as_the_device_s_default() {
    let (home, store) = home();
    set_device(&store, DeviceType::Phone);
    assert_eq!(
        settings(&home, &["get", "dock", "visibility"]),
        "\"dodge\"\n"
    );
}

#[test]
fn diff_tells_only_what_differs_from_the_defaults() {
    let (home, store) = home();
    set_device(&store, DeviceType::Desktop);
    store
        .update(|dock: &mut Dock| dock.icon_size = 64)
        .expect("the dock written");
    assert_eq!(
        settings(&home, &["diff"]),
        "[device]\ndevice-type = \"desktop\"\n\n[dock]\nicon-size = 64\n"
    );
    assert_eq!(settings(&home, &["diff", "dock"]), "icon-size = 64\n");
    assert_eq!(settings(&home, &["diff", "windows"]), "");
}

#[test]
fn diff_measures_against_the_device_s_defaults() {
    let (home, store) = home();
    set_device(&store, DeviceType::Phone);
    (store.clone().on(Device::Phone))
        .update(|dock: &mut Dock| dock.visibility = DockVisibility::Always)
        .expect("the dock written");
    assert_eq!(
        settings(&home, &["diff", "dock"]),
        "visibility = \"always\"\n"
    );
}
