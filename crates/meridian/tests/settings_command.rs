//! `meridian settings`, the desktop's settings files from a terminal.

use std::process::Command;

use meridian_config::{
    Store,
    groups::{DeviceSettings, DeviceType},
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
