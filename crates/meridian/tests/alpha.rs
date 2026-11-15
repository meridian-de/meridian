//! Windows drawn see-through as their apps ask, over alpha-modifier.

use crate::support;
use support::{BACKGROUND, Heard, Session, Solid, alpha, assert_color, solid::Running};
use wayland_client::protocol::wl_surface::WlSurface;

#[test]
fn a_window_faded_by_its_app_lets_the_desktop_through_until_the_fade_ends() {
    let session = Session::start();
    let (client, window) = session.open_window(Solid::new("player", 0x000000).with_input());
    session.settle();
    let Heard::Opened { surface, .. } = client
        .heard()
        .wait_for("a window", |heard| matches!(heard, Heard::Opened { .. }))
    else {
        unreachable!()
    };
    let faded = alpha::fade(&surface, 0.5);
    session.settle();
    let middle = (window.x + window.width / 2, window.y + window.height / 2);
    assert_color(
        &session.screenshot(),
        middle,
        BACKGROUND.map(|channel| channel / 2),
    );

    faded.destroy();
    session.settle();
    assert_color(&session.screenshot(), middle, [0, 0, 0]);
}

fn surface(client: &Running) -> WlSurface {
    let Heard::Opened { surface, .. } = client
        .heard()
        .wait_for("a window", |heard| matches!(heard, Heard::Opened { .. }))
    else {
        unreachable!()
    };
    surface
}

#[test]
fn a_modifier_may_be_destroyed_after_its_surface() {
    let session = Session::start();
    let (client, _window) = session.open_window(Solid::new("player", 0x000000).with_input());
    let error = alpha::outlive_surface(&surface(&client), false);
    assert!(error.is_none(), "{error:?}");
}

#[test]
fn a_modifier_set_after_its_surface_is_gone_ends_its_client() {
    let session = Session::start();
    let (client, _window) = session.open_window(Solid::new("player", 0x000000).with_input());
    let error = alpha::outlive_surface(&surface(&client), true).expect("the client ended");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wp_alpha_modifier_surface_v1", 0)
    );
}

#[test]
fn a_surface_has_one_modifier_at_a_time() {
    let session = Session::start();
    let (client, _window) = session.open_window(Solid::new("player", 0x000000).with_input());
    let mut faded = alpha::fade(&surface(&client), 0.5);
    let error = faded.again().expect("the second modifier refused");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wp_alpha_modifier_v1", 0)
    );
}
