mod support;

use std::time::{Duration, Instant};

use meridian::{
    control::{Request, Switch},
    settings::Animations,
};

use support::{BACKGROUND, BLUE, Decorations, RED, Session, Solid, assert_color, close_to, frame};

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
fn going_fullscreen_and_back_dips_to_black_with_the_window_in_place() {
    let session = Session::configured(|config| {
        config.desktop.animations = Animations {
            enabled: true,
            speed: 0.25,
            ..Animations::default()
        };
    });
    let (_client, window) = session.open_window(Solid::new("blue", 0x3060C0).size(300, 200));
    session.settle();
    let floating = frame(&window);
    let (width, height) = session.size;
    // Just beside the window, and the corner of the output farthest from
    // it: never one in the window's color without the other, as the
    // window only ever shows at either size.
    let near = (floating.0 + floating.2 + 6, floating.1 + floating.3 / 2);
    let far = if floating.0 + floating.2 / 2 > width / 2 {
        (4, 4)
    } else {
        (width - 4, height - 4)
    };
    let blue = |[red, green, blue]: [u8; 3]| blue > red + 40 && blue > green + 20;
    let dark = |pixel: [u8; 3]| pixel.iter().all(|&channel| channel < 0x30);
    for (switch, end) in [(Switch::On, [0x30, 0x60, 0xC0]), (Switch::Off, BACKGROUND)] {
        session.fullscreen(window.id, switch);
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut dipped = false;
        loop {
            let shot = session.screenshot();
            let (near, far) = (shot.pixel(near.0, near.1), shot.pixel(far.0, far.1));
            assert_eq!(blue(near), blue(far), "{switch:?}: between sizes");
            dipped |= dark(far);
            if dipped && close_to(far, end) {
                break;
            }
            assert!(Instant::now() < deadline, "{switch:?}: dipped {dipped}");
        }
    }
    session.settle();
    assert_eq!(frame(&session.window(window.id)), floating);
}

#[test]
fn going_fullscreen_and_back_is_black_at_once() {
    let session = Session::configured(|config| {
        config.desktop.animations = Animations {
            enabled: true,
            speed: 0.25,
            ..Animations::default()
        };
    });
    let (_client, window) = session.open_window(Solid::new("blue", 0x3060C0).size(300, 200));
    session.settle();
    let (width, height) = session.size;
    let dark = |pixel: [u8; 3]| pixel.iter().all(|&channel| channel < 0x30);
    for switch in [Switch::On, Switch::Off] {
        session.fullscreen(window.id, switch);
        let shot = session.screenshot();
        assert!(dark(shot.pixel(width - 4, height - 4)), "{switch:?}");
        session.settle();
    }
}

#[test]
fn the_fullscreen_key_dips_and_the_black_holds_after_a_quick_window() {
    let session = Session::configured(|config| {
        config.desktop.animations = Animations {
            enabled: true,
            speed: 0.25,
            ..Animations::default()
        };
    });
    let (_client, window) = session.open_window(Solid::new("blue", 0x3060C0).size(300, 200));
    session.focus(window.id);
    session.settle();
    let (width, height) = session.size;
    session.chord(&["Super_L", "f"]);
    // Long since the window took its new shape, and well short of the hold
    // at a quarter of the pace.
    std::thread::sleep(Duration::from_millis(600));
    let pixel = session.screenshot().pixel(width - 4, height - 4);
    assert!(pixel.iter().all(|&channel| channel < 0x08), "{pixel:?}");
}

#[test]
fn a_dip_lifts_once_the_window_took_its_new_size() {
    let session = Session::configured(|config| config.desktop.animations.enabled = true);
    let (_client, window) =
        session.open_window(Solid::new("blue", 0x3060C0).size(300, 200).lagging(40));
    session.settle();
    let floating = frame(&window);
    let (width, height) = session.size;
    let far = if floating.0 + floating.2 / 2 > width / 2 {
        (4, 4)
    } else {
        (width - 4, height - 4)
    };
    let dark = |pixel: [u8; 3]| pixel.iter().all(|&channel| channel < 0x30);
    let blue = |[red, green, blue]: [u8; 3]| blue > red + 40 && blue > green + 20;
    for switch in [Switch::On, Switch::Off] {
        session.fullscreen(window.id, switch);
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut dipped = false;
        loop {
            let shot = session.screenshot();
            let far = shot.pixel(far.0, far.1);
            let at = session.window(window.id);
            let sized = if switch == Switch::On {
                (at.width, at.height) == (width, height)
            } else {
                frame(&at) == floating
            };
            dipped |= dark(far);
            // Out of the dark only at the new size.
            assert!(
                !dipped || dark(far) || sized,
                "{switch:?}: lifted at {:?}",
                frame(&at)
            );
            if dipped && !dark(far) && sized && blue(far) == (switch == Switch::On) {
                break;
            }
            assert!(Instant::now() < deadline, "{switch:?}: dipped {dipped}");
        }
    }
}

#[test]
fn asked_to_stay_out_of_fullscreen_as_it_maximizes_a_window_does_not_dip() {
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
        assert!(!dark(shot.pixel(far.0, far.1)), "dipped");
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
    let image = session.shot(meridian::control::Shot::WindowAt(150, 180));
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
fn cascaded_a_window_past_the_edge_starts_again_at_the_top_left() {
    let session = cascading();
    let (width, height) = session.size;
    let (_first_client, first) = session.open_window(Solid::new("red", 0xFF0000).size(300, 200));
    session.move_window(first.id, width - 320, height - 260);
    session.settle();
    let (_second_client, second) = session.open_window(Solid::new("blue", 0x0000FF).size(300, 200));
    assert_eq!((second.x, second.y), (0, 0));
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
