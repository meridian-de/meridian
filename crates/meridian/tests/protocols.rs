use crate::support;
use std::{
    collections::BTreeSet,
    io::Write,
    os::{fd::AsFd, unix::net::UnixStream},
};

use meridian::{
    control::{
        Fake, KeyAction, PointerAction, Request, Sandbox as Identity, Switch, TouchAction,
        WorkspaceTarget,
    },
    settings::Animations,
};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols::{
    wp::content_type::v1::client::wp_content_type_v1::Type,
    xdg::shell::client::xdg_toplevel::XdgToplevel,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer, zwlr_layer_surface_v1::Anchor,
};

use meridian_testing::sandbox::{self, APP_ID, ENGINE, INSTANCE_ID, Sandbox, globals};
use support::{
    BACKGROUND, BLUE, Heard, RED, Session, Solid, assert_color, close_to, content,
    dnd::{self, Dragged, ICON},
    handoff,
    heard::{Pointing, Shell, Touching},
    solid::{Layered, Running},
    toplevels::{Dock, Told},
    wait_until,
    workspaces::Pager,
};

/// What a sandboxed client must not get: everything that reaches past its
/// own windows.
const PRIVILEGED: &[&str] = &[
    "wp_security_context_manager_v1",
    "zwlr_layer_shell_v1",
    "ext_foreign_toplevel_list_v1",
    "zwlr_foreign_toplevel_manager_v1",
    "zwlr_output_manager_v1",
    "zwlr_output_power_manager_v1",
    "zwlr_gamma_control_manager_v1",
    "ext_image_copy_capture_manager_v1",
    "ext_output_image_capture_source_manager_v1",
    "ext_foreign_toplevel_image_capture_source_manager_v1",
    "zwlr_screencopy_manager_v1",
    "ext_session_lock_manager_v1",
    "ext_idle_notifier_v1",
    "ext_data_control_manager_v1",
    "zwlr_data_control_manager_v1",
    "zwp_virtual_keyboard_manager_v1",
    "zwp_input_method_manager_v2",
    "zwlr_virtual_pointer_manager_v1",
    "meridian_eis_v1",
    "meridian_shortcuts_v1",
    "meridian_input_capture_v1",
    "ext_workspace_manager_v1",
    "meridian_window_boxes_v1",
    "meridian_window_icons_v1",
    "meridian_frames_v1",
    "meridian_stream_workspaces_v1",
    "meridian_canvas_manager_v1",
    "meridian_hdr_manager_v1",
    "meridian_haptics_v1",
    "meridian_idle_inhibit_v1",
    "zxdg_importer_v2",
];

/// What a sandboxed client gets: what reaches no further than its own
/// windows and the input given them. A global missing from both lists
/// fails the test, so each new one is put in one of them.
const SANDBOXED: &[&str] = &[
    "ext_background_effect_manager_v1",
    "wl_compositor",
    "wl_data_device_manager",
    "wl_output",
    "wl_seat",
    "wl_shm",
    "wl_subcompositor",
    "wp_alpha_modifier_v1",
    "wp_color_representation_manager_v1",
    "wp_color_manager_v1",
    "wp_commit_timing_manager_v1",
    "wp_content_type_manager_v1",
    "wp_cursor_shape_manager_v1",
    "wp_fifo_manager_v1",
    "wp_fractional_scale_manager_v1",
    "wp_linux_drm_syncobj_manager_v1",
    "wp_pointer_warp_v1",
    "wp_presentation",
    "wp_single_pixel_buffer_manager_v1",
    "wp_tearing_control_manager_v1",
    "wp_viewporter",
    "xdg_activation_v1",
    "xdg_system_bell_v1",
    "xdg_toplevel_drag_manager_v1",
    "xdg_toplevel_icon_manager_v1",
    "xdg_toplevel_tag_manager_v1",
    "xdg_wm_base",
    "xdg_wm_dialog_v1",
    "zwp_idle_inhibit_manager_v1",
    "zwp_input_timestamps_manager_v1",
    "zwp_keyboard_shortcuts_inhibit_manager_v1",
    "zwp_linux_dmabuf_v1",
    "zwp_pointer_constraints_v1",
    "zwp_pointer_gestures_v1",
    "zwp_primary_selection_device_manager_v1",
    "zwp_relative_pointer_manager_v1",
    "zwp_tablet_manager_v2",
    "zwp_text_input_manager_v1",
    "zwp_text_input_manager_v3",
    "zxdg_decoration_manager_v1",
    "zxdg_exporter_v2",
    "zxdg_output_manager_v1",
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
    let given: BTreeSet<&str> = boxed.iter().map(String::as_str).collect();
    assert_eq!(given, SANDBOXED.iter().copied().collect());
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

#[test]
fn a_sandboxed_window_goes_by_its_sandbox_s_app_id() {
    let session = Session::start();
    let directory = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::new(session.connect(), &directory.path().join("boxed.sock"));
    let under = format!("{APP_ID}.Viewer");
    let beside = format!("{APP_ID}Fake");
    let _posing = Solid::new("org.meridian.Settings", 0x0000FF).run(sandbox.connect());
    let _under = Solid::new(&under, 0x00FF00).run(sandbox.connect());
    let _beside = Solid::new(&beside, 0x00FFFF).run(sandbox.connect());
    let _plain = session.open(Solid::new("org.meridian.Files", 0xFF0000));
    assert_eq!(session.wait_window("org.meridian.Settings").app_id, APP_ID);
    assert_eq!(session.wait_window(".Viewer").app_id, under);
    assert_eq!(session.wait_window("BoxedFake").app_id, APP_ID);
    assert_eq!(
        session.wait_window("org.meridian.Files").app_id,
        "org.meridian.Files"
    );
}

#[test]
fn a_sandbox_outlives_the_client_that_asked_for_it() {
    let session = Session::start();
    let directory = tempfile::tempdir().unwrap();
    let mut sandbox = Sandbox::new(session.connect(), &directory.path().join("boxed.sock"));
    sandbox.leave();
    session.settle();
    let _boxed_client = Solid::new("boxed", 0x0000FF).run(sandbox.connect());
    assert!(session.wait_window("boxed").sandbox.is_some());
}

#[test]
fn a_sandbox_closed_takes_in_no_more_clients() {
    let session = Session::start();
    let directory = tempfile::tempdir().unwrap();
    let mut sandbox = Sandbox::new(session.connect(), &directory.path().join("boxed.sock"));
    assert!(sandbox.takes_clients());
    sandbox.close();
    wait_until(|| !sandbox.takes_clients(), "the sandbox's socket closed");
}

#[test]
fn a_sandbox_on_no_listening_socket_is_refused_and_the_session_goes_on() {
    let session = Session::start();
    let (ours, theirs) = UnixStream::pair().unwrap();
    let error = sandbox::refused(session.connect(), ours.as_fd()).expect("the context refused");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wp_security_context_manager_v1", 1)
    );
    // Were it listened on, it would be read from now.
    (&theirs).write_all(b"a client").unwrap();
    let (_client, window) = session.open_window(Solid::new("after", 0xFF0000));
    assert_eq!(session.window(window.id).app_id, "after");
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
    let token = handoff::token(&surface(&beta), Some(serial));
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
    let token = handoff::token(&surface(&alpha), Some(serial));
    handoff::activate(&surface(&alpha), &token);
    session.settle();
    assert!(session.window(beta_id).focused);
}

#[test]
fn a_window_quoting_input_sent_to_another_gets_no_focus() {
    let session = Session::start();
    let [(alpha, alpha_id), (beta, beta_id)] = side_by_side(&session);
    let serial = click(&session, &beta, beta_id);
    let token = handoff::token(&surface(&alpha), Some(serial));
    handoff::activate(&surface(&alpha), &token);
    session.settle();
    assert!(session.window(beta_id).focused);
    assert!(session.window(alpha_id).attention);
}

#[test]
fn a_token_for_input_never_sent_moves_no_focus() {
    let session = Session::start();
    let [(alpha, alpha_id), (beta, beta_id)] = side_by_side(&session);
    let serial = click(&session, &beta, beta_id);
    let token = handoff::token(&surface(&beta), Some(serial + 1000));
    handoff::activate(&surface(&alpha), &token);
    session.settle();
    assert!(session.window(beta_id).focused);
    assert!(session.window(alpha_id).attention);
}

#[test]
fn a_token_for_a_click_on_a_bar_brings_a_window_from_another_workspace() {
    let session = Session::start();
    let [(alpha, alpha_id), (_beta, beta_id)] = side_by_side(&session);
    session.request(Request::MoveToWorkspace {
        window: alpha_id,
        workspace: WorkspaceTarget::Number(2),
    });
    session.focus(beta_id);
    let bar = session.open(
        Solid::new("bar", 0x202020)
            .size(0, 30)
            .layered(Layered {
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                zone: 30,
                ..Layered::default()
            })
            .with_input(),
    );
    let bar_surface = surface(&bar);
    session.settle();
    let mark = bar.heard().mark();
    session.click(400, 15);
    let Heard::Pressed { serial } = bar.heard().wait_since(mark, "the click", |heard| {
        matches!(heard, Heard::Pressed { .. })
    }) else {
        unreachable!()
    };
    assert!(session.window(beta_id).focused);
    let token = handoff::token(&bar_surface, Some(serial));
    handoff::activate(&surface(&alpha), &token);
    wait_until(
        || session.window(alpha_id).focused,
        "the token moving the focus",
    );
}

#[test]
fn a_bar_click_token_lets_an_app_without_it_focus_from_another_workspace_or_minimized() {
    let session = Session::start();
    let [(alpha, alpha_id), (beta, beta_id)] = side_by_side(&session);
    session.request(Request::MoveToWorkspace {
        window: alpha_id,
        workspace: WorkspaceTarget::Number(2),
    });
    session.focus(beta_id);
    let bar = session.open(
        Solid::new("bar", 0x202020)
            .size(0, 30)
            .layered(Layered {
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                zone: 30,
                ..Layered::default()
            })
            .with_input(),
    );
    let bar_surface = surface(&bar);
    session.settle();

    let click_bar = || {
        let mark = bar.heard().mark();
        session.click(400, 15);
        let Heard::Pressed { serial } = bar.heard().wait_since(mark, "the click", |heard| {
            matches!(heard, Heard::Pressed { .. })
        }) else {
            unreachable!()
        };
        let _unused = handoff::token(&bar_surface, Some(serial));
    };

    // App on another workspace activates with its own token (no serial).
    click_bar();
    let self_token = handoff::token(&surface(&alpha), None);
    handoff::activate(&surface(&alpha), &self_token);
    wait_until(
        || session.window(alpha_id).focused,
        "alpha focused from another workspace",
    );

    // Grant was consumed: a second self-activation only asks for attention.
    let beta_token = handoff::token(&surface(&beta), None);
    handoff::activate(&surface(&beta), &beta_token);
    session.settle();
    assert!(session.window(alpha_id).focused);
    assert!(session.window(beta_id).attention);

    // Minimized app brought back up after another bar click.
    session.request(Request::Minimize(alpha_id, Switch::On));
    wait_until(|| session.window(alpha_id).minimized, "alpha minimized");
    click_bar();
    let restore_token = handoff::token(&surface(&alpha), None);
    handoff::activate(&surface(&alpha), &restore_token);
    wait_until(
        || !session.window(alpha_id).minimized && session.window(alpha_id).focused,
        "alpha unminimized and focused",
    );
}

#[test]
fn a_click_on_a_bar_typed_past_moves_no_focus() {
    let session = Session::start();
    let [(alpha, alpha_id), (beta, beta_id)] = side_by_side(&session);
    let bar = session.open(
        Solid::new("bar", 0x202020)
            .size(0, 30)
            .layered(Layered {
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                zone: 30,
                ..Layered::default()
            })
            .with_input(),
    );
    let bar_surface = surface(&bar);
    session.settle();
    let mark = bar.heard().mark();
    session.click(400, 15);
    let Heard::Pressed { serial } = bar.heard().wait_since(mark, "the click", |heard| {
        matches!(heard, Heard::Pressed { .. })
    }) else {
        unreachable!()
    };
    let mark = beta.heard().mark();
    session.key("a", KeyAction::Tap);
    beta.heard().wait_since(mark, "the key", |heard| {
        matches!(heard, Heard::Key { pressed: true, .. })
    });
    let token = handoff::token(&bar_surface, Some(serial));
    handoff::activate(&surface(&alpha), &token);
    session.settle();
    assert!(session.window(beta_id).focused);
    assert!(session.window(alpha_id).attention);
}

#[test]
fn a_window_only_pointed_at_gets_no_focus() {
    let session = Session::start();
    let [(alpha, alpha_id), (_beta, beta_id)] = side_by_side(&session);
    session.settle();
    let window = session.window(alpha_id);
    let mark = alpha.heard().mark();
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(window.x + 60),
        y: f64::from(window.y + 80),
    }));
    let Heard::Hovered { serial } =
        alpha
            .heard()
            .wait_since(mark, "the pointer over alpha", |heard| {
                matches!(heard, Heard::Hovered { .. })
            })
    else {
        unreachable!()
    };
    let token = handoff::token(&surface(&alpha), Some(serial));
    handoff::activate(&surface(&alpha), &token);
    session.settle();
    assert!(session.window(beta_id).focused);
    assert!(session.window(alpha_id).attention);
}

#[test]
fn a_window_asking_for_the_focus_by_itself_wants_attention_until_it_has_it() {
    let session = Session::start();
    let mut pager = Pager::new(session.connect());
    let dock = Dock::new(session.connect());
    let [(alpha, alpha_id), (_beta, beta_id)] = side_by_side(&session);
    let wanting = |wanted: bool| {
        move |told: &Told| {
            matches!(told, Told::Attention { app_id, wanted: told }
                if app_id == "alpha" && *told == wanted)
        }
    };
    dock.heard()
        .wait_for("alpha told it is not waiting", wanting(false));
    let serial = click(&session, &alpha, alpha_id);
    session.focus(beta_id);
    session.settle();

    let token = handoff::token(&surface(&alpha), Some(serial));
    let mark = dock.heard().mark();
    handoff::activate(&surface(&alpha), &token);
    session.settle();
    assert!(session.window(beta_id).focused);
    assert!(session.window(alpha_id).attention);
    assert!(pager.workspaces().iter().any(|workspace| workspace.urgent));
    dock.heard().wait_since(mark, "alpha marked", wanting(true));

    let mark = dock.heard().mark();
    session.focus(alpha_id);
    session.settle();
    assert!(!session.window(alpha_id).attention);
    assert!(pager.workspaces().iter().all(|workspace| !workspace.urgent));
    dock.heard()
        .wait_since(mark, "alpha unmarked", wanting(false));
}

#[test]
fn a_window_shows_nothing_in_particular_once_its_content_type_is_destroyed() {
    let session = Session::start();
    let (client, window) = session.open_window(Solid::new("player", 0x00FF00).with_input());
    let marked = content::mark(&surface(&client), Type::Video);
    assert_eq!(session.window(window.id).content, "video");
    marked.destroy();
    assert_eq!(session.window(window.id).content, "none");
}

#[test]
fn a_surface_has_one_content_type_object_at_a_time() {
    let session = Session::start();
    let (client, _window) = session.open_window(Solid::new("player", 0x00FF00).with_input());
    let mut marked = content::mark(&surface(&client), Type::Game);
    let error = marked.again().expect("the second object refused");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wp_content_type_manager_v1", 0)
    );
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

#[test]
fn every_window_attached_to_an_export_is_let_go_of_with_it() {
    let session = Session::start();
    let [(owner, owner_id), (dialog, dialog_id)] = side_by_side(&session);
    let (other, other_window) = session.open_window(Solid::new("other", 0x00FF00).with_input());
    let exported = handoff::export(&surface(&owner));
    let mut imports =
        [&dialog, &other].map(|client| handoff::import(&exported.handle, &surface(client)));
    let parent = |id: meridian::WindowId| session.window(id).parent;
    wait_until(
        || parent(dialog_id) == owner_id.0 && parent(other_window.id) == owner_id.0,
        "both windows getting their parent",
    );
    drop(exported);
    wait_until(
        || parent(dialog_id) == 0 && parent(other_window.id) == 0,
        "both let go of with the export",
    );
    for import in &mut imports {
        assert!(import.told_gone(), "an importer not told");
    }
}

#[test]
fn a_window_closed_lets_go_of_the_windows_attached_to_it() {
    let session = Session::start();
    let [(owner, owner_id), (dialog, dialog_id)] = side_by_side(&session);
    let exported = handoff::export(&surface(&owner));
    let mut imported = handoff::import(&exported.handle, &surface(&dialog));
    wait_until(
        || session.window(dialog_id).parent == owner_id.0,
        "the importing window getting its parent",
    );
    session.request(Request::Close(owner_id));
    wait_until(|| imported.told_gone(), "the importer told");
    assert!(!session.window(dialog_id).modal);
}

#[test]
fn a_window_another_app_attached_blocks_the_window_it_belongs_to() {
    let session = Session::start();
    let [(owner, owner_id), (dialog, dialog_id)] = side_by_side(&session);
    let exported = handoff::export(&surface(&owner));
    let _imported = handoff::import(&exported.handle, &surface(&dialog));
    wait_until(
        || session.window(dialog_id).parent == owner_id.0,
        "the importing window getting its parent",
    );
    session.settle();
    let (owner_window, dialog_window) = (session.window(owner_id), session.window(dialog_id));
    assert!(dialog_window.modal);
    assert_eq!(
        (
            dialog_window.x + dialog_window.width / 2,
            dialog_window.y + dialog_window.height / 2
        ),
        (
            owner_window.x + owner_window.width / 2,
            owner_window.y + owner_window.height / 2
        )
    );
    session.focus(owner_id);
    session.settle();
    assert!(session.window(dialog_id).focused);
    drop(exported);
    wait_until(
        || !session.window(dialog_id).modal,
        "the dialog let go with the export",
    );
}

const BTN_LEFT: u32 = 0x110;

fn pointer(session: &Session, action: PointerAction) {
    session.request(Request::Pointer(action));
}

fn pointer_to(session: &Session, (x, y): (i32, i32)) {
    pointer(
        session,
        PointerAction::MoveTo {
            x: f64::from(x),
            y: f64::from(y),
        },
    );
}

fn center(session: &Session, id: meridian::WindowId) -> (i32, i32) {
    let window = session.window(id);
    (window.x + window.width / 2, window.y + window.height / 2)
}

fn start_drag(
    session: &Session,
    client: &Running,
    id: meridian::WindowId,
    icon: Option<u32>,
) -> support::heard::Listener<Dragged> {
    start_drag_offering(session, client, id, icon, &[])
}

fn start_drag_offering(
    session: &Session,
    client: &Running,
    id: meridian::WindowId,
    icon: Option<u32>,
    also: &[&str],
) -> support::heard::Listener<Dragged> {
    pointer_to(session, center(session, id));
    let mark = client.heard().mark();
    pointer(session, PointerAction::Press(BTN_LEFT));
    let Heard::Pressed { serial } = client.heard().wait_since(mark, "the press", |heard| {
        matches!(heard, Heard::Pressed { .. })
    }) else {
        unreachable!()
    };
    dnd::drag_offering(&surface(client), serial, "meridian-drag", icon, also)
}

#[test]
fn text_dragged_from_one_window_drops_on_another() {
    let session = Session::start();
    let [(source, source_id), (target, target_id)] = side_by_side(&session);
    session.settle();
    let dropped = dnd::accept(&surface(&target));
    let dragging = start_drag(&session, &source, source_id, None);

    let (from, to) = (center(&session, source_id), center(&session, target_id));
    for step in 1..=8 {
        pointer_to(
            &session,
            (
                from.0 + (to.0 - from.0) * step / 8,
                from.1 + (to.1 - from.1) * step / 8,
            ),
        );
    }
    // Let go once the target has said it takes the text, as a person would.
    dropped.wait_for("the drag over the target", |heard| {
        *heard == Dragged::Entered
    });
    session.settle();
    pointer(&session, PointerAction::Release(BTN_LEFT));
    dropped.wait_for("the drop", |heard| {
        *heard == Dragged::Dropped("meridian-drag".to_owned())
    });
    dragging.wait_for("the drag finishing", |heard| *heard == Dragged::Finished);
    // Done with its offer, the target is still connected.
    session.settle();
    assert!(
        session
            .windows()
            .iter()
            .any(|window| window.id == target_id),
        "the target was disconnected"
    );
}

#[test]
fn a_drag_is_over_what_is_under_the_pointer_before_it_moves() {
    let session = Session::start();
    let [(source, source_id), (target, target_id)] = side_by_side(&session);
    session.settle();
    let taking = dnd::accept(&surface(&target));
    // Pressed on one window and held over the other by the time its client
    // starts the drag, which then moves no more.
    pointer_to(&session, center(&session, source_id));
    let mark = source.heard().mark();
    pointer(&session, PointerAction::Press(BTN_LEFT));
    let Heard::Pressed { serial } = source.heard().wait_since(mark, "the press", |heard| {
        matches!(heard, Heard::Pressed { .. })
    }) else {
        unreachable!()
    };
    pointer_to(&session, center(&session, target_id));
    session.settle();
    let dragging = dnd::drag(&surface(&source), serial, "meridian-drag", None);
    taking.wait_for("the drag over the window under the pointer", |heard| {
        *heard == Dragged::Entered
    });
    session.settle();
    pointer(&session, PointerAction::Release(BTN_LEFT));
    taking.wait_for("the drop there", |heard| {
        *heard == Dragged::Dropped("meridian-drag".to_owned())
    });
    dragging.wait_for("the drag finishing", |heard| *heard == Dragged::Finished);
}

#[test]
fn text_dragged_by_a_finger_drops_on_another_window() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let [(source, source_id), (target, target_id)] = side_by_side(&session);
    session.settle();
    let dropped = dnd::accept(&surface(&target));
    let (from, to) = (center(&session, source_id), center(&session, target_id));
    let at = |(x, y): (i32, i32)| (f64::from(x), f64::from(y));
    let mark = source.heard().mark();
    let (x, y) = at(from);
    session.request(Request::Touch(TouchAction::Down { finger: 0, x, y }));
    let Heard::Touched { serial } = source.heard().wait_since(mark, "the finger", |heard| {
        matches!(heard, Heard::Touched { .. })
    }) else {
        unreachable!()
    };
    let dragging = dnd::drag_offering(&surface(&source), serial, "meridian-drag", None, &[]);
    for step in 1..=8 {
        let (x, y) = at((
            from.0 + (to.0 - from.0) * step / 8,
            from.1 + (to.1 - from.1) * step / 8,
        ));
        session.request(Request::Touch(TouchAction::Move { finger: 0, x, y }));
    }
    dropped.wait_for("the drag over the target", |heard| {
        *heard == Dragged::Entered
    });
    session.settle();
    session.request(Request::Touch(TouchAction::Up { finger: 0 }));
    dropped.wait_for("the drop", |heard| {
        *heard == Dragged::Dropped("meridian-drag".to_owned())
    });
    dragging.wait_for("the drag finishing", |heard| *heard == Dragged::Finished);
}

#[test]
fn starting_a_touch_drag_cancels_the_origin_clients_touches() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let [(source, source_id), (target, target_id)] = side_by_side(&session);
    session.settle();
    let dropped = dnd::accept(&surface(&target));
    let (x, y) = center(&session, source_id);
    let (x, y) = (f64::from(x), f64::from(y));
    let mark = source.heard().mark();
    session.request(Request::Touch(TouchAction::Down { finger: 0, x, y }));
    let Heard::Touched { serial } = source
        .heard()
        .wait_since(mark, "the first finger", |heard| {
            matches!(heard, Heard::Touched { .. })
        })
    else {
        unreachable!()
    };
    session.request(Request::Touch(TouchAction::Down {
        finger: 1,
        x: x + 12.0,
        y,
    }));
    source
        .heard()
        .wait_since(mark, "the second finger", |heard| {
            matches!(heard, Heard::Touch(Touching::Down { id: 1, .. }))
        });

    let after_down = source.heard().mark();
    let dragging = dnd::drag(&surface(&source), serial, "meridian-drag", None);
    source
        .heard()
        .wait_since(after_down, "touch cancel on drag start", |heard| {
            *heard == Heard::Touch(Touching::Cancel)
        });

    session.request(Request::Touch(TouchAction::Move {
        finger: 1,
        x: x + 20.0,
        y,
    }));
    session.request(Request::Touch(TouchAction::Up { finger: 1 }));
    let (to_x, to_y) = center(&session, target_id);
    session.request(Request::Touch(TouchAction::Move {
        finger: 0,
        x: f64::from(to_x),
        y: f64::from(to_y),
    }));
    dropped.wait_for("the drag over the target", |heard| {
        *heard == Dragged::Entered
    });
    session.settle();
    session.request(Request::Touch(TouchAction::Up { finger: 0 }));
    dropped.wait_for("the drop", |heard| {
        *heard == Dragged::Dropped("meridian-drag".to_owned())
    });
    dragging.wait_for("the drag finishing", |heard| *heard == Dragged::Finished);
    session.settle();

    let after: Vec<Touching> = source
        .heard()
        .heard()
        .into_iter()
        .skip(after_down)
        .filter_map(|heard| match heard {
            Heard::Touch(touching) => Some(touching),
            _ => None,
        })
        .collect();
    assert_eq!(after, vec![Touching::Cancel]);
}

#[test]
fn text_dragged_from_a_window_drops_on_a_surface_under_the_windows() {
    for layer in [Layer::Bottom, Layer::Background] {
        let session = Session::start();
        let desktop = session.open(Solid::new("desktop", 0x3B4C66).layered(Layered {
            layer,
            anchor: Anchor::all(),
            ..Layered::default()
        }));
        desktop
            .heard()
            .wait_for("the desktop drawn", |heard| *heard == Heard::Drawn);
        let (source, source_window) =
            session.open_window(Solid::new("source", 0xFF0000).with_input());
        session.move_window(source_window.id, 60, 100);
        session.settle();
        let dropped = dnd::accept(&surface(&desktop));
        let dragging = start_drag(&session, &source, source_window.id, None);

        let from = center(&session, source_window.id);
        let to = (from.0 + 350, from.1 + 150);
        for step in 1..=8 {
            pointer_to(
                &session,
                (
                    from.0 + (to.0 - from.0) * step / 8,
                    from.1 + (to.1 - from.1) * step / 8,
                ),
            );
        }
        dropped.wait_for("the drag over the desktop", |heard| {
            *heard == Dragged::Entered
        });
        session.settle();
        pointer(&session, PointerAction::Release(BTN_LEFT));
        dropped.wait_for("the drop", |heard| {
            *heard == Dragged::Dropped("meridian-drag".to_owned())
        });
        dragging.wait_for("the drag finishing", |heard| *heard == Dragged::Finished);
    }
}

const TITLEBAR: i32 = 40;

fn toplevel(client: &Running) -> XdgToplevel {
    match client
        .heard()
        .wait_for("a window", |heard| matches!(heard, Heard::Opened { .. }))
    {
        Heard::Opened {
            shell: Shell::Toplevel(toplevel),
            ..
        } => toplevel,
        _ => unreachable!(),
    }
}

#[test]
fn a_window_carried_by_a_drag_follows_the_pointer_and_stays_where_dropped() {
    let session = Session::start();
    let [(source, source_id), (target, target_id)] = side_by_side(&session);
    session.settle();
    let dropped = dnd::accept(&surface(&target));
    let from = center(&session, source_id);
    pointer_to(&session, from);
    let mark = source.heard().mark();
    pointer(&session, PointerAction::Press(BTN_LEFT));
    let Heard::Pressed { serial } = source.heard().wait_since(mark, "the press", |heard| {
        matches!(heard, Heard::Pressed { .. })
    }) else {
        unreachable!()
    };
    let window = session.window(source_id);
    let offset = (from.0 - window.x, from.1 - window.y - TITLEBAR);
    let dragging = dnd::drag_carrying(
        &surface(&source),
        serial,
        "meridian-drag",
        &toplevel(&source),
        offset,
    );
    let carried_to = |(x, y): (i32, i32)| (x - offset.0, y - offset.1 - TITLEBAR);

    let to = center(&session, target_id);
    for step in 1..=8 {
        let at = (
            from.0 + (to.0 - from.0) * step / 8,
            from.1 + (to.1 - from.1) * step / 8,
        );
        pointer_to(&session, at);
        wait_until(
            || {
                let window = session.window(source_id);
                (window.x, window.y) == carried_to(at)
            },
            "the window under the pointer",
        );
    }
    // Over the carried window, the drag is over the one beneath.
    dropped.wait_for("the drag over the target", |heard| {
        *heard == Dragged::Entered
    });
    session.settle();
    pointer(&session, PointerAction::Release(BTN_LEFT));
    dropped.wait_for("the drop", |heard| {
        *heard == Dragged::Dropped("meridian-drag".to_owned())
    });
    dragging.wait_for("the drag finishing", |heard| *heard == Dragged::Finished);
    pointer_to(&session, (40, 40));
    session.settle();
    let window = session.window(source_id);
    assert_eq!((window.x, window.y), carried_to(to), "moved after the drop");
}

#[test]
fn a_drag_the_desktop_may_take_let_go_over_no_window_is_dropped_there() {
    let session = Session::start();
    let [(source, source_id), _other] = side_by_side(&session);
    session.settle();
    // As apps offer a tab dragged out, to make a window of it.
    let dragging = start_drag_offering(
        &session,
        &source,
        source_id,
        None,
        &["application/x-rootwindow-drop"],
    );
    pointer_to(&session, (480, 620));
    session.settle();
    pointer(&session, PointerAction::Release(BTN_LEFT));
    dragging.wait_for("the drag finishing", |heard| *heard == Dragged::Finished);
}

#[test]
fn the_icon_of_a_drag_follows_the_pointer_until_it_drops() {
    let session = Session::start();
    let [(source, source_id), _other] = side_by_side(&session);
    session.settle();
    let dragging = start_drag(&session, &source, source_id, Some(0x30C060));
    let (x, y) = (300, 500);
    pointer_to(&session, (x, y));
    session.settle();
    let under_icon = (x + ICON / 2, y + ICON / 2);
    assert_color(&session.screenshot(), under_icon, [0x30, 0xC0, 0x60]);

    pointer(&session, PointerAction::Release(BTN_LEFT));
    dragging.wait_for("the drag cancelled", |heard| *heard == Dragged::Cancelled);
    session.settle();
    assert_color(&session.screenshot(), under_icon, BACKGROUND);
}

#[test]
fn a_drag_let_go_over_a_window_that_takes_none_is_cancelled() {
    let session = Session::start();
    let [(source, source_id), (_other, other_id)] = side_by_side(&session);
    session.settle();
    let dragging = start_drag(&session, &source, source_id, None);
    pointer_to(&session, center(&session, other_id));
    session.settle();
    pointer(&session, PointerAction::Release(BTN_LEFT));
    dragging.wait_for("the drag cancelled", |heard| *heard == Dragged::Cancelled);
}

#[test]
fn a_drop_on_a_window_too_old_for_drag_actions_finishes_once_read() {
    let session = Session::start();
    let [(source, source_id), (target, target_id)] = side_by_side(&session);
    session.settle();
    let dropped = dnd::accept_as(&surface(&target), 2);
    let dragging = start_drag(&session, &source, source_id, None);
    pointer_to(&session, center(&session, target_id));
    dropped.wait_for("the drag over the target", |heard| {
        *heard == Dragged::Entered
    });
    session.settle();
    pointer(&session, PointerAction::Release(BTN_LEFT));
    dropped.wait_for("the drop", |heard| {
        *heard == Dragged::Dropped("meridian-drag".to_owned())
    });
    dragging.wait_for("the drag finishing", |heard| *heard == Dragged::Finished);
}

#[test]
fn a_drag_whose_source_is_destroyed_ends() {
    let session = Session::start();
    let rgb = |[r, g, b]: [u8; 3]| u32::from_be_bytes([0, r, g, b]);
    let [(source, source_id), (target, target_id)] =
        [("alpha", RED, 60), ("beta", BLUE, 500)].map(|(app_id, color, x)| {
            let (client, window) =
                session.open_window(Solid::new(app_id, rgb(color)).hearing_pointer());
            session.move_window(window.id, x, 100);
            (client, window.id)
        });
    session.settle();
    let dropped = dnd::accept(&surface(&target));
    pointer_to(&session, center(&session, source_id));
    let mark = source.heard().mark();
    pointer(&session, PointerAction::Press(BTN_LEFT));
    let Heard::Pressed { serial } = source.heard().wait_since(mark, "the press", |heard| {
        matches!(heard, Heard::Pressed { .. })
    }) else {
        unreachable!()
    };
    dnd::drag_and_destroy(&surface(&source), serial);
    session.settle();
    let mark = target.heard().mark();
    pointer_to(&session, center(&session, target_id));
    target
        .heard()
        .wait_since(mark, "the pointer over the other window", |heard| {
            matches!(heard, Heard::Pointer(Pointing::Motion(..)))
        });
    pointer(&session, PointerAction::Release(BTN_LEFT));
    session.settle();
    assert!(
        !dropped.heard().contains(&Dragged::Entered),
        "the drag went on over the other window"
    );
}

#[test]
fn the_icon_of_a_drag_nothing_takes_goes_back_where_it_was_taken_from() {
    const GREEN: [u8; 3] = [0x30, 0xC0, 0x60];
    let session = Session::start();
    let [(source, source_id), _other] = side_by_side(&session);
    session.settle();
    let home = center(&session, source_id);
    let dragging = start_drag(&session, &source, source_id, Some(0x30C060));
    let (x, y) = (300, 500);
    pointer_to(&session, (x, y));
    session.settle();
    session.change_settings(|desktop| {
        desktop.animations = Animations {
            enabled: true,
            speed: 0.1,
            ..Animations::default()
        };
    });

    pointer(&session, PointerAction::Release(BTN_LEFT));
    dragging.wait_for("the drag cancelled", |heard| *heard == Dragged::Cancelled);
    // A little of the way home from where it was let go, further than it is
    // wide.
    let on_its_way = || {
        let shown = session.screenshot();
        (1..=4).any(|step| {
            let at = |here: i32, home: i32| here + ICON / 2 + (home - here) * step / 20;
            close_to(shown.pixel(at(x, home.0), at(y, home.1)), GREEN)
        })
    };
    wait_until(on_its_way, "the icon on its way back");
    session.settle();
    let shown = session.screenshot();
    assert_color(&shown, (x + ICON / 2, y + ICON / 2), BACKGROUND);
    assert_color(&shown, (home.0 + ICON / 2, home.1 + ICON / 2), RED);
}

#[test]
fn the_icon_of_a_drag_thrown_away_fades_where_it_is_let_go() {
    const GREEN: [u8; 3] = [0x30, 0xC0, 0x60];
    let session = Session::start();
    let [(source, source_id), _other] = side_by_side(&session);
    session.settle();
    let dragging = start_drag_offering(
        &session,
        &source,
        source_id,
        Some(0x30C060),
        &[meridian_motion::THROWN_AWAY],
    );
    let (x, y) = (300, 500);
    pointer_to(&session, (x, y));
    session.settle();
    session.change_settings(|desktop| {
        desktop.animations = Animations {
            enabled: true,
            speed: 0.1,
            ..Animations::default()
        };
    });

    pointer(&session, PointerAction::Release(BTN_LEFT));
    dragging.wait_for("the drag cancelled", |heard| *heard == Dragged::Cancelled);
    let middle = || session.screenshot().pixel(x + ICON / 2, y + ICON / 2);
    wait_until(|| !close_to(middle(), GREEN), "the icon fading");
    // Gone from there at once had it set out back.
    let fading = middle();
    assert!(!close_to(fading, BACKGROUND), "{fading:02x?}");
    session.settle();
    assert_eq!(middle(), BACKGROUND);
}

#[test]
fn timed_input_comes_with_its_time_to_the_nanosecond() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let (client, window) = session.open_window(
        Solid::new("stamped", 0x3060C0)
            .with_input()
            .hearing_input_timestamps(),
    );
    session.focus(window.id);
    session.settle();
    let mark = client.heard().mark();
    let (x, y) = (window.x + window.width / 2, window.y + window.height / 2);
    session.click(x, y);
    session.key("a", KeyAction::Press);
    session.key("a", KeyAction::Release);
    let (x, y) = (f64::from(x), f64::from(y));
    session.request(Request::Touch(TouchAction::Down { finger: 0, x, y }));
    session.request(Request::Touch(TouchAction::Move {
        finger: 0,
        x: x + 10.0,
        y,
    }));
    session.request(Request::Touch(TouchAction::Up { finger: 0 }));
    let mut fingers = 0;
    client
        .heard()
        .wait_since(mark, "the finger lifted", |heard| {
            fingers += usize::from(matches!(
                heard,
                Heard::Timed {
                    device: "touch",
                    ..
                }
            ));
            fingers == 3
        });
    let mut stamped = std::collections::HashMap::new();
    let mut timed = std::collections::HashMap::new();
    for heard in client.heard().heard().split_off(mark) {
        match heard {
            Heard::Stamped { device, at } => {
                stamped.insert(device, at);
            }
            Heard::Timed { device, millis } => {
                let at = stamped
                    .remove(device)
                    .unwrap_or_else(|| panic!("a {device} event at {millis} ms came with no time"));
                let at_millis = at.as_millis() as u32;
                assert_eq!(at_millis, millis, "a {device} event at {at:?}");
                *timed.entry(device).or_insert(0) += 1;
            }
            _ => {}
        }
    }
    assert!(
        timed.get("pointer").is_some_and(|&count| count >= 2),
        "{timed:?}"
    );
    assert_eq!(timed.get("keyboard"), Some(&2), "{timed:?}");
    assert_eq!(timed.get("touch"), Some(&3), "{timed:?}");
}

#[test]
fn sandboxed_shortcuts_inhibit_prompts_once_and_remembers_in_permission_store() {
    use meridian_testing::{Bus, Reply, Service, value};
    use zbus::zvariant::OwnedValue;

    const STORE_XML: &str = r#"<node><interface name="org.freedesktop.impl.portal.PermissionStore">
      <method name="Lookup">
        <arg type="s" direction="in"/><arg type="s" direction="in"/>
        <arg type="a{sas}" direction="out"/><arg type="v" direction="out"/>
      </method>
      <method name="SetPermission">
        <arg type="s" direction="in"/><arg type="b" direction="in"/>
        <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
      </method>
    </interface></node>"#;
    const ACCESS_XML: &str = r#"<node><interface name="org.freedesktop.impl.portal.Access">
      <method name="AccessDialog">
        <arg type="o" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
        <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
        <arg type="a{sv}" direction="in"/>
        <arg type="u" direction="out"/><arg type="a{sv}" direction="out"/>
      </method>
    </interface></node>"#;

    let dir = tempfile::tempdir().expect("temp dir");
    let bus = Bus::start(dir.path());
    let stored: std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>> =
        std::sync::Arc::default();
    let stored_ref = std::sync::Arc::clone(&stored);
    let _store = Service::builder("org.freedesktop.impl.portal.PermissionStore")
        .object(
            "/org/freedesktop/impl/portal/PermissionStore",
            STORE_XML,
            move |call| match call.method.as_str() {
                "Lookup" => {
                    let map = stored_ref.lock().expect("store lock").clone();
                    Ok(Reply::with((map, value(""))))
                }
                "SetPermission" => {
                    let (_table, _create, _id, app, perms): (
                        String,
                        bool,
                        String,
                        String,
                        Vec<String>,
                    ) = call.args();
                    stored_ref.lock().expect("store lock").insert(app, perms);
                    Ok(Reply::empty())
                }
                _ => Ok(Reply::empty()),
            },
        )
        .start(bus.address());
    let portal = Service::builder("org.freedesktop.impl.portal.desktop.meridian")
        .object("/org/freedesktop/portal/desktop", ACCESS_XML, |call| {
            if call.method == "AccessDialog" {
                let empty: std::collections::HashMap<String, OwnedValue> =
                    std::collections::HashMap::new();
                Ok(Reply::with((0u32, empty)))
            } else {
                Ok(Reply::empty())
            }
        })
        .start(bus.address());

    let session = Session::configured(|config| {
        config
            .environment
            .push(("DBUS_SESSION_BUS_ADDRESS".into(), bus.address().into()));
    });
    let sandbox = Sandbox::new(session.connect(), &dir.path().join("boxed.sock"));
    let client = Solid::new("boxed-inhibit", 0x0000FF)
        .inhibiting_shortcuts()
        .run(sandbox.connect());
    let window = session.wait_window("org.example.Boxed");
    session.focus(window.id);
    client
        .heard()
        .wait_for("shortcuts inhibit granted after prompt", |heard| {
            *heard == Heard::ShortcutsInhibited(true)
        });
    assert_eq!(portal.calls_to("AccessDialog").len(), 1);
    assert_eq!(
        stored
            .lock()
            .expect("store lock")
            .get(APP_ID)
            .map(Vec::as_slice),
        Some(&["yes".to_owned()][..])
    );
}

#[test]
fn sandboxed_shortcuts_inhibit_denied_in_permission_store_stays_inactive() {
    use meridian_testing::{Bus, Reply, Service, value};

    const STORE_XML: &str = r#"<node><interface name="org.freedesktop.impl.portal.PermissionStore">
      <method name="Lookup">
        <arg type="s" direction="in"/><arg type="s" direction="in"/>
        <arg type="a{sas}" direction="out"/><arg type="v" direction="out"/>
      </method>
    </interface></node>"#;
    const ACCESS_XML: &str = r#"<node><interface name="org.freedesktop.impl.portal.Access">
      <method name="AccessDialog">
        <arg type="o" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
        <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/>
        <arg type="a{sv}" direction="in"/>
        <arg type="u" direction="out"/><arg type="a{sv}" direction="out"/>
      </method>
    </interface></node>"#;

    let dir = tempfile::tempdir().expect("temp dir");
    let bus = Bus::start(dir.path());
    let _store = Service::builder("org.freedesktop.impl.portal.PermissionStore")
        .object(
            "/org/freedesktop/impl/portal/PermissionStore",
            STORE_XML,
            |call| {
                if call.method == "Lookup" {
                    let mut map = std::collections::HashMap::new();
                    map.insert(APP_ID.to_owned(), vec!["no".to_owned()]);
                    Ok(Reply::with((map, value(""))))
                } else {
                    Ok(Reply::empty())
                }
            },
        )
        .start(bus.address());
    let portal = Service::builder("org.freedesktop.impl.portal.desktop.meridian")
        .object("/org/freedesktop/portal/desktop", ACCESS_XML, |_| {
            Ok(Reply::empty())
        })
        .start(bus.address());

    let session = Session::configured(|config| {
        config
            .environment
            .push(("DBUS_SESSION_BUS_ADDRESS".into(), bus.address().into()));
    });
    let sandbox = Sandbox::new(session.connect(), &dir.path().join("boxed.sock"));
    let client = Solid::new("boxed-denied", 0x0000FF)
        .inhibiting_shortcuts()
        .run(sandbox.connect());
    let window = session.wait_window("org.example.Boxed");
    session.focus(window.id);
    std::thread::sleep(std::time::Duration::from_millis(300));
    session.settle();
    assert!(
        !client
            .heard()
            .heard()
            .iter()
            .any(|heard| *heard == Heard::ShortcutsInhibited(true)),
        "denied sandboxed client must not activate shortcuts inhibit"
    );
    assert!(portal.calls_to("AccessDialog").is_empty());
}

struct CancellablePortal {
    dialog_started: std::sync::Arc<std::sync::atomic::AtomicBool>,
    request_closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    connection: zbus::blocking::Connection,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for CancellablePortal {
    fn drop(&mut self) {
        let _ = self.connection.clone().close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn start_cancellable_access_portal(bus_address: &str) -> CancellablePortal {
    use std::{
        collections::HashMap,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
    };
    use zbus::{
        Message,
        blocking::{MessageIterator, connection},
        message::Type as MessageType,
        zvariant::OwnedValue,
    };

    let dialog_started = Arc::new(AtomicBool::new(false));
    let request_closed = Arc::new(AtomicBool::new(false));
    let started_flag = Arc::clone(&dialog_started);
    let closed_flag = Arc::clone(&request_closed);
    let bus_addr = bus_address.to_owned();
    let (ready_tx, ready_rx) = mpsc::channel();
    let thread = std::thread::spawn(move || {
        let conn = connection::Builder::address(bus_addr.as_str())
            .expect("valid bus address")
            .name("org.freedesktop.impl.portal.desktop.meridian")
            .expect("valid portal name")
            .build()
            .expect("connected to test session bus");
        let _ = ready_tx.send(conn.clone());
        let mut pending: Option<Message> = None;
        for message in MessageIterator::from(&conn) {
            let Ok(message) = message else {
                break;
            };
            let header = message.header();
            if header.message_type() != MessageType::MethodCall {
                continue;
            }
            let path = header.path().map(zbus::zvariant::ObjectPath::as_str);
            let member = header.member().map(zbus::names::MemberName::as_str);
            if path == Some("/org/freedesktop/portal/desktop") && member == Some("AccessDialog") {
                pending = Some(message);
                started_flag.store(true, Ordering::Release);
            } else if path
                == Some("/org/freedesktop/portal/desktop/request/meridian/shortcuts_inhibit_1")
                && member == Some("Close")
            {
                closed_flag.store(true, Ordering::Release);
                if let Some(dialog) = pending.take() {
                    let empty: HashMap<String, OwnedValue> = HashMap::new();
                    let reply = Message::method_return(&dialog.header())
                        .expect("dialog reply builder")
                        .build(&(2u32, empty))
                        .expect("dialog reply");
                    let _ = conn.send(&reply);
                }
                let reply = Message::method_return(&header)
                    .expect("close reply builder")
                    .build(&())
                    .expect("close reply");
                let _ = conn.send(&reply);
            }
        }
    });
    let connection = ready_rx.recv().expect("mock portal ready");
    CancellablePortal {
        dialog_started,
        request_closed,
        connection,
        thread: Some(thread),
    }
}

#[test]
fn sandboxed_shortcuts_inhibit_closes_portal_request_on_disconnect() {
    use std::sync::atomic::Ordering;

    use meridian_testing::{Bus, Reply, Service, value, wait_until};

    const STORE_XML: &str = r#"<node><interface name="org.freedesktop.impl.portal.PermissionStore">
      <method name="Lookup">
        <arg type="s" direction="in"/><arg type="s" direction="in"/>
        <arg type="a{sas}" direction="out"/><arg type="v" direction="out"/>
      </method>
    </interface></node>"#;

    let dir = tempfile::tempdir().expect("temp dir");
    let bus = Bus::start(dir.path());
    let _store = Service::builder("org.freedesktop.impl.portal.PermissionStore")
        .object(
            "/org/freedesktop/impl/portal/PermissionStore",
            STORE_XML,
            |call| {
                if call.method == "Lookup" {
                    let map: std::collections::HashMap<String, Vec<String>> =
                        std::collections::HashMap::new();
                    Ok(Reply::with((map, value(""))))
                } else {
                    Ok(Reply::empty())
                }
            },
        )
        .start(bus.address());
    let portal = start_cancellable_access_portal(bus.address());

    let session = Session::configured(|config| {
        config
            .environment
            .push(("DBUS_SESSION_BUS_ADDRESS".into(), bus.address().into()));
    });
    let sandbox = Sandbox::new(session.connect(), &dir.path().join("boxed.sock"));
    let client = Solid::new("boxed-inhibit-close", 0x0000FF)
        .inhibiting_shortcuts()
        .run(sandbox.connect());
    let _window = session.wait_window("org.example.Boxed");
    wait_until("AccessDialog prompt started", || {
        portal.dialog_started.load(Ordering::Acquire)
    });
    drop(client);
    wait_until("orphaned AccessDialog closed via Request.Close", || {
        portal.request_closed.load(Ordering::Acquire)
    });
}

#[test]
fn canvas_manager_input_mode_tracks_touch_and_ignores_v11_clients() {
    use meridian_protocols::canvas::client::meridian_canvas_manager_v1::{
        self, MeridianCanvasManagerV1,
    };
    use wayland_client::{
        Connection, Dispatch, QueueHandle,
        globals::{GlobalListContents, registry_queue_init},
        protocol::wl_registry::WlRegistry,
    };

    #[derive(Default)]
    struct Listener {
        modes: Vec<bool>,
    }

    impl Dispatch<WlRegistry, GlobalListContents> for Listener {
        fn event(
            _: &mut Self,
            _: &WlRegistry,
            _: wayland_client::protocol::wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<MeridianCanvasManagerV1, ()> for Listener {
        fn event(
            state: &mut Self,
            _: &MeridianCanvasManagerV1,
            event: meridian_canvas_manager_v1::Event,
            (): &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let meridian_canvas_manager_v1::Event::InputMode { touch } = event {
                state.modes.push(touch != 0);
            }
        }
    }

    let session = Session::start();
    session.request(Request::Fake(Fake::Touchscreen(true)));

    // Bind v12 while touch mode is active: receives input_mode(1) on connect.
    let conn_v12 = Connection::from_socket(session.connect()).expect("v12 connection");
    let (globals_v12, mut queue_v12) =
        registry_queue_init::<Listener>(&conn_v12).expect("v12 registry");
    let _manager_v12: MeridianCanvasManagerV1 = globals_v12
        .bind(&queue_v12.handle(), 12..=12, ())
        .expect("v12 manager");
    let mut v12 = Listener::default();
    queue_v12.roundtrip(&mut v12).expect("v12 roundtrip");
    assert_eq!(v12.modes, vec![true]);

    // Bind v11: older client receives no input_mode events.
    let conn_v11 = Connection::from_socket(session.connect()).expect("v11 connection");
    let (globals_v11, mut queue_v11) =
        registry_queue_init::<Listener>(&conn_v11).expect("v11 registry");
    let _manager_v11: MeridianCanvasManagerV1 = globals_v11
        .bind(&queue_v11.handle(), 11..=11, ())
        .expect("v11 manager");
    let mut v11 = Listener::default();
    queue_v11.roundtrip(&mut v11).expect("v11 roundtrip");
    assert_eq!(v11.modes, [] as [bool; 0]);

    // Pointer motion switches to pointer mode; touch down switches back.
    session.request(Request::Pointer(PointerAction::MoveTo { x: 40.0, y: 40.0 }));
    queue_v12.roundtrip(&mut v12).expect("v12 after pointer");
    assert_eq!(v12.modes, vec![true, false]);

    session.request(Request::Touch(TouchAction::Down {
        finger: 0,
        x: 50.0,
        y: 50.0,
    }));
    session.request(Request::Touch(TouchAction::Up { finger: 0 }));
    queue_v12.roundtrip(&mut v12).expect("v12 after touch");
    assert_eq!(v12.modes, vec![true, false, true]);

    queue_v11.roundtrip(&mut v11).expect("v11 still silent");
    assert_eq!(v11.modes, [] as [bool; 0]);
}
