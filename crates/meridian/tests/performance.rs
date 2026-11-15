//! How fast frames come, shown in a corner of every output when asked.

use crate::support;
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor;

use support::{
    BACKGROUND, Heard, Session, Solid, assert_color, close_to,
    solid::{Layered, Running},
    wait_until,
};

const BAR: i32 = 32;

fn in_corner(session: &Session, top: i32) -> (i32, i32) {
    (session.size.0 - 16 - 20, top + 16 + 20)
}

fn shows_panel(session: &Session, top: i32) -> bool {
    let (x, y) = in_corner(session, top);
    !close_to(session.screenshot().pixel(x, y), BACKGROUND)
}

fn shows_nothing(session: &Session) -> bool {
    let (x, y) = in_corner(session, 0);
    close_to(session.screenshot().pixel(x, y), BACKGROUND)
}

fn bar(session: &Session) -> Running {
    let client = session.open(
        Solid::new("panel", 0x3060C0)
            .size(300, BAR)
            .layered(Layered {
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                zone: BAR,
                ..Layered::default()
            }),
    );
    client
        .heard()
        .wait_for("the layer surface drawn", |heard| *heard == Heard::Drawn);
    client
}

#[test]
fn the_overlay_shows_while_the_setting_asks() {
    let session = Session::start();
    session.settle();
    assert!(shows_nothing(&session));
    session.change_settings(|desktop| desktop.behaviour.performance_overlay = true);
    wait_until(|| shows_panel(&session, 0), "the panel");
    session.change_settings(|desktop| desktop.behaviour.performance_overlay = false);
    wait_until(|| shows_nothing(&session), "the panel gone");
}

#[test]
fn the_shortcut_shows_and_hides_it() {
    let session = Session::start();
    session.settle();
    session.chord(&["Shift_L", "Super_L", "F12"]);
    wait_until(|| shows_panel(&session, 0), "the panel");
    session.chord(&["Shift_L", "Super_L", "F12"]);
    wait_until(|| shows_nothing(&session), "the panel gone");
}

#[test]
fn the_card_sits_under_a_panel_at_the_top() {
    let session = Session::start();
    let _bar = bar(&session);
    session.settle();
    session.change_settings(|desktop| desktop.behaviour.performance_overlay = true);
    wait_until(|| shows_panel(&session, BAR), "the card under the bar");
    let x = session.size.0 - 16 - 20;
    assert_color(&session.screenshot(), (x, BAR / 2), [0x30, 0x60, 0xC0]);
}
