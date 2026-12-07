use crate::support;
use meridian::{
    control::{KeyAction, PointerAction, Request, Response, Switch, WindowInfo},
    settings::{ButtonLayout, WindowButton},
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor;

use support::{
    BACKGROUND, BLUE, Session, Solid, assert_color, close_to, frame,
    heard::{Heard, Pointing},
    solid::{Layered, Running},
};

const TITLEBAR: i32 = 40;

fn open(session: &Session, solid: Solid) -> (Running, WindowInfo) {
    let (client, window) = session.open_window(solid);
    session.move_window(window.id, 200, 150);
    session.settle();
    (client, session.window(window.id))
}

fn red(app_id: &str) -> Solid {
    Solid::new(app_id, 0xFF0000).size(300, 200)
}

#[test]
fn dragging_the_titlebar_moves_the_window() {
    let session = Session::start();
    let (_client, window) = open(&session, red("solid"));
    let (x, y, width, height) = frame(&window);
    session.drag((x + 100, y + 20), (x + 220, y + 80));
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (x + 120, y + 60, width, height)
    );
}

#[test]
fn a_window_goes_past_the_top_as_past_the_other_edges() {
    let session = Session::start();
    let _bar = session.open(Solid::new("bar", 0x202020).size(200, 32).layered(Layered {
        anchor: Anchor::Top | Anchor::Left | Anchor::Right,
        zone: 32,
        ..Layered::default()
    }));
    session.settle();
    let (_client, window) = open(&session, red("solid"));
    let (x, y, width, height) = frame(&window);
    session.drag((x + 100, y + 20), (x + 100, 12));
    session.settle();
    assert_eq!(frame(&session.window(window.id)), (x, -8, width, height));
    super_drag(&session, BTN_LEFT, (x + 150, 100), (x + 150, 40));
    assert_eq!(frame(&session.window(window.id)), (x, -68, width, height));
}

#[test]
fn dragging_inside_the_content_leaves_the_window_where_it_is() {
    let session = Session::start();
    let (_client, window) = open(&session, red("solid"));
    let (x, y, _, _) = frame(&window);
    session.drag((x + 100, y + 120), (x + 300, y + 300));
    session.settle();
    assert_eq!(frame(&session.window(window.id)), frame(&window));
}

#[test]
fn dragging_the_bottom_right_corner_resizes() {
    let session = Session::start();
    let (_client, window) = open(&session, red("solid"));
    let (x, y, width, height) = frame(&window);
    session.drag(
        (x + width + 3, y + height + 3),
        (x + width + 63, y + height + 43),
    );
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (x, y, width + 60, height + 40)
    );
}

#[test]
fn dragging_from_inside_a_rounded_corner_resizes() {
    let session = Session::start();
    let (_client, window) = open(&session, red("solid"));
    let (x, y, width, height) = frame(&window);
    // Within the frame, where its rounded corner shows what is behind.
    session.drag(
        (x + width - 2, y + height - 2),
        (x + width + 58, y + height + 38),
    );
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (x, y, width + 60, height + 40)
    );
}

#[test]
fn what_a_rounded_corner_cuts_away_is_not_the_window_s_to_hear() {
    let session = Session::start();
    let (client, window) = open(&session, red("solid").hearing_pointer());
    let (x, y, width, height) = frame(&window);
    let to = |x: i32, y: i32| {
        session.request(Request::Pointer(PointerAction::MoveTo {
            x: f64::from(x),
            y: f64::from(y),
        }));
        session.settle();
    };
    to(x + width - 30, y + height - 30);
    let mark = client.heard().mark();
    to(x + width - 2, y + height - 2);
    let heard = client.heard().heard().split_off(mark);
    assert!(
        !heard
            .iter()
            .any(|heard| matches!(heard, Heard::Pointer(Pointing::Motion(..)))),
        "{heard:?}"
    );
}

#[test]
fn dragging_an_edge_of_a_modal_dialog_resizes_it_about_its_middle() {
    let session = Session::start();
    let (_client, window) = open(&session, red("solid").modal());
    let (x, y, width, height) = frame(&window);
    session.drag(
        (x + width + 3, y + height / 2),
        (x + width + 63, y + height / 2),
    );
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (x - 60, y, width + 120, height)
    );
    let (x, y, width, height) = frame(&session.window(window.id));
    session.drag((x - 3, y - 3), (x + 17, y + 27));
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (x + 20, y + 30, width - 40, height - 60)
    );
}

#[test]
fn dragging_the_top_left_corner_keeps_the_opposite_edges() {
    let session = Session::start();
    let (_client, window) = open(&session, red("solid"));
    let (x, y, width, height) = frame(&window);
    session.drag((x - 3, y - 3), (x - 83, y - 43));
    session.settle();
    assert_eq!(
        frame(&session.window(window.id)),
        (x - 80, y - 40, width + 80, height + 40)
    );
}

#[test]
fn the_edges_of_a_maximized_window_do_not_resize() {
    let session = Session::maximizing();
    let (_client, window) = open(&session, red("solid"));
    session.maximize(window.id, Switch::On);
    session.settle();
    let (width, height) = session.size;
    session.drag((width - 1, height / 2), (width - 200, height / 2));
    session.settle();
    assert_eq!(frame(&session.window(window.id)), (0, 0, width, height));
}

#[test]
fn an_edge_over_another_window_belongs_to_the_window_on_top() {
    let session = Session::start();
    let (_lower_client, lower) = open(&session, Solid::new("lower", 0x0000FF).size(300, 200));
    session.move_window(lower.id, 100, 100);
    let (_upper_client, upper) = open(&session, red("upper"));
    session.move_window(upper.id, 300, 200);
    session.settle();
    let (lower, upper) = (session.window(lower.id), session.window(upper.id));
    let (x, y, width, height) = frame(&upper);
    // Just left of the upper window, over the lower one's content.
    session.drag((x - 3, y + 100), (x - 53, y + 100));
    session.settle();
    assert_eq!(
        frame(&session.window(upper.id)),
        (x - 50, y, width + 50, height)
    );
    assert_eq!(frame(&session.window(lower.id)), frame(&lower));
}

#[test]
fn a_window_is_not_shrunk_below_the_size_it_allows() {
    let session = Session::start();
    let (_client, window) = open(&session, red("solid").size(400, 300).min_size(360, 200));
    let (x, y, width, height) = frame(&window);
    session.drag((x + width + 3, y + height + 3), (x - 400, y - 300));
    session.settle();
    let after = session.window(window.id);
    assert_eq!((after.x, after.y), (x, y));
    assert_eq!((after.width, after.height), (360, 200 + TITLEBAR));
}

#[test]
fn clicking_a_window_raises_and_focuses_it() {
    let session = Session::start();
    let (_lower_client, lower) = open(&session, Solid::new("lower", 0x0000FF).size(300, 200));
    let (_upper_client, upper) = open(&session, red("upper"));
    session.move_window(upper.id, 260, 210);
    session.settle();
    let upper = session.window(upper.id);
    assert!(upper.focused);
    // The lower window's top left shows past the upper one.
    session.click(lower.x + 20, lower.y + 60);
    session.settle();
    assert!(session.window(lower.id).focused);
    assert_color(&session.screenshot(), (upper.x + 20, upper.y + 100), BLUE);
}

#[test]
fn a_double_click_on_the_titlebar_maximizes_and_restores() {
    let session = Session::maximizing();
    let (_client, window) = open(&session, red("solid"));
    let (x, y, _, _) = frame(&window);
    session.click(x + 100, y + 20);
    session.click(x + 100, y + 20);
    session.settle();
    assert!(session.window(window.id).maximized);
    session.click(100, 20);
    session.click(100, 20);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), frame(&window));
}

#[test]
fn a_drag_is_not_the_first_click_of_a_double_click() {
    let session = Session::start();
    let (_client, window) = open(&session, red("solid"));
    let (x, y, width, height) = frame(&window);
    session.drag((x + 100, y + 20), (x + 150, y + 60));
    session.click(x + 150, y + 60);
    session.settle();
    let dragged = session.window(window.id);
    assert!(!dragged.maximized);
    assert_eq!(frame(&dragged), (x + 50, y + 40, width, height));
}

#[test]
fn dragging_a_maximized_window_brings_it_back_under_the_pointer() {
    let session = Session::maximizing();
    let (_client, window) = open(&session, red("solid"));
    session.maximize(window.id, Switch::On);
    session.settle();
    session.drag((480, 20), (480, 300));
    session.settle();
    let dragged = session.window(window.id);
    assert!(!dragged.maximized);
    assert_eq!(
        (dragged.width, dragged.height),
        (window.width, window.height)
    );
    // Held where it was grabbed: halfway along, 20 pixels down.
    assert_eq!((dragged.x, dragged.y), (480 - window.width / 2, 280));
}

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

fn super_drag(session: &Session, button: u32, (x, y): (i32, i32), (to_x, to_y): (i32, i32)) {
    let to = |x: i32, y: i32| {
        Request::Pointer(PointerAction::MoveTo {
            x: f64::from(x),
            y: f64::from(y),
        })
    };
    session.key("Super_L", KeyAction::Press);
    session.request(to(x, y));
    session.request(Request::Pointer(PointerAction::Press(button)));
    session.request(to(i32::midpoint(x, to_x), i32::midpoint(y, to_y)));
    session.request(to(to_x, to_y));
    session.request(Request::Pointer(PointerAction::Release(button)));
    session.key("Super_L", KeyAction::Release);
    session.settle();
}

#[test]
fn super_and_the_left_button_move_a_window_by_its_content() {
    let session = Session::start();
    let (_client, window) = open(&session, red("solid"));
    let (x, y, width, height) = frame(&window);
    super_drag(&session, BTN_LEFT, (x + 150, y + 120), (x + 250, y + 170));
    assert_eq!(
        frame(&session.window(window.id)),
        (x + 100, y + 50, width, height)
    );
}

#[test]
fn a_fullscreen_window_stays_where_it_is_dragged_from() {
    let session = Session::start();
    let (_client, window) = open(&session, red("solid"));
    session.fullscreen(window.id, Switch::On);
    session.settle();
    let fullscreen = frame(&session.window(window.id));
    super_drag(&session, BTN_LEFT, (480, 300), (100, 500));
    assert_eq!(frame(&session.window(window.id)), fullscreen);
}

#[test]
fn super_and_the_right_button_resize_from_the_nearest_corner() {
    let session = Session::start();
    let (_client, window) = open(&session, red("solid"));
    let (x, y, width, height) = frame(&window);
    super_drag(&session, BTN_MIDDLE, (x + 250, y + 200), (x + 300, y + 230));
    assert_eq!(frame(&session.window(window.id)), (x, y, width, height));
    super_drag(&session, BTN_RIGHT, (x + 250, y + 200), (x + 300, y + 230));
    assert_eq!(
        frame(&session.window(window.id)),
        (x, y, width + 50, height + 30)
    );
}

#[test]
fn super_and_the_middle_button_resize_when_the_right_one_is_left_to_windows() {
    let session = Session::start();
    session.change_settings(|desktop| desktop.behaviour.resize_with_right_button = false);
    let (_client, window) = open(&session, red("solid"));
    let (x, y, width, height) = frame(&window);
    super_drag(&session, BTN_RIGHT, (x + 50, y + 60), (x + 10, y + 30));
    assert_eq!(frame(&session.window(window.id)), (x, y, width, height));
    super_drag(&session, BTN_MIDDLE, (x + 50, y + 60), (x + 10, y + 30));
    assert_eq!(
        frame(&session.window(window.id)),
        (x - 40, y - 30, width + 40, height + 30)
    );
}

#[test]
fn a_maximized_window_dragged_off_shrinks_under_the_pointer() {
    let session = Session::configured(|config| {
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.25;
    });
    let (_client, window) = open(&session, red("solid"));
    session.maximize(window.id, Switch::On);
    session.settle();
    session.drag((480, 20), (480, 300));
    // Still shrinking, it hangs from the pointer 20 pixels into its
    // titlebar, as it will at rest: nothing of it shows well above.
    let image = session.screenshot();
    assert!(
        close_to(image.pixel(480, 230), BACKGROUND),
        "{:02x?} above the window",
        image.pixel(480, 230)
    );
    assert!(!close_to(image.pixel(480, 290), BACKGROUND));
}

fn button_slot(window: &WindowInfo, slot: i32) -> (i32, i32) {
    (window.x + 18 + 7 + slot * 23, window.y + TITLEBAR / 2)
}

fn with_buttons_on_the_left() -> (Session, Running, WindowInfo) {
    let session = Session::configured(|config| {
        config.desktop.look.buttons = ButtonLayout {
            left: vec![
                WindowButton::Close,
                WindowButton::Minimize,
                WindowButton::Maximize,
            ],
            right: Vec::new(),
        };
    });
    let (client, window) = session.open_window(red("solid"));
    (session, client, window)
}

#[test]
fn the_close_button_closes() {
    let (session, _client, window) = with_buttons_on_the_left();
    let (x, y) = button_slot(&window, 0);
    session.click(x, y);
    session.wait_count(0);
}

#[test]
fn the_minimize_button_minimizes() {
    let (session, _client, window) = with_buttons_on_the_left();
    let (x, y) = button_slot(&window, 1);
    session.click(x, y);
    session.settle();
    assert!(session.window(window.id).minimized);
}

#[test]
fn the_maximize_button_maximizes_and_restores() {
    let (session, _client, window) = with_buttons_on_the_left();
    session.change_settings(|desktop| desktop.behaviour.edge_tiling = false);
    let (x, y) = button_slot(&window, 2);
    session.click(x, y);
    session.settle();
    let maximized = session.window(window.id);
    assert!(maximized.maximized);
    // Maximized, the frame starts at the output's corner.
    let (x, y) = button_slot(&maximized, 2);
    session.click(x, y);
    session.settle();
    assert!(!session.window(window.id).maximized);
}

#[test]
fn a_layer_mapped_under_a_still_pointer_takes_its_next_press() {
    let session = Session::start();
    let (window_client, window) = open(&session, red("solid"));
    let (x, y, _, _) = frame(&window);
    let under = (x + 150, y + 120);
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(under.0),
        y: f64::from(under.1),
    }));
    session.settle();
    let layer = session.open(
        Solid::new("cover", 0x0000FF)
            .size(800, 600)
            .layered(Layered {
                anchor: Anchor::Top | Anchor::Left,
                ..Layered::default()
            }),
    );
    session.settle();
    let mark = window_client.heard().mark();
    session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    session.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
    layer.heard().wait_for("the press on the layer", |heard| {
        matches!(heard, Heard::Pressed { .. })
    });
    session.settle();
    assert!(
        !window_client
            .heard()
            .heard()
            .iter()
            .skip(mark)
            .any(|heard| matches!(heard, Heard::Pressed { .. })),
        "the window under the layer was pressed"
    );
}

#[test]
fn right_clicking_what_a_titlebar_s_corner_cuts_away_reaches_the_window_behind() {
    let session = Session::start();
    let (_lower_client, lower) = open(&session, Solid::new("lower", 0x0000FF).size(300, 200));
    let (_upper_client, upper) = open(&session, red("upper"));
    session.move_window(upper.id, 250, 210);
    session.settle();
    let upper = session.window(upper.id);
    assert!(upper.focused);
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(upper.x + 1),
        y: f64::from(upper.y + 1),
    }));
    session.request(Request::Pointer(PointerAction::Press(BTN_RIGHT)));
    session.request(Request::Pointer(PointerAction::Release(BTN_RIGHT)));
    session.settle();
    assert!(session.window(lower.id).focused);
}

#[test]
fn rapid_resize_motions_coalesce_configures_per_frame() {
    let session = Session::start();
    let (client, window) = open(&session, red("solid").hearing_pointer());
    let (x, y, width, height) = frame(&window);
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(x + width + 3),
        y: f64::from(y + height + 3),
    }));
    session.request(Request::Pointer(PointerAction::Press(BTN_LEFT)));
    session.settle();
    let mark = client.heard().mark();
    for step in 1..=12 {
        session.request(Request::Pointer(PointerAction::MoveTo {
            x: f64::from(x + width + 3 + step * 5),
            y: f64::from(y + height + 3 + step * 5),
        }));
    }
    let expected = (width + 60, height + 60 - TITLEBAR);
    client
        .heard()
        .wait_for("the final resize configure", |heard| {
            *heard == Heard::Configured(expected.0, expected.1)
        });
    let during_drag = client
        .heard()
        .heard()
        .iter()
        .skip(mark)
        .filter(|heard| matches!(heard, Heard::Configured(..)))
        .count();
    session.request(Request::Pointer(PointerAction::Release(BTN_LEFT)));
    session.settle();
    assert!(
        during_drag <= 2,
        "expected coalesced resize configures, got {during_drag} for 12 rapid motions"
    );
    assert_eq!(
        frame(&session.window(window.id)),
        (x, y, width + 60, height + 60)
    );
}

#[test]
fn relative_motion_survives_zero_outputs() {
    let session = Session::start();
    let name = session.outputs()[0].name.clone();
    session.request(Request::Unplug(name));
    session.settle();
    assert!(session.outputs().is_empty());

    session.request(Request::Pointer(PointerAction::MoveBy {
        dx: 10.0,
        dy: 5.0,
    }));
    let mut devices = support::virtual_input::Devices::new(session.connect());
    devices.move_by(-4.0, 8.0);
    session.settle();

    let Response::Output(plugged) = session.request(Request::Plug {
        name: None,
        mode: None,
    }) else {
        panic!("no output plugged in");
    };
    assert_eq!(session.outputs().len(), 1);
    assert_eq!(session.outputs()[0].name, plugged.name);
}
