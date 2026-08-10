mod support;

use std::collections::BTreeSet;

use meridian::control::Sandbox as Identity;

use support::{
    Session, Solid,
    sandbox::{APP_ID, ENGINE, INSTANCE_ID, Sandbox, globals},
};

/// What a sandboxed client must not get: everything that reaches past its
/// own windows.
const PRIVILEGED: &[&str] = &[
    "wp_security_context_manager_v1",
    "ext_foreign_toplevel_list_v1",
    "zwlr_foreign_toplevel_manager_v1",
];

#[test]
fn a_sandboxed_client_sees_no_privileged_global() {
    let session = Session::start();
    let directory = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::new(session.connect(), &directory.path().join("boxed.sock"));
    let host = globals(session.connect());
    let boxed = globals(sandbox.connect());
    assert!(boxed.is_subset(&host), "{:?}", boxed.difference(&host));
    let kept: BTreeSet<&str> = host.difference(&boxed).map(String::as_str).collect();
    assert_eq!(kept, PRIVILEGED.iter().copied().collect());
    assert!(boxed.contains("xdg_wm_base"));
}

#[test]
fn windows_opened_through_a_context_carry_its_identity() {
    let session = Session::start();
    let directory = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::new(session.connect(), &directory.path().join("boxed.sock"));
    let _plain_client = session.open(Solid::new("plain", 0xFF0000));
    let _boxed_client = Solid::new("boxed", 0x0000FF).run(sandbox.connect());
    let boxed = session.wait_window("boxed");
    let plain = session.wait_window("plain");
    assert_eq!(
        boxed.sandbox,
        Some(Identity {
            engine: Some(ENGINE.to_owned()),
            app_id: Some(APP_ID.to_owned()),
            instance_id: Some(INSTANCE_ID.to_owned()),
        })
    );
    assert_eq!(plain.sandbox, None);
}
