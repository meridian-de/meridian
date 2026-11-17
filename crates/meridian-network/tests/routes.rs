//! The routing table of a network of the test's own, which a user
//! namespace lets it change: no route leads anywhere until one is added.

use std::process::Command;

use meridian_network::{Change, Routes, online};

const INSIDE: &str = "MERIDIAN_NETWORK_INSIDE";

fn ip(arguments: &[&str]) {
    let status = Command::new("ip")
        .args(arguments)
        .status()
        .expect("ip runs");
    assert!(status.success(), "ip {arguments:?}: {status}");
}

#[test]
fn a_default_route_added_is_followed_and_brings_the_network() {
    let output = Command::new("unshare")
        .args(["--user", "--map-root-user", "--net"])
        .arg(std::env::current_exe().expect("the test's own path"))
        .args(["--exact", "in_a_network_of_its_own", "--include-ignored"])
        .env(INSIDE, "1")
        .output()
        .expect("unshare runs");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
}

#[test]
#[ignore = "run in a network of its own by the test above"]
fn in_a_network_of_its_own() {
    assert!(std::env::var_os(INSIDE).is_some(), "not in its own network");
    ip(&["link", "set", "lo", "up"]);
    let mut routes = Routes::follow().expect("the table followed");
    routes.changed().expect("the table read");
    assert!(!online(), "online with no route out");

    ip(&["route", "add", "10.1.0.0/16", "dev", "lo"]);
    let changed = async_io::block_on(routes.next()).expect("a change");
    assert_eq!(
        changed,
        Change {
            routes: true,
            default_added: false
        }
    );
    assert!(!online(), "online with no default route");

    ip(&["route", "add", "default", "dev", "lo"]);
    let changed = async_io::block_on(routes.next()).expect("a change");
    assert!(changed.default_added);
    assert!(online());

    ip(&["route", "del", "default", "dev", "lo"]);
    let changed = async_io::block_on(routes.next()).expect("a change");
    assert!(!changed.default_added);
    assert!(!online());
}
