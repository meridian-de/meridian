use crate::support;
use std::time::{Duration, Instant};

use meridian::control::{KeyAction, PointerAction, Request, Switch};

use support::{
    BACKGROUND, BLUE, Decorations, RED, Session, Solid, assert_color,
    bus::Bus,
    close_to, frame,
    locker::Locker,
    wait_until,
    xdg::{self, Misuse},
};
use wayland_protocols::xdg::{
    decoration::zv1::client::zxdg_toplevel_decoration_v1::Mode,
    shell::client::xdg_positioner::ConstraintAdjustment,
};

#[test]
fn a_new_window_is_focused_and_drawn() {
    let session = Session::start();
    let (_client, window) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    assert!(window.focused);
    // The frame counts the titlebar above the client's own 200 rows.
    assert_eq!((window.width, window.height), (300, 240));
    assert_color(&session.screenshot(), window.center(), RED);
}

#[test]
fn focus_raises() {
    let session = Session::start();
    let (_red_client, red) = session.open_window(Solid::new("red", 0xFF0000));
    let (_blue_client, blue) = session.open_window(Solid::new("blue", 0x0000FF));
    session.request(Request::Move {
        window: blue.id,
        x: red.x + 40,
        y: red.y + 40,
    });
    session.settle();
    let overlap = (red.x + 60, red.y + 100);
    assert_color(&session.screenshot(), overlap, BLUE);

    session.focus(red.id);
    session.settle();
    assert!(session.window(red.id).focused);
    assert_color(&session.screenshot(), overlap, RED);
}

#[test]
fn maximize_fills_the_output_and_comes_back() {
    let session = Session::maximizing();
    let (_client, window) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    session.maximize(window.id, Switch::On);
    session.settle();
    let maximized = session.window(window.id);
    assert!(maximized.maximized);
    let (width, height) = session.size;
    assert_eq!(frame(&maximized), (0, 0, width, height));
    // The client drew at the size it was given, all the way to the corner.
    assert_color(&session.screenshot(), (2, height - 3), RED);

    session.maximize(window.id, Switch::Off);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), frame(&window));
}

#[test]
fn minimize_hides_until_restored() {
    let session = Session::start();
    let (_client, window) = session.open_window(Solid::new("red", 0xFF0000));
    session.minimize(window.id, Switch::On);
    session.settle();
    assert!(session.window(window.id).minimized);
    assert_color(&session.screenshot(), window.center(), BACKGROUND);

    session.minimize(window.id, Switch::Off);
    session.settle();
    let restored = session.window(window.id);
    assert!(!restored.minimized);
    assert!(restored.focused);
    assert_color(&session.screenshot(), window.center(), RED);
}

#[test]
fn closing_asks_the_client() {
    let session = Session::start();
    let (_client, window) = session.open_window(Solid::new("red", 0xFF0000));
    session.request(Request::Close(window.id));
    session.wait_count(0);
    session.settle();
    assert_color(&session.screenshot(), window.center(), BACKGROUND);
}

#[test]
fn closing_the_focused_window_focuses_the_one_used_before() {
    let session = Session::start();
    let (_red_client, red) = session.open_window(Solid::new("red", 0xFF0000));
    let (_blue_client, blue) = session.open_window(Solid::new("blue", 0x0000FF));
    session.request(Request::Close(blue.id));
    session.wait_count(1);
    session.settle();
    assert!(session.window(red.id).focused);
}

#[test]
fn a_client_that_dies_takes_its_window_along() {
    let session = Session::start();
    let (client, window) = session.open_window(Solid::new("red", 0xFF0000));
    client.kill();
    session.wait_count(0);
    session.settle();
    assert_color(&session.screenshot(), window.center(), BACKGROUND);
}

#[test]
fn fullscreen_round_trips_keep_the_window_as_it_was() {
    let session = Session::maximizing();
    let (_client, window) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    let floating = frame(&window);
    let (width, height) = session.size;
    for _ in 0..3 {
        session.fullscreen(window.id, Switch::On);
        session.settle();
        let fullscreen = session.window(window.id);
        assert_eq!(frame(&fullscreen), (0, 0, width, height));
        assert!(fullscreen.fullscreen);
        // No titlebar: the client's own pixels reach the top.
        assert_color(&session.screenshot(), (width / 2, 1), RED);
        session.fullscreen(window.id, Switch::Off);
        session.settle();
        assert_eq!(frame(&session.window(window.id)), floating);
    }

    session.maximize(window.id, Switch::On);
    session.settle();
    let maximized = frame(&session.window(window.id));
    session.fullscreen(window.id, Switch::On);
    session.settle();
    session.fullscreen(window.id, Switch::Off);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), maximized);
    assert!(session.window(window.id).maximized);
    session.maximize(window.id, Switch::Off);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), floating);
}

#[test]
fn going_fullscreen_and_back_never_darkens_the_display() {
    let session = Session::configured(|config| config.desktop.animations.enabled = true);
    let (_client, window) = session.open_window(Solid::new("blue", 0x3060C0).size(300, 200));
    session.settle();
    let (width, height) = session.size;
    let dark = |pixel: [u8; 3]| pixel.iter().all(|&channel| channel < 0x30);
    for switch in [Switch::On, Switch::Off] {
        session.fullscreen(window.id, switch);
        let deadline = Instant::now() + Duration::from_millis(800);
        while Instant::now() < deadline {
            let shot = session.screenshot();
            assert!(!dark(shot.pixel(width - 4, height - 4)), "{switch:?}");
        }
        session.settle();
    }
}

#[test]
fn asked_to_stay_out_of_fullscreen_as_it_maximizes_a_window_grows_without_going_dark() {
    let session = Session::configured(|config| config.desktop.animations.enabled = true);
    let (_client, window) = session.open_window(Solid::new("blue", 0x3060C0).size(300, 200));
    session.settle();
    let (width, height) = session.size;
    let floating = frame(&window);
    let far = if floating.0 + floating.2 / 2 > width / 2 {
        (4, 4)
    } else {
        (width - 4, height - 4)
    };
    let dark = |pixel: [u8; 3]| pixel.iter().all(|&channel| channel < 0x30);
    // As toolkits ask with each change of state.
    session.maximize(window.id, Switch::On);
    session.fullscreen(window.id, Switch::Off);
    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline {
        let shot = session.screenshot();
        assert!(!dark(shot.pixel(far.0, far.1)), "went dark");
    }
    session.settle();
    let (_, _, grown, _) = frame(&session.window(window.id));
    assert!(grown > floating.2, "not maximized");
}

#[test]
fn a_child_window_stays_above_its_parent() {
    let session = Session::start();
    let _client = session.open(Solid::new("family", 0xFF0000).size(500, 400).with_child());
    session.wait_count(2);
    session.settle();
    let windows = session.windows();
    let parent = windows
        .iter()
        .find(|window| window.parent == 0)
        .expect("the parent");
    let child = windows
        .iter()
        .find(|window| window.parent != 0)
        .expect("the child");
    assert!(!child.modal);

    session.click(parent.x + 30, parent.y + 100);
    session.settle();
    assert!(session.window(parent.id).focused);
    assert_color(&session.screenshot(), child.center(), [0xF0, 0xF0, 0xF0]);
}

#[test]
fn a_surface_reaching_out_of_its_window_is_not_cut_at_the_window_corner() {
    let session = Session::start();
    let (_client, window) = session.open_window(
        Solid::new("menu", 0xFF0000)
            .decorations(Decorations::Client)
            .size(300, 200)
            .with_overhang(0x0000FF),
    );
    session.settle();
    let corner = (window.x + window.width - 1, window.y + window.height - 1);
    assert_color(&session.screenshot(), corner, [0x00, 0x00, 0xFF]);
}

#[test]
fn a_client_drawing_its_own_shadow_has_meridians_instead() {
    const SHADOW: [u8; 3] = [0x20, 0x20, 0x20];
    let session = Session::start();
    for decorations in [Decorations::Client, Decorations::Rounded] {
        let (_client, window) = session.open_window(
            Solid::new("shadowed", 0xFF0000)
                .decorations(decorations)
                .size(300, 200)
                .margin(24)
                .shadow(0x20_20_20),
        );
        session.settle();
        let image = session.screenshot();
        let (x, y) = (window.x, window.y);
        for beside in [(x - 20, y + 100), (x + 150, y + 219), (x - 2, y + 100)] {
            let color = image.pixel(beside.0, beside.1);
            assert!(
                !close_to(color, SHADOW),
                "{decorations:?}: {color:02x?} at {beside:?}"
            );
        }
        let below = image.pixel(x + 150, y + 203);
        assert!(
            below[0] < BACKGROUND[0] - 4,
            "{decorations:?}: {below:02x?}"
        );
        for corner in [(x, y), (x + 299, y), (x, y + 199), (x + 299, y + 199)] {
            let color = image.pixel(corner.0, corner.1);
            assert!(
                !close_to(color, RED) && !close_to(color, SHADOW),
                "{decorations:?}: {color:02x?} at {corner:?}"
            );
        }
        assert_color(&image, (x + 150, y + 100), RED);
        session.request(Request::Close(window.id));
        session.wait_count(0);
    }
}

#[test]
fn a_client_side_frame_is_drawn_where_it_is_reported() {
    let session = Session::start();
    // Clear margins around the content, as toolkits leave for shadows.
    let (_client, window) = session.open_window(
        Solid::new("margins", 0xFF0000)
            .decorations(Decorations::Client)
            .size(300, 200)
            .margin(24),
    );
    assert_eq!((window.width, window.height), (300, 200));
    let image = session.screenshot();
    // Along its edges, clear of its round corners.
    let (x, y) = (window.x, window.y);
    assert_color(&image, (x + 150, y), RED);
    assert_color(&image, (x + 299, y + 100), RED);
    assert!(!close_to(image.pixel(x + 150, y - 1), RED));
    assert!(!close_to(image.pixel(x + 300, y + 100), RED));
}

#[test]
fn a_window_taking_only_sizes_held_to_takes_its_own_back_from_maximized() {
    let session = Session::maximizing();
    let (_client, window) = session.open_window(
        Solid::new("held", 0xFF0000)
            .size(300, 200)
            .taking_only_held_sizes(),
    );
    session.maximize(window.id, Switch::On);
    session.settle();
    assert!(session.window(window.id).width > 300);
    session.maximize(window.id, Switch::Off);
    session.settle();
    let back = session.window(window.id);
    assert_eq!((back.width, back.height), (window.width, window.height));
}

#[test]
fn a_window_kept_above_stays_over_one_focused_later() {
    let session = Session::start();
    let (_red_client, red) = session.open_window(Solid::new("red", 0xFF0000));
    let (_blue_client, blue) = session.open_window(Solid::new("blue", 0x0000FF));
    session.request(Request::Move {
        window: blue.id,
        x: red.x + 40,
        y: red.y + 40,
    });
    session.request(Request::Above(red.id, Switch::On));
    session.settle();
    let overlap = (red.x + 60, red.y + 100);
    assert!(session.window(red.id).above);
    assert_color(&session.screenshot(), overlap, RED);

    session.focus(blue.id);
    session.settle();
    assert!(session.window(blue.id).focused);
    assert_color(&session.screenshot(), overlap, RED);

    session.request(Request::Above(red.id, Switch::Off));
    session.focus(blue.id);
    session.settle();
    assert_color(&session.screenshot(), overlap, BLUE);
}

#[test]
fn a_sticky_window_shows_on_every_workspace() {
    let session = Session::start();
    let (_red_client, red) = session.open_window(Solid::new("red", 0xFF0000).size(200, 150));
    let (_blue_client, blue) = session.open_window(Solid::new("blue", 0x0000FF).size(200, 150));
    session.request(Request::Move {
        window: red.id,
        x: 20,
        y: 20,
    });
    session.request(Request::Move {
        window: blue.id,
        x: 400,
        y: 300,
    });
    session.request(Request::Sticky(red.id, Switch::On));
    session.request(Request::Workspaces(Some(2)));
    session.settle();
    let shot = session.screenshot();
    assert_color(&shot, (120, 100), RED);
    assert_color(&shot, (500, 380), BACKGROUND);
    assert!(session.window(red.id).sticky);

    // Where it was last seen, it stays.
    session.request(Request::Sticky(red.id, Switch::Off));
    session.settle();
    assert_eq!(session.window(red.id).workspace, 2);
    assert_color(&session.screenshot(), (120, 100), RED);
}

#[test]
fn a_window_is_pictured_alone_with_its_shadow() {
    let session = Session::start();
    let (_red_client, red) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    let (_blue_client, blue) = session.open_window(Solid::new("blue", 0x0000FF).size(300, 200));
    session.move_window(red.id, 100, 100);
    session.move_window(blue.id, 300, 200);
    session.settle();
    // Uncovered by blue, above it.
    let shot = meridian::control::Request::Screenshot(meridian::control::Shot::WindowAt(150, 180));
    let meridian::control::Response::Screenshot {
        image,
        frame: Some([left, top, frame_width, frame_height]),
    } = session.request(shot)
    else {
        panic!("no picture of the window with its frame");
    };
    assert_eq!((frame_width, frame_height), (300, 240));
    let (width, height) = (
        i32::try_from(image.width).unwrap(),
        i32::try_from(image.height).unwrap(),
    );
    // The frame, 300 by 240 with its titlebar, and its shadow around it.
    assert!(width > 300 && height > 240, "{width}x{height}");
    let alpha = |x: i32, y: i32| image.pixels[((y * width + x) * 4 + 3) as usize];
    assert_eq!(alpha(0, 0), 0, "a clear corner");
    assert_color(&image, (width / 2, height / 2 + 20), RED);
    let blue_pixels = (0..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .filter(|&(x, y)| close_to(image.pixel(x, y), BLUE))
        .count();
    assert_eq!(blue_pixels, 0);
    let shadowed = (0..width / 2).any(|x| (1..255).contains(&alpha(x, height / 2)));
    assert!(shadowed, "no shadow at the side");
    let middle = top + frame_height / 2;
    assert_color(&image, (left, middle), RED);
    assert_color(&image, (left + frame_width - 1, middle), RED);
    assert!(alpha(left - 1, middle) < 255, "the frame starts at {left}");
    assert!(
        alpha(left + frame_width, middle) < 255,
        "the frame ends where told"
    );
}

fn middle(window: &meridian::control::WindowInfo) -> (i32, i32) {
    (window.x + window.width / 2, window.y + window.height / 2)
}

#[track_caller]
fn resized_by_itself(session: &Session, id: meridian::WindowId) -> meridian::control::WindowInfo {
    let before = session.window(id);
    session.type_text("k");
    support::wait_until(
        || {
            let now = session.window(id);
            (now.width, now.height) != (before.width, before.height)
        },
        "the window taking its own size",
    );
    session.settle();
    session.window(id)
}

#[test]
fn a_window_centred_as_it_opened_keeps_its_middle_as_it_resizes_itself() {
    let session = Session::start();
    let (_client, opened) = session.open_window(
        Solid::new("red", 0xFF0000)
            .size(340, 260)
            .resizing_on_keys(&[(200, 120), (500, 400)]),
    );
    let middle_at_first = middle(&opened);
    for _ in 0..2 {
        let now = resized_by_itself(&session, opened.id);
        let (x, y) = middle(&now);
        assert!(
            x.abs_diff(middle_at_first.0) <= 1 && y.abs_diff(middle_at_first.1) <= 1,
            "the middle went from {middle_at_first:?} to {:?} at {}x{}",
            (x, y),
            now.width,
            now.height
        );
    }
}

#[test]
fn a_window_opens_in_the_middle_whatever_its_app_s_last_one_did() {
    let session = Session::start();
    let (width, height) = session.size;
    let middle_of_screen = (width / 2, height / 2);
    let (client, first) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    assert_eq!(middle(&first), middle_of_screen);
    session.move_window(first.id, 100, 80);
    session.settle();
    session.request(Request::Close(first.id));
    drop(client);
    session.wait_count(0);
    let (_client, again) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    session.settle();
    assert_eq!(middle(&session.window(again.id)), middle_of_screen);
}

fn cascading() -> Session {
    Session::configured(|config| config.desktop.behaviour.cascade_windows = true)
}

#[test]
fn cascaded_a_window_opens_a_step_down_and_across_from_the_last() {
    let session = cascading();
    let (width, height) = session.size;
    let (_first_client, first) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    assert_eq!(
        middle(&first),
        (width / 2, height / 2),
        "the first not in the middle"
    );
    let (_second_client, second) = session.open_window(Solid::new("blue", 0x0000FF).size(200, 100));
    assert_eq!((second.x, second.y), (first.x + 40, first.y + 40));
    let (_third_client, third) = session.open_window(Solid::new("green", 0x00FF00).size(300, 200));
    assert_eq!((third.x, third.y), (second.x + 40, second.y + 40));
}

#[test]
fn cascaded_a_window_past_the_edge_opens_in_the_middle() {
    let session = cascading();
    let (width, height) = session.size;
    let (_first_client, first) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    session.move_window(first.id, width - 320, height - 260);
    session.settle();
    let (_second_client, second) = session.open_window(Solid::new("blue", 0x0000FF).size(300, 200));
    assert_eq!(middle(&second), (width / 2, height / 2));
}

#[test]
fn cascaded_a_window_steps_from_the_one_in_use() {
    let session = cascading();
    let (_first_client, first) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    session.move_window(first.id, 100, 80);
    let (_second_client, second) = session.open_window(Solid::new("blue", 0x0000FF).size(200, 100));
    session.move_window(second.id, 500, 300);
    session.focus(first.id);
    session.settle();
    let (_third_client, third) = session.open_window(Solid::new("green", 0x00FF00).size(300, 200));
    assert_eq!((third.x, third.y), (140, 120));
}

#[test]
fn cascaded_a_window_stays_inside_as_it_grows() {
    let session = cascading();
    let (_, height) = session.size;
    let (_first_client, first) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    session.move_window(first.id, 300, 200);
    session.settle();
    let (_client, opened) = session.open_window(
        Solid::new("blue", 0x0000FF)
            .size(200, 100)
            .resizing_on_keys(&[(500, 400)]),
    );
    assert_eq!((opened.x, opened.y), (340, 240));
    let grown = resized_by_itself(&session, opened.id);
    assert_eq!((grown.x, grown.y), (340, height - grown.height));
}

#[test]
fn a_maximized_window_resized_takes_that_size_once_put_back() {
    let session = Session::maximizing();
    let (width, height) = session.size;
    let (_client, window) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    session.maximize(window.id, Switch::On);
    session.request(Request::Resize {
        window: window.id,
        width: 400,
        height: 340,
    });
    session.settle();
    assert_eq!(frame(&session.window(window.id)), (0, 0, width, height));
    session.maximize(window.id, Switch::Off);
    session.settle();
    let restored = session.window(window.id);
    assert_eq!((restored.width, restored.height), (400, 340));
}

#[test]
fn a_window_moved_by_hand_keeps_its_top_left_as_it_resizes_itself() {
    let session = Session::start();
    let (_client, opened) = session.open_window(
        Solid::new("red", 0xFF0000)
            .size(340, 260)
            .resizing_on_keys(&[(200, 120)]),
    );
    session.move_window(opened.id, 100, 80);
    session.settle();
    let now = resized_by_itself(&session, opened.id);
    assert_eq!((now.x, now.y), (100, 80));
}

#[test]
fn a_window_maximized_and_restored_keeps_its_top_left_as_it_resizes_itself() {
    let session = Session::maximizing();
    let (_client, opened) = session.open_window(
        Solid::new("red", 0xFF0000)
            .size(340, 260)
            .resizing_on_keys(&[(200, 120)]),
    );
    session.maximize(opened.id, Switch::On);
    session.settle();
    session.maximize(opened.id, Switch::Off);
    session.settle();
    let restored = session.window(opened.id);
    let now = resized_by_itself(&session, opened.id);
    assert_eq!((now.x, now.y), (restored.x, restored.y));
}

#[test]
fn a_window_rounding_its_size_put_back_floats_as_it_then_resizes_itself() {
    let session = Session::maximizing();
    let (_client, opened) = session.open_window(
        Solid::new("red", 0xFF0000)
            .size(300, 200)
            .maximized_at_start()
            .in_cells_of(7)
            .resizing_on_keys(&[(420, 280)]),
    );
    session.maximize(opened.id, Switch::Off);
    session.settle();
    let grown = resized_by_itself(&session, opened.id);
    assert_eq!((grown.width, grown.height), (420, 320));
    session.maximize(opened.id, Switch::On);
    session.settle();
    session.maximize(opened.id, Switch::Off);
    session.settle();
    let restored = session.window(opened.id);
    assert_eq!((restored.width, restored.height), (420, 320));
}

#[test]
fn a_dialog_with_a_parent_keeps_its_top_left_as_it_resizes_itself() {
    let session = Session::start();
    let _client = session.open(
        Solid::new("family", 0xFF0000)
            .size(500, 400)
            .with_child()
            .resizing_on_keys(&[(100, 60)]),
    );
    session.wait_count(2);
    session.settle();
    let child = session
        .windows()
        .into_iter()
        .find(|window| window.parent != 0)
        .expect("the child");
    let now = resized_by_itself(&session, child.id);
    assert_eq!((now.x, now.y), (child.x, child.y));
}

#[test]
fn a_window_opening_larger_than_the_screen_fits_in_it_in_the_middle() {
    let session = Session::start();
    let (width, height) = session.size;
    let (_client, window) = session.open_window(Solid::new("large", 0xFF0000).size(2000, 1500));
    session.settle();
    let window = session.window(window.id);
    assert_eq!((window.width, window.height), (width, height), "{window:?}");
    assert_eq!(middle(&window), (width / 2, height / 2));
}

#[test]
fn maximized_again_before_its_client_shrank_a_window_still_comes_back_to_its_size() {
    let session = Session::maximizing();
    let (_client, window) =
        session.open_window(Solid::new("red", 0xFF0000).size(300, 200).lagging(3));
    session.maximize(window.id, Switch::On);
    session.settle();
    session.maximize(window.id, Switch::Off);
    session.maximize(window.id, Switch::On);
    session.settle();
    session.maximize(window.id, Switch::Off);
    session.settle();
    assert_eq!(frame(&session.window(window.id)), frame(&window));
}

#[test]
fn tiled_straight_from_maximized_a_window_comes_back_to_its_own_size() {
    let session = Session::maximizing();
    let (_client, window) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    session.maximize(window.id, Switch::On);
    session.settle();
    session.chord(&["Super_L", "Left"]);
    session.settle();
    session.chord(&["Super_L", "Down"]);
    session.settle();
    let back = session.window(window.id);
    assert_eq!((back.width, back.height), (window.width, window.height));
}

fn two_thirds(session: &Session) -> (i32, i32, i32, i32) {
    let (width, height) = session.size;
    let (w, h) = (width * 2 / 3, height * 2 / 3);
    ((width - w) / 2, (height - h) / 2, w, h)
}

#[test]
fn a_window_maximized_since_before_it_opened_comes_back_smaller_and_in_the_middle() {
    let session = Session::maximizing();
    let (_client, window) = session.open_window(
        Solid::new("restored", 0xFF0000)
            .size(300, 200)
            .maximized_at_start()
            .keeping_size(),
    );
    session.settle();
    assert!(session.window(window.id).maximized);
    session.maximize(window.id, Switch::Off);
    session.settle();
    let back = session.window(window.id);
    assert!(!back.maximized);
    assert_eq!(frame(&back), two_thirds(&session));
}

#[test]
fn a_window_asked_for_wrongly_ends_its_client() {
    use Misuse::*;
    let session = Session::start();
    for misuse in [
        SecondXdgSurface,
        SurfaceWithBuffer,
        SecondToplevel,
        PopupAfterToplevel,
        IncompletePositioner,
        OwnPopupParent,
        SurfaceBeforeRoleObject,
        WmBaseBeforeSurfaces,
        GeometryBeforeRole,
        ZeroGeometry,
        UnsentConfigure,
        SameConfigureTwice,
        CommitWithoutRole,
        BufferBeforeAck,
        PopupWithoutParent,
        NegativeMinSize,
        MaxUnderMin,
        ZeroSizePositioner,
        NegativeAnchorRect,
        UnknownAnchor,
        UnknownGravity,
        UnknownAdjustment,
        UnknownResizeEdge,
        OwnParent,
        DescendantParent,
        GrabWhenMapped,
        DestroyBeforeChildPopup,
        GrabWithChildPopup,
        SecondDecoration,
        ToplevelBeforeDecoration,
        UnknownMode,
        DecorationAfterBuffer,
        SecondDialog,
        PopupsNestedTooDeep,
    ] {
        let error = xdg::misuse(session.connect(), misuse)
            .unwrap_or_else(|| panic!("{misuse:?} was let through"));
        assert_eq!(
            (error.object_interface.as_str(), error.code),
            xdg::expected(misuse),
            "{misuse:?}: {}",
            error.message
        );
    }
    // A rectangle of no height is a line, which a popup may point at.
    assert!(xdg::anchor_to_a_line(session.connect()).is_none());
    assert!(session.alive());
}

#[test]
fn a_window_its_client_unmaps_is_gone_until_it_maps_again() {
    let session = Session::start();
    let mut window = xdg::Window::new(session.connect(), "unmapped", (300, 200), false);
    let shown = session.wait_window("unmapped");
    session.maximize(shown.id, Switch::On);
    window.unmap();
    session.settle();
    assert!(session.windows().iter().all(|other| other.id != shown.id));
    // The configure sent before it unmapped may still be acked.
    assert!(window.ack_last().is_none());

    window.remap();
    assert_eq!(session.wait_window("unmapped").id, shown.id);
}

#[test]
fn a_popup_sticking_out_of_its_output_is_moved_back_on_it() {
    let session = Session::start();
    let (width, _) = session.size;
    let mut window = xdg::Window::fullscreen(session.connect(), "placing");
    session.wait_window("placing");
    // From the window's right edge, going right: slid back left until its
    // right edge is the output's, and no further.
    let slid = window.popup(
        (width - 10, 10, 10, 10),
        (100, 50),
        ConstraintAdjustment::SlideX,
    );
    assert_eq!(window.placed(&slid), (width - 100, 10, 100, 50));
    // One open from it is kept on the output from where its parent is.
    let nested = window.nested_popup(
        &slid,
        (90, 0, 10, 10),
        (100, 50),
        ConstraintAdjustment::SlideX,
    );
    assert_eq!(window.placed(&nested), (0, 0, 100, 50));
    // Flipped to the left of its anchor, where it fits.
    let flipped = window.popup(
        (width - 10, 10, 10, 10),
        (100, 50),
        ConstraintAdjustment::FlipX | ConstraintAdjustment::SlideX,
    );
    assert_eq!(window.placed(&flipped), (width - 110, 10, 100, 50));
}

#[test]
fn a_popup_unmapped_and_committed_again_is_placed_again() {
    let session = Session::start();
    let mut window = xdg::Window::new(session.connect(), "remapping", (300, 200), false);
    session.wait_window("remapping");
    let popup = window.popup((10, 10, 10, 10), (50, 50), ConstraintAdjustment::empty());
    let placed = window.placed(&popup);
    let again = window
        .remap_popup(&popup)
        .unwrap_or_else(|error| panic!("ended: {}", error.message));
    assert_eq!(again, placed);
}

#[test]
fn the_popups_of_a_window_unmapped_are_dismissed() {
    let session = Session::start();
    let mut window = xdg::Window::new(session.connect(), "dismissing", (300, 200), false);
    session.wait_window("dismissing");
    let popup = window.popup((10, 10, 10, 10), (50, 50), ConstraintAdjustment::empty());
    let nested = window.nested_popup(
        &popup,
        (10, 10, 10, 10),
        (50, 50),
        ConstraintAdjustment::empty(),
    );
    assert!(!window.dismissed(&popup));
    window.unmap();
    assert!(window.dismissed(&nested));
    assert!(window.dismissed(&popup));
}

#[test]
fn a_popup_is_kept_on_the_output_from_where_its_window_is_and_drawn_there() {
    let session = Session::start();
    let (width, _) = session.size;
    let mut window = xdg::Window::new(session.connect(), "moved", (300, 200), false);
    let id = session.wait_window("moved").id;
    session.move_window(id, width - 400, 100);
    session.settle();
    let moved = session.window(id);
    assert_eq!((moved.x, moved.width), (width - 400, 300));
    // Going right from the window's right edge, slid back left until its
    // right edge is the output's.
    let popup = window.popup((290, 10, 10, 10), (200, 50), ConstraintAdjustment::SlideX);
    assert_eq!(window.placed(&popup), (200, 10, 200, 50));
    session.settle();
    let shot = session.screenshot();
    let grey = [0x80; 3];
    assert_color(&shot, (width - 50, moved.y + 35), grey);
    assert_color(&shot, (width - 50, moved.y + 80), BACKGROUND);
}

#[test]
fn a_window_popup_stays_clear_of_a_top_layer_exclusive_zone() {
    use support::{Heard, solid::Layered};
    use wayland_protocols_wlr::layer_shell::v1::client::{
        zwlr_layer_shell_v1::Layer, zwlr_layer_surface_v1::Anchor,
    };
    let session = Session::start();
    let bar = session.open(
        Solid::new("top-bar", 0x3060C0)
            .size(300, 40)
            .layered(Layered {
                layer: Layer::Top,
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                zone: 40,
                ..Layered::default()
            }),
    );
    bar.heard()
        .wait_for("top bar drawn", |heard| *heard == Heard::Drawn);
    session.settle();
    let mut window = xdg::Window::new(session.connect(), "under-bar", (300, 200), false);
    let id = session.wait_window("under-bar").id;
    session.move_window(id, 100, 50);
    session.settle();
    // Popup anchored near the top of the window asking to extend above it
    // slides down to stay below the 40 px top panel exclusive zone.
    let popup = window.popup((10, -30, 10, 10), (100, 60), ConstraintAdjustment::SlideY);
    let (_, y, _, _) = window.placed(&popup);
    assert!(
        50 + y >= 40,
        "popup top {} overlaps top panel exclusive zone 40",
        50 + y
    );
}

#[test]
fn a_window_whose_decoration_object_goes_draws_its_own_frame() {
    let session = Session::start();
    let mut window = xdg::Window::new(session.connect(), "undecorated", (300, 200), true);
    let framed = session.wait_window("undecorated");
    // The titlebar over the client's 200 rows.
    assert_eq!(framed.height, 240);
    window.drop_decoration();
    session.settle();
    assert_eq!(session.window(framed.id).height, 200);
}

#[test]
fn a_decoration_object_made_again_is_told_the_mode() {
    let session = Session::start();
    let mut window = xdg::Window::new(session.connect(), "redecorated", (300, 200), true);
    session.wait_window("redecorated");
    assert_eq!(window.decorate_again(), Some(Mode::ServerSide));
}

#[test]
fn a_decoration_object_is_told_the_mode_once() {
    let session = Session::start();
    let mut window = xdg::Window::new(session.connect(), "told once", (300, 200), true);
    let id = session.wait_window("told once").id;
    for switch in [Switch::On, Switch::Off] {
        session.maximize(id, switch);
        window.draw();
        session.settle();
        assert_eq!(session.window(id).maximized, matches!(switch, Switch::On));
    }
    assert_eq!(window.modes_told(), [Mode::ServerSide]);
}

#[test]
fn the_windows_belonging_to_one_unmapped_belong_to_its_parent() {
    let session = Session::start();
    let mut window = xdg::Window::new(session.connect(), "eldest", (300, 200), false);
    let eldest = session.wait_window("eldest");
    let middle = window.child("middle", None);
    let youngest = window.child("youngest", Some(&middle));
    let middle_id = session.wait_window("middle").id;
    assert_eq!(session.wait_window("youngest").parent, middle_id.0);
    window.unmap_child(&middle);
    session.settle();
    assert_eq!(session.wait_window("youngest").parent, eldest.id.0);
    // An unmapped window is as good as no parent.
    window.set_child_parent(&youngest, &middle);
    session.settle();
    assert_eq!(session.wait_window("youngest").parent, 0);
    // Unmapping forgot the parent it had.
    window.remap_child(&middle);
    assert_eq!(session.wait_window("middle").parent, 0);
}

#[test]
fn a_window_is_modal_while_its_dialog_object_says_so() {
    let session = Session::start();
    let mut window = xdg::Window::new(session.connect(), "dialog", (300, 200), false);
    let id = session.wait_window("dialog").id;
    let dialog = window.dialog(true);
    assert!(session.window(id).modal);
    // Its role taken back to how it was made, the dialog object stays.
    window.unmap();
    window.remap();
    assert!(session.wait_window("dialog").modal);
    window.destroy_dialog(&dialog);
    assert!(!session.window(id).modal);
}

const SHELL_ACTIONS_XML: &str = r#"<node><interface name="org.gtk.Actions">
  <method name="Activate">
    <arg type="s" direction="in"/><arg type="av" direction="in"/>
    <arg type="a{sv}" direction="in"/>
  </method>
</interface></node>"#;

const MENU_BTN_LEFT: u32 = 0x110;

fn shell_session() -> (tempfile::TempDir, Bus, meridian_testing::Service, Session) {
    let directory = tempfile::tempdir().expect("a temp dir");
    let bus = Bus::start(directory.path());
    let shell = meridian_testing::Service::builder("org.meridian.Shell")
        .object("/org/meridian/Shell", SHELL_ACTIONS_XML, |_| {
            Ok(meridian_testing::Reply::empty())
        })
        .start(&bus.address);
    let address = bus.address.clone();
    let session = Session::configured(|config| {
        config
            .environment
            .push(("DBUS_SESSION_BUS_ADDRESS".into(), address.into()));
    });
    (directory, bus, shell, session)
}

fn shell_actions(shell: &meridian_testing::Service) -> Vec<String> {
    shell
        .calls_to("Activate")
        .iter()
        .filter_map(|call| {
            call.try_args::<(
                String,
                Vec<zbus::zvariant::OwnedValue>,
                std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
            )>()
            .ok()
            .map(|(action, _, _)| action)
        })
        .collect()
}

fn flush_shell_actions(
    session: &Session,
    shell: &meridian_testing::Service,
    expected_mutes: usize,
) {
    session.key("XF86AudioMute", KeyAction::Tap);
    wait_until(
        || {
            shell_actions(shell)
                .iter()
                .filter(|action| action.as_str() == "volume-mute")
                .count()
                >= expected_mutes
        },
        "the shell actions flushed",
    );
}

fn window_menu_count(shell: &meridian_testing::Service) -> usize {
    shell_actions(shell)
        .iter()
        .filter(|action| action.as_str() == "window-menu")
        .count()
}

#[test]
fn window_menu_rejects_unowned_serials_and_keeps_pointer_grab() {
    let (_dir, _bus, shell, session) = shell_session();
    let mut victim = xdg::Window::new(session.connect(), "victim", (300, 200), false);
    victim.listen_pointer();
    let victim_id = session.wait_window("victim").id;
    session.move_window(victim_id, 60, 100);

    let mut attacker = xdg::Window::new(session.connect(), "attacker", (300, 200), false);
    attacker.listen_pointer();
    let attacker_id = session.wait_window("attacker").id;
    session.move_window(attacker_id, 460, 100);
    session.settle();

    attacker.show_window_menu(0, 10, 10);
    attacker.show_window_menu(999, 10, 10);
    flush_shell_actions(&session, &shell, 1);
    assert_eq!(window_menu_count(&shell), 0, "forged serial opened menu");

    let victim_info = session.window(victim_id);
    let attacker_info = session.window(attacker_id);
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(victim_info.x + 100),
        y: f64::from(victim_info.y + 100),
    }));
    session.request(Request::Pointer(PointerAction::Press(MENU_BTN_LEFT)));
    session.settle();
    let victim_serial = victim.last_press_serial().expect("victim press serial");

    attacker.show_window_menu(victim_serial, 10, 10);
    session.request(Request::Pointer(PointerAction::MoveTo {
        x: f64::from(attacker_info.x + 100),
        y: f64::from(attacker_info.y + 100),
    }));
    session.request(Request::Pointer(PointerAction::Release(MENU_BTN_LEFT)));
    session.settle();
    flush_shell_actions(&session, &shell, 2);
    assert_eq!(window_menu_count(&shell), 0, "stolen serial opened menu");
    assert_eq!(victim.button_releases(), 1, "victim lost pointer grab");

    session.click(attacker_info.x + 100, attacker_info.y + 100);
    session.settle();
    let attacker_serial = attacker.last_press_serial().expect("attacker press serial");
    attacker.show_window_menu(attacker_serial, 20, 30);
    wait_until(
        || window_menu_count(&shell) == 1,
        "valid serial opened menu",
    );
}

#[test]
fn window_menu_is_ignored_when_hidden_or_locked() {
    let (_dir, _bus, shell, session) = shell_session();
    let mut window = xdg::Window::new(session.connect(), "menu-app", (300, 200), false);
    window.listen_pointer();
    let id = session.wait_window("menu-app").id;
    session.move_window(id, 100, 100);
    session.settle();

    let info = session.window(id);
    session.click(info.x + 100, info.y + 100);
    session.settle();
    let serial = window.last_press_serial().expect("press serial");
    window.show_window_menu(serial, 20, 30);
    wait_until(|| window_menu_count(&shell) == 1, "initial menu shown");

    session.minimize(id, Switch::On);
    session.settle();
    window.show_window_menu(serial, 20, 30);
    flush_shell_actions(&session, &shell, 1);
    assert_eq!(window_menu_count(&shell), 1, "minimized window opened menu");

    session.minimize(id, Switch::Off);
    session.settle();
    let locker = Locker::lock(session.connect(), 0xC01C28);
    locker.wait_locked();
    window.show_window_menu(serial, 20, 30);
    flush_shell_actions(&session, &shell, 2);
    assert_eq!(window_menu_count(&shell), 1, "locked session opened menu");
    locker.unlock();
}

#[test]
fn a_popup_with_a_zero_size_anchor_rect_is_placed() {
    let session = Session::start();
    let mut window = xdg::Window::new(session.connect(), "point-menu", (300, 200), false);
    let id = session.wait_window("point-menu").id;
    session.move_window(id, 100, 100);
    session.settle();
    let popup = window.popup((40, 30, 0, 0), (100, 60), ConstraintAdjustment::empty());
    assert_eq!(window.placed(&popup), (40, 30, 100, 60));
    assert!(window.ended().is_none());
}
