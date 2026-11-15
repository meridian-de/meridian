use crate::support;
use meridian::{
    control::{Request, Switch, WindowInfo},
    settings::Animations,
};

use support::{BACKGROUND, Decorations, RED, Session, Solid, close_to, solid::Running};

const DIM: f64 = 0.7;

fn dimmed(color: [u8; 3], under: [u8; 3]) -> bool {
    color
        .iter()
        .zip(under)
        .all(|(&color, under)| color.abs_diff((f64::from(under) * DIM).round() as u8) <= 8)
}

fn undimmed_background(color: [u8; 3]) -> bool {
    color
        .iter()
        .all(|&channel| f64::from(channel) >= f64::from(BACKGROUND[0]) * 0.9)
}

fn open(session: &Session, decorations: Decorations) -> (Running, WindowInfo, WindowInfo) {
    let client = session.open(
        Solid::new("solid", 0xFF0000)
            .size(400, 300)
            .decorations(decorations)
            .with_modal_child(),
    );
    session.wait_count(2);
    session.settle();
    let windows = session.windows();
    let parent = windows.iter().find(|window| window.parent == 0).cloned();
    let dialog = windows.iter().find(|window| window.parent != 0).cloned();
    (
        client,
        parent.expect("the parent"),
        dialog.expect("the dialog"),
    )
}

fn left_edge(parent: &WindowInfo) -> (i32, i32) {
    (parent.x + 20, parent.y + parent.height / 2)
}

fn corners(session: &Session, parent: &WindowInfo) -> Vec<[u8; 3]> {
    let image = session.screenshot();
    let (width, height) = (parent.width, parent.height);
    [
        (1, 1),
        (width - 2, 1),
        (1, height - 2),
        (width - 2, height - 2),
    ]
    .into_iter()
    .map(|(dx, dy)| image.pixel(parent.x + dx, parent.y + dy))
    .collect()
}

#[test]
fn the_dialog_takes_focus_meant_for_its_parent() {
    let session = Session::start();
    let (_client, parent, dialog) = open(&session, Decorations::Server);
    assert!(dialog.modal);
    assert_eq!(dialog.parent, parent.id.0);
    session.focus(parent.id);
    session.settle();
    assert!(session.window(dialog.id).focused);
}

#[test]
fn clicking_the_parent_focuses_the_dialog() {
    let session = Session::start();
    let (_client, parent, dialog) = open(&session, Decorations::Server);
    let (x, y) = left_edge(&parent);
    session.click(x, y);
    session.settle();
    assert!(session.window(dialog.id).focused);
    assert!(!session.window(parent.id).focused);
}

#[test]
fn the_parent_is_dimmed_until_the_dialog_closes() {
    let session = Session::start();
    let (_client, parent, dialog) = open(&session, Decorations::Server);
    let (x, y) = left_edge(&parent);
    let color = session.screenshot().pixel(x, y);
    assert!(dimmed(color, RED), "{color:02x?}");

    session.request(Request::Close(dialog.id));
    session.wait_count(1);
    session.settle();
    let color = session.screenshot().pixel(x, y);
    assert!(close_to(color, RED), "{color:02x?}");
}

#[test]
fn the_dim_goes_as_the_dialog_does_rather_than_at_once() {
    let session = Session::start();
    let (_client, parent, dialog) = open(&session, Decorations::Server);
    let (x, y) = left_edge(&parent);
    session.change_settings(|desktop| {
        desktop.animations = Animations {
            enabled: true,
            speed: 0.1,
            ..Animations::default()
        };
    });
    session.request(Request::Close(dialog.id));
    session.wait_count(1);
    let going = session.screenshot().pixel(x, y);
    assert!(!close_to(going, RED), "{going:02x?}");
    session.settle();
    let gone = session.screenshot().pixel(x, y);
    assert!(close_to(gone, RED), "{gone:02x?}");
}

#[test]
fn restoring_a_blocked_parent_brings_it_back() {
    let session = Session::start();
    let (_client, parent, dialog) = open(&session, Decorations::Server);
    session.minimize(parent.id, Switch::On);
    session.settle();
    assert!(session.window(parent.id).minimized);

    session.minimize(parent.id, Switch::Off);
    session.settle();
    assert!(!session.window(parent.id).minimized);
    assert!(session.window(dialog.id).focused);
    let (x, y) = left_edge(&parent);
    assert!(dimmed(session.screenshot().pixel(x, y), RED));
}

#[test]
fn the_dim_keeps_a_server_side_frame_round() {
    let session = Session::start();
    let (_client, parent, _) = open(&session, Decorations::Server);
    for corner in corners(&session, &parent) {
        assert!(undimmed_background(corner), "{corner:02x?}");
    }
}

#[test]
fn the_dim_keeps_a_rounded_client_window_round() {
    let session = Session::start();
    let (_client, parent, _) = open(&session, Decorations::Rounded);
    for corner in corners(&session, &parent) {
        assert!(undimmed_background(corner), "{corner:02x?}");
    }
}

#[test]
fn the_dim_keeps_a_square_client_window_as_round_as_the_others() {
    let session = Session::start();
    let (_client, parent, _) = open(&session, Decorations::Client);
    for corner in corners(&session, &parent) {
        assert!(undimmed_background(corner), "{corner:02x?}");
    }
}

fn centred(parent: &WindowInfo, dialog: &WindowInfo) -> bool {
    let x = parent.x + (parent.width - dialog.width) / 2;
    let y = parent.y + (parent.height - dialog.height) / 2;
    dialog.x.abs_diff(x) <= 1 && dialog.y.abs_diff(y) <= 1
}

#[test]
fn a_modal_dialog_moves_with_its_parent() {
    let session = Session::start();
    let (_client, parent, dialog) = open(&session, Decorations::Server);
    assert!(centred(&parent, &dialog), "{parent:?} {dialog:?}");
    session.move_window(parent.id, 100, 150);
    session.settle();
    let (parent, dialog) = (session.window(parent.id), session.window(dialog.id));
    assert_eq!((parent.x, parent.y), (100, 150));
    assert!(centred(&parent, &dialog), "{parent:?} {dialog:?}");
}

#[test]
fn dragging_a_modal_dialog_drags_its_parent() {
    let session = Session::start();
    let (_client, parent, dialog) = open(&session, Decorations::Server);
    let titlebar = (dialog.x + dialog.width / 2, dialog.y + 10);
    session.drag(titlebar, (titlebar.0 - 120, titlebar.1 + 60));
    session.settle();
    let (moved, dialog) = (session.window(parent.id), session.window(dialog.id));
    assert_eq!((moved.x, moved.y), (parent.x - 120, parent.y + 60));
    assert!(centred(&moved, &dialog), "{moved:?} {dialog:?}");
}

#[test]
fn moving_a_modal_dialog_moves_its_parent_as_far() {
    let session = Session::start();
    let (_client, parent, dialog) = open(&session, Decorations::Server);
    session.move_window(dialog.id, dialog.x + 40, dialog.y - 30);
    session.settle();
    let moved = session.window(parent.id);
    assert_eq!((moved.x, moved.y), (parent.x + 40, parent.y - 30));
}

#[test]
fn a_modal_dialog_stays_on_the_display_its_parent_leaves() {
    let session = Session::start();
    let (_client, parent, dialog) = open(&session, Decorations::Server);
    let output = &session.outputs()[0];
    session.move_window(parent.id, output.width - 100, parent.y);
    session.settle();
    let dialog = session.window(dialog.id);
    assert!(dialog.x + dialog.width <= output.width, "{dialog:?}");
    assert!(dialog.x >= output.width - 100 - dialog.width, "{dialog:?}");
}

#[test]
fn a_modal_dialog_fades_in_growing_over_its_parent() {
    let session = Session::configured(|config| {
        config.desktop.animations = Animations {
            enabled: true,
            speed: 0.25,
            ..Animations::default()
        };
    });
    let _client = session.open(
        Solid::new("solid", 0xFF0000)
            .size(400, 300)
            .with_modal_child(),
    );
    session.wait_count(2);
    let dialog = session
        .windows()
        .into_iter()
        .find(|window| window.parent != 0)
        .expect("the dialog");
    let middle = (dialog.x + dialog.width / 2, dialog.y + dialog.height / 2);
    let shown = |pixel: [u8; 3]| close_to(pixel, [0xF0, 0xF0, 0xF0]);
    let first = session.screenshot().pixel(middle.0, middle.1);
    assert!(!shown(first), "{first:?}");
    session.settle();
    let last = session.screenshot().pixel(middle.0, middle.1);
    assert!(shown(last), "{last:?}");
}
