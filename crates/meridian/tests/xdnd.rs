//! Drags between X11 and Wayland apps, over XDND on the X11 side.

use crate::support;
use meridian::control::{PointerAction, Request};
use support::{
    BLUE, BTN_LEFT, Heard, RED, Session, Solid,
    dnd::{self, Dragged},
    solid::Running,
    wait_until,
    xdnd::{self, Xdnd},
};
use wayland_client::protocol::wl_surface::WlSurface;

fn x11_session() -> (Session, tempfile::TempDir) {
    let runtime = tempfile::tempdir().expect("a runtime directory");
    let session = Session::configured(|config| {
        config.x11 = true;
        config
            .environment
            .push(("XDG_RUNTIME_DIR".into(), runtime.path().into()));
    });
    (session, runtime)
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

fn drag_along(session: &Session, from: (i32, i32), to: (i32, i32)) {
    for step in 1..=8 {
        pointer_to(
            session,
            (
                from.0 + (to.0 - from.0) * step / 8,
                from.1 + (to.1 - from.1) * step / 8,
            ),
        );
    }
}

fn x11_window(session: &Session, title: &str, x: i32) -> meridian::WindowId {
    let mut id = None;
    wait_until(
        || {
            id = session
                .windows()
                .into_iter()
                .find(|window| window.title == title)
                .map(|window| window.id);
            id.is_some()
        },
        "the X11 window",
    );
    let id = id.expect("the X11 window");
    session.move_window(id, x, 100);
    id
}

fn wayland_window(
    session: &Session,
    app_id: &str,
    color: [u8; 3],
    x: i32,
) -> (Running, meridian::WindowId) {
    let rgb = |[r, g, b]: [u8; 3]| u32::from_be_bytes([0, r, g, b]);
    let (client, window) = session.open_window(Solid::new(app_id, rgb(color)).with_input());
    session.move_window(window.id, x, 100);
    (client, window.id)
}

#[test]
fn text_dragged_from_a_wayland_window_drops_on_an_x11_window() {
    let (session, _runtime) = x11_session();
    let target = xdnd::target(&session, "x11 target");
    let target_id = x11_window(&session, "x11 target", 500);
    let (source, source_id) = wayland_window(&session, "alpha", RED, 60);
    session.settle();

    let from = center(&session, source_id);
    pointer_to(&session, from);
    let mark = source.heard().mark();
    pointer(&session, PointerAction::Press(BTN_LEFT));
    let Heard::Pressed { serial } = source.heard().wait_since(mark, "the press", |heard| {
        matches!(heard, Heard::Pressed { .. })
    }) else {
        unreachable!()
    };
    let dragging = dnd::drag(&surface(&source), serial, "meridian-drag", None);
    drag_along(&session, from, center(&session, target_id));
    target.wait_for("the drag over the X11 window", |heard| {
        matches!(heard, Xdnd::Entered(_))
    });
    session.settle();
    pointer(&session, PointerAction::Release(BTN_LEFT));
    target.wait_for("the drop", |heard| {
        *heard == Xdnd::Dropped("meridian-drag".to_owned())
    });
    dragging.wait_for("the drag finishing", |heard| *heard == Dragged::Finished);
}

fn drag_from_x11_to_wayland(actions_first: bool) {
    let (session, _runtime) = x11_session();
    let source = xdnd::source(&session, "x11 source", "dragged from X11");
    let source_id = x11_window(&session, "x11 source", 60);
    let (target, target_id) = wayland_window(&session, "beta", BLUE, 500);
    session.settle();
    let target_surface = surface(&target);
    let dropped = if actions_first {
        dnd::accept_actions_first(&target_surface)
    } else {
        dnd::accept(&target_surface)
    };

    let from = center(&session, source_id);
    pointer_to(&session, from);
    pointer(&session, PointerAction::Press(BTN_LEFT));
    source.wait_for("the drag begun", |heard| *heard == Xdnd::Dragging);
    session.settle();
    let to = center(&session, target_id);
    drag_along(&session, from, to);
    dropped.wait_for("the drag over the Wayland window", |heard| {
        *heard == Dragged::Entered
    });
    // Moving on over it, the source hears the window takes the drag.
    for step in 1..=4 {
        pointer_to(&session, (to.0 + step, to.1));
        session.settle();
    }
    source.wait_for("the drag taken", |heard| *heard == Xdnd::Accepted);
    pointer(&session, PointerAction::Release(BTN_LEFT));
    dropped.wait_for("the drop", |heard| {
        *heard == Dragged::Dropped("dragged from X11".to_owned())
    });
    source.wait_for("the drop done with", |heard| {
        *heard == Xdnd::Finished { accepted: true }
    });
}

#[test]
fn text_dragged_from_an_x11_window_drops_on_a_wayland_window() {
    drag_from_x11_to_wayland(false);
}

#[test]
fn text_dragged_from_an_x11_window_drops_when_actions_precede_accept() {
    drag_from_x11_to_wayland(true);
}
