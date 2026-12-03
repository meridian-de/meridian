//! A menu, or a surface over the windows keeping the keyboard, holds the
//! desktop while it is open: Super, its shortcuts, the fingers and the hot
//! corner leave the overview and the workspaces as they are.

use crate::support;
use meridian::control::{Fake, KeyAction, PointerAction, Request, Response, TouchAction};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::Layer, zwlr_layer_surface_v1::KeyboardInteractivity,
};

use support::{
    Heard, Session, Solid,
    dnd::{self, Dragged},
    solid::{Layered, Running, relayer},
};

fn overview_open(session: &Session) -> bool {
    match session.request(Request::Overview(None)) {
        Response::Overview { active, .. } => active,
        other => panic!("overview: {other:?}"),
    }
}

fn workspace(session: &Session) -> usize {
    match session.request(Request::Workspaces(None)) {
        Response::Workspaces { active, .. } => active,
        other => panic!("workspaces: {other:?}"),
    }
}

fn pointer(session: &Session, action: PointerAction) {
    session.request(Request::Pointer(action));
}

fn try_everything(session: &Session) -> Vec<&'static str> {
    let mut done = Vec::new();
    let mut check = |what, session: &Session| {
        session.settle();
        if overview_open(session) || workspace(session) != 1 {
            done.push(what);
            session.request(Request::Overview(Some(meridian::control::Switch::Off)));
            session.request(Request::Workspaces(Some(1)));
            session.settle();
        }
    };
    session.key("Super_L", KeyAction::Tap);
    check("Super", session);
    session.chord(&["Super_L", "Page_Down"]);
    check("Super+Page Down", session);
    session.key("Super_L", KeyAction::Press);
    pointer(session, PointerAction::Scroll { dx: 0.0, dy: 1.0 });
    session.key("Super_L", KeyAction::Release);
    check("Super and the wheel", session);
    pointer(session, PointerAction::SwipeBegin { fingers: 3 });
    pointer(session, PointerAction::SwipeBy { dx: 0.0, dy: -20.0 });
    pointer(
        session,
        PointerAction::SwipeBy {
            dx: 0.0,
            dy: -300.0,
        },
    );
    pointer(session, PointerAction::SwipeEnd { cancelled: false });
    check("three fingers", session);
    pointer(session, PointerAction::MoveTo { x: 5.0, y: 5.0 });
    for _ in 0..3 {
        pointer(
            session,
            PointerAction::MoveBy {
                dx: -30.0,
                dy: -30.0,
            },
        );
    }
    pointer(session, PointerAction::MoveBy { dx: 40.0, dy: 40.0 });
    check("the hot corner", session);
    done
}

fn window(session: &Session) -> Running {
    let (client, _) = session.open_window(Solid::new("window", 0xFF0000).size(300, 200));
    session.settle();
    client
}

#[test]
fn a_surface_keeping_the_keyboard_holds_the_desktop_until_it_lets_go() {
    let session = Session::start();
    let _window = window(&session);
    let card = session.open(
        Solid::new("search", 0x3060C0)
            .size(400, 120)
            .layered(Layered {
                layer: Layer::Top,
                keyboard: KeyboardInteractivity::Exclusive,
                ..Layered::default()
            }),
    );
    card.heard()
        .wait_for("the card drawn", |heard| *heard == Heard::Drawn);
    session.settle();
    assert_eq!(try_everything(&session), Vec::<&str>::new());

    relayer(&card, |layer| {
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    });
    session.settle();
    assert_eq!(
        try_everything(&session),
        [
            "Super",
            "Super+Page Down",
            "Super and the wheel",
            "three fingers",
            "the hot corner"
        ]
    );
}

#[test]
fn a_menu_holds_the_desktop_until_it_closes() {
    let session = Session::start();
    let (client, window) =
        session.open_window(Solid::new("app", 0xFF0000).size(300, 200).with_menu());
    session.settle();
    let (x, y) = window.center();
    session.click(x, y);
    client
        .heard()
        .wait_for("the menu", |heard| *heard == Heard::PopupShown);
    assert_eq!(try_everything(&session), Vec::<&str>::new());

    session.click(20, session.size.1 - 20);
    assert_eq!(try_everything(&session).len(), 5);
}

#[test]
fn a_menu_asked_to_hold_for_no_press_is_dismissed_and_holds_nothing() {
    let session = Session::start();
    let (client, window) = session.open_window(
        Solid::new("app", 0xFF0000)
            .size(300, 200)
            .with_forged_menu(),
    );
    session.settle();
    let (x, y) = window.center();
    session.click(x, y);
    client.heard().wait_for("the menu dismissed", |heard| {
        *heard == Heard::PopupDismissed
    });
    assert_eq!(try_everything(&session).len(), 5);
}

#[test]
fn a_click_off_a_menu_only_closes_it() {
    let session = Session::start();
    let (beside, other) =
        session.open_window(Solid::new("beside", 0x00FF00).size(300, 200).with_input());
    session.move_window(other.id, 560, 100);
    let (app, window) = session.open_window(Solid::new("app", 0xFF0000).size(300, 200).with_menu());
    session.move_window(window.id, 100, 100);
    session.settle();
    session.click(250, 250);
    app.heard()
        .wait_for("the menu", |heard| *heard == Heard::PopupShown);
    session.settle();
    let pressed = |client: &Running| {
        client
            .heard()
            .heard()
            .iter()
            .any(|heard| matches!(heard, Heard::Pressed { .. }))
    };
    let (x, y) = session.window(other.id).center();
    session.click(x, y);
    session.settle();
    assert!(!pressed(&beside), "the click went on to the window beside");
    assert!(session.window(window.id).focused);

    // With the menu gone, the next click is the window's.
    session.click(x, y);
    beside
        .heard()
        .wait_for("the click", |heard| matches!(heard, Heard::Pressed { .. }));
}

fn surface(client: &Running) -> WlSurface {
    match client
        .heard()
        .wait_for("the window", |heard| matches!(heard, Heard::Opened { .. }))
    {
        Heard::Opened { surface, .. } => surface,
        _ => unreachable!(),
    }
}

#[test]
fn starting_a_touch_drag_dismisses_open_menus() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let (client, window) =
        session.open_window(Solid::new("app", 0xFF0000).size(300, 200).with_menu());
    session.move_window(window.id, 100, 100);
    session.settle();
    let (x, y) = session.window(window.id).center();
    session.click(x, y);
    client
        .heard()
        .wait_for("the menu", |heard| *heard == Heard::PopupShown);
    let mark = client.heard().mark();
    session.request(Request::Touch(TouchAction::Down {
        finger: 1,
        x: f64::from(x),
        y: f64::from(y),
    }));
    let Heard::Touched { serial } = client.heard().wait_since(mark, "the touch down", |heard| {
        matches!(heard, Heard::Touched { .. })
    }) else {
        unreachable!()
    };
    let dragging = dnd::drag(&surface(&client), serial, "carried", None);
    client
        .heard()
        .wait_since(mark, "the menu dismissed on drag", |heard| {
            *heard == Heard::PopupDismissed
        });
    session.request(Request::Touch(TouchAction::Move {
        finger: 1,
        x: 20.0,
        y: 20.0,
    }));
    session.request(Request::Touch(TouchAction::Up { finger: 1 }));
    dragging.wait_for("the drag cancelled", |heard| *heard == Dragged::Cancelled);
    session.settle();
    assert_eq!(try_everything(&session).len(), 5);
}

#[test]
fn a_menu_grab_is_dismissed_while_a_touch_drag_is_active() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Touchscreen(true)));
    let (client, window) =
        session.open_window(Solid::new("app", 0xFF0000).size(300, 200).with_menu());
    session.move_window(window.id, 100, 100);
    session.settle();
    let (x, y) = session.window(window.id).center();
    let mark = client.heard().mark();
    session.request(Request::Touch(TouchAction::Down {
        finger: 1,
        x: f64::from(x),
        y: f64::from(y),
    }));
    let Heard::Touched { serial } = client.heard().wait_since(mark, "the touch down", |heard| {
        matches!(heard, Heard::Touched { .. })
    }) else {
        unreachable!()
    };
    let dragging = dnd::drag(&surface(&client), serial, "carried", None);
    session.settle();

    let popup_mark = client.heard().mark();
    session.click(x, y);
    client
        .heard()
        .wait_since(popup_mark, "menu rejected during touch drag", |heard| {
            *heard == Heard::PopupDismissed
        });

    session.request(Request::Touch(TouchAction::Move {
        finger: 1,
        x: 20.0,
        y: 20.0,
    }));
    session.request(Request::Touch(TouchAction::Up { finger: 1 }));
    dragging.wait_for("the drag cancelled", |heard| *heard == Dragged::Cancelled);
    session.settle();
    assert_eq!(try_everything(&session).len(), 5);
}
