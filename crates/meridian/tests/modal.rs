mod support;

use meridian::control::{Request, Switch, WindowInfo};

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
