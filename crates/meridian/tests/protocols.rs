mod support;

use std::collections::BTreeSet;

use meridian::control::Sandbox as Identity;
use wayland_client::protocol::wl_surface::WlSurface;

use support::{
    BLUE, Heard, RED, Session, Solid, handoff,
    sandbox::{APP_ID, ENGINE, INSTANCE_ID, Sandbox, globals},
    solid::Running,
    wait_until,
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

fn surface(client: &Running) -> WlSurface {
    match client
        .heard()
        .wait_for("a window", |heard| matches!(heard, Heard::Opened { .. }))
    {
        Heard::Opened { surface, .. } => surface,
        _ => unreachable!(),
    }
}

fn click(session: &Session, client: &Running, id: meridian::WindowId) -> u32 {
    let window = session.window(id);
    let mark = client.heard().mark();
    session.click(window.x + 60, window.y + 80);
    match client.heard().wait_since(mark, "the click", |heard| {
        matches!(heard, Heard::Pressed { .. })
    }) {
        Heard::Pressed { serial } => serial,
        _ => unreachable!(),
    }
}

fn side_by_side(session: &Session) -> [(Running, meridian::WindowId); 2] {
    let rgb = |[r, g, b]: [u8; 3]| u32::from_be_bytes([0, r, g, b]);
    [("alpha", RED, 60), ("beta", BLUE, 500)].map(|(app_id, color, x)| {
        let (client, window) = session.open_window(Solid::new(app_id, rgb(color)).with_input());
        session.move_window(window.id, x, 100);
        (client, window.id)
    })
}

#[test]
fn an_activation_token_moves_focus() {
    let session = Session::start();
    let [(alpha, alpha_id), (beta, beta_id)] = side_by_side(&session);
    session.settle();
    assert!(session.window(beta_id).focused);

    let serial = click(&session, &beta, beta_id);
    let token = handoff::token(&surface(&beta), serial);
    handoff::activate(&surface(&alpha), &token);
    wait_until(
        || session.window(alpha_id).focused,
        "the token moving the focus",
    );
}

#[test]
fn a_made_up_token_does_nothing() {
    let session = Session::start();
    let [(alpha, alpha_id), (_beta, beta_id)] = side_by_side(&session);
    handoff::activate(&surface(&alpha), "00000000000000000000000000000000");
    session.settle();
    assert!(session.window(beta_id).focused);
    assert!(!session.window(alpha_id).focused);
}

#[test]
fn a_window_cannot_take_the_focus_back_by_itself() {
    let session = Session::start();
    let [(alpha, alpha_id), (_beta, beta_id)] = side_by_side(&session);
    let serial = click(&session, &alpha, alpha_id);
    session.focus(beta_id);
    session.settle();
    let token = handoff::token(&surface(&alpha), serial);
    handoff::activate(&surface(&alpha), &token);
    session.settle();
    assert!(session.window(beta_id).focused);
}

#[test]
fn a_window_belongs_to_another_apps_window_while_it_is_exported() {
    let session = Session::start();
    let [(owner, owner_id), (dialog, dialog_id)] = side_by_side(&session);
    let exported = handoff::export(&surface(&owner));
    let _imported = handoff::import(&exported.handle, &surface(&dialog));
    wait_until(
        || session.window(dialog_id).parent == owner_id.0,
        "the importing window getting its parent",
    );
    drop(exported);
    wait_until(
        || session.window(dialog_id).parent == 0,
        "the parent gone with its export",
    );
}
