use crate::support;
use meridian::{
    control::{Image, PointerAction, Request, Shot, Switch, WindowInfo},
    settings::{BorderGradient, ButtonLayout, TileGaps, WindowBorder},
};

use support::{
    BACKGROUND, Decorations, RED, Session, Solid, assert_color, close_to,
    displays::{self, Ask, Outcome},
    solid::Running,
};

const TITLEBAR: i32 = 40;
const CLOSE: i32 = 18 + 7;
const STEP: i32 = 14 + 9;
const BTN_LEFT: u32 = 0x110;

fn light(color: [u8; 3]) -> bool {
    color.iter().all(|&channel| channel >= 230)
}

fn background_or_shaded(color: [u8; 3]) -> bool {
    let [r, g, b] = color;
    r.abs_diff(g) <= 6 && g.abs_diff(b) <= 6 && r <= BACKGROUND[0] + 6
}

fn darker(color: [u8; 3], than: [u8; 3]) -> bool {
    color
        .iter()
        .zip(than)
        .all(|(&color, than)| u16::from(than) >= u16::from(color) + 12)
}

fn open(session: &Session, decorations: Decorations) -> (Running, WindowInfo) {
    session.open_window(
        Solid::new("solid", 0xFF0000)
            .decorations(decorations)
            .size(300, 200),
    )
}

fn at(image: &Image, window: &WindowInfo, dx: i32, dy: i32) -> [u8; 3] {
    let x = window.x + if dx >= 0 { dx } else { window.width + dx };
    let y = window.y + if dy >= 0 { dy } else { window.height + dy };
    image.pixel(x, y)
}

#[test]
fn a_server_side_frame_puts_a_titlebar_over_the_content() {
    let session = Session::start();
    let (_client, window) = open(&session, Decorations::Server);
    assert_eq!(window.height, 200 + TITLEBAR);
    let image = session.screenshot();
    assert!(light(at(&image, &window, window.width / 2, 4)));
    assert!(close_to(
        at(&image, &window, window.width / 2, TITLEBAR + 2),
        RED
    ));
}

#[test]
fn the_close_button_turns_red_under_the_pointer_and_pressed() {
    let session = Session::start();
    let (_client, window) = open(&session, Decorations::Server);
    // On the circle of Close, beside its symbol.
    let (dx, dy) = (-CLOSE - 5, TITLEBAR / 2);
    let circle = || at(&session.screenshot(), &window, dx, dy);
    let red = |[r, g, b]: [u8; 3]| r > g.saturating_add(80) && r > b.saturating_add(80);
    let point = |action| {
        session.request(Request::Pointer(action));
        session.settle();
    };
    let rest = circle();
    point(PointerAction::MoveTo {
        x: f64::from(window.x + window.width - CLOSE),
        y: f64::from(window.y + TITLEBAR / 2),
    });
    let under = circle();
    point(PointerAction::Press(BTN_LEFT));
    let pressed = circle();
    point(PointerAction::MoveTo {
        x: f64::from(window.x + window.width / 2),
        y: f64::from(window.y + 120),
    });
    point(PointerAction::Release(BTN_LEFT));
    assert!(!red(rest), "{rest:02x?} at rest");
    assert!(red(under), "{under:02x?} under the pointer");
    assert_eq!(pressed, under, "pressed");
    assert_eq!(circle(), rest, "let go off the button");
    assert_eq!(session.windows().len(), 1, "and not closed");
}

#[test]
fn a_server_side_frame_is_round_at_all_four_corners() {
    let session = Session::start();
    let (_client, window) = open(&session, Decorations::Server);
    let image = session.screenshot();
    for (dx, dy) in [(1, 1), (-2, 1)] {
        let corner = at(&image, &window, dx, dy);
        assert!(!light(corner), "{corner:02x?} at ({dx}, {dy})");
    }
    for (dx, dy) in [(1, -2), (-2, -2)] {
        let corner = at(&image, &window, dx, dy);
        assert!(!close_to(corner, RED), "{corner:02x?} at ({dx}, {dy})");
    }
    assert!(close_to(at(&image, &window, 15, -15), RED));
}

#[test]
fn a_window_s_corners_follow_the_corner_size() {
    let corner = |corner_scale: f32, simple_corners: bool| {
        let session = Session::configured(|config| {
            config.desktop.look.corner_scale = corner_scale;
            config.desktop.look.simple_corners = simple_corners;
        });
        let (_client, window) = open(&session, Decorations::Server);
        let image = session.screenshot();
        move |dx, dy| at(&image, &window, dx, dy)
    };
    let square = corner(0.0, false);
    assert!(close_to(square(0, -1), RED), "{:02x?}", square(0, -1));
    let round = corner(1.0, false);
    assert!(!close_to(round(1, -2), RED), "{:02x?}", round(1, -2));
    // Twice as round, the corner cuts in past where the default one ends.
    let rounder = corner(2.0, false);
    assert!(close_to(round(6, -6), RED), "{:02x?}", round(6, -6));
    assert!(!close_to(rounder(6, -6), RED), "{:02x?}", rounder(6, -6));
    // A circular arc meets the bottom edge sooner than the curve standing
    // for it, which bends on further along.
    let simple = corner(2.0, true);
    let row: Vec<_> = (16..48)
        .map(|dx| (simple(dx, -1), rounder(dx, -1)))
        .collect();
    assert!(
        row.iter()
            .any(|&(arc, curve)| close_to(arc, RED) && !close_to(curve, RED)),
        "{row:02x?}"
    );
    assert!(
        !row.iter()
            .any(|&(arc, curve)| close_to(curve, RED) && !close_to(arc, RED)),
        "{row:02x?}"
    );
}

#[test]
fn a_server_side_frame_casts_a_shadow() {
    let session = Session::start();
    let (_client, window) = open(&session, Decorations::Server);
    let below = session
        .screenshot()
        .pixel(window.x + window.width / 2, window.y + window.height + 3);
    assert!(darker(below, BACKGROUND), "{below:02x?}");
}

#[test]
fn a_window_drawing_no_frame_casts_a_shadow_too() {
    let session = Session::start();
    for decorations in [Decorations::Client, Decorations::Rounded] {
        let (_client, window) = open(&session, decorations);
        let below = session
            .screenshot()
            .pixel(window.x + window.width / 2, window.y + window.height + 3);
        assert!(darker(below, BACKGROUND), "{decorations:?}: {below:02x?}");
    }
}

#[test]
fn a_tiled_window_keeping_room_for_a_shadow_it_no_longer_draws_is_shaded() {
    let session = Session::start();
    let (_client, window) = session.open_window(
        Solid::new("solid", 0xFF0000)
            .decorations(Decorations::Client)
            .margin(20)
            .size(300, 200),
    );
    session.focus(window.id);
    session.chord(&["Super_L", "Left"]);
    session.settle();
    let tiled = session.window(window.id);
    let below = session
        .screenshot()
        .pixel(tiled.x + tiled.width / 2, tiled.y + tiled.height + 3);
    assert!(darker(below, BACKGROUND), "{below:02x?}");
}

#[test]
fn a_maximized_frame_is_square() {
    // Maximized for real: while windows tile at the edges, maximizing
    // tiles them over the screen with room around them.
    let session = Session::configured(|config| config.desktop.behaviour.edge_tiling = false);
    let (_client, window) = open(&session, Decorations::Server);
    session.maximize(window.id, Switch::On);
    session.settle();
    let (width, height) = session.size;
    let image = session.screenshot();
    assert!(light(image.pixel(0, 0)));
    assert!(light(image.pixel(width - 1, 0)));
    assert_color(&image, (0, height - 1), RED);
    assert_color(&image, (width - 1, height - 1), RED);
}

#[test]
fn a_tiled_frame_is_round_with_room_around_it() {
    let session = Session::start();
    let (_client, window) = open(&session, Decorations::Server);
    session.drag((window.x + window.width / 2, window.y + 20), (0, 300));
    session.settle();
    let (_, height) = session.size;
    let image = session.screenshot();
    // The room kept around tiles, shaded by the frame, and the frame's round
    // corner.
    assert!(!close_to(image.pixel(4, height / 2), RED));
    assert!(!close_to(image.pixel(9, 9), RED));
    assert_color(&image, (40, height / 2), RED);
}

#[test]
fn a_tiled_frame_without_room_around_it_is_square() {
    let session = Session::configured(|config| {
        config.desktop.behaviour.tile_gaps = TileGaps::default();
    });
    let (_client, window) = open(&session, Decorations::Server);
    session.drag((window.x + window.width / 2, window.y + 20), (0, 300));
    session.settle();
    let (width, height) = session.size;
    let image = session.screenshot();
    assert!(light(image.pixel(0, 0)));
    assert!(light(image.pixel(width / 2 - 1, 0)));
    assert_color(&image, (0, height - 1), RED);
    assert_color(&image, (width / 2 - 1, height - 1), RED);
}

#[test]
fn a_client_side_window_is_as_round_as_the_others() {
    // Maximized for real: while windows tile at the edges, maximizing
    // tiles them over the screen with room around them.
    let session = Session::configured(|config| config.desktop.behaviour.edge_tiling = false);
    let (_client, window) = open(&session, Decorations::Client);
    assert_eq!((window.width, window.height), (300, 200));
    let image = session.screenshot();
    for (dx, dy) in [(0, 0), (-1, 0), (0, -1), (-1, -1)] {
        let corner = at(&image, &window, dx, dy);
        assert!(
            background_or_shaded(corner),
            "{corner:02x?} at ({dx}, {dy})"
        );
    }
    for (dx, dy) in [(150, 0), (0, 100), (-1, 100), (150, -1)] {
        assert!(close_to(at(&image, &window, dx, dy), RED), "({dx}, {dy})");
    }

    session.maximize(window.id, Switch::On);
    session.settle();
    let (width, height) = session.size;
    let image = session.screenshot();
    assert_color(&image, (0, 0), RED);
    assert_color(&image, (width - 1, height - 1), RED);
}

#[test]
fn a_client_asking_for_its_own_frame_gets_no_titlebar() {
    let session = Session::start();
    let (_client, window) = open(&session, Decorations::ClientAsked);
    assert_eq!((window.width, window.height), (300, 200));
    assert!(close_to(at(&session.screenshot(), &window, 150, 4), RED));
}

#[test]
fn a_rounded_client_side_window_keeps_its_clear_corners() {
    let session = Session::start();
    let (_client, window) = open(&session, Decorations::Rounded);
    let image = session.screenshot();
    for (dx, dy) in [(0, 0), (-1, 0), (0, -1), (-1, -1)] {
        assert!(
            background_or_shaded(at(&image, &window, dx, dy)),
            "({dx}, {dy})"
        );
    }
    assert!(close_to(at(&image, &window, window.width / 2, 1), RED));
}

#[test]
fn the_titlebar_shows_its_buttons_and_title() {
    let session = Session::configured(|config| {
        config.desktop.look.buttons = ButtonLayout::parse("minimize:maximize,close");
    });
    let (_client, window) = open(&session, Decorations::Server);
    let image = session.screenshot();
    let middle = TITLEBAR / 2;
    let bar = at(&image, &window, window.width / 2, 4);
    let (close, maximize, minimize) = (-CLOSE, -CLOSE - STEP, CLOSE);
    for center in [close, maximize, minimize] {
        let circle = at(&image, &window, center + 5, middle);
        assert!(
            darker(circle, bar),
            "{circle:02x?} on {bar:02x?} at {center}"
        );
        assert!(!darker(at(&image, &window, center, middle - 10), circle));
        let symbol = (-4..4)
            .flat_map(|dy| (-4..4).map(move |dx| (dx, dy)))
            .filter(|&(dx, dy)| darker(at(&image, &window, center + dx, middle + dy), circle))
            .count();
        assert!(symbol > 2, "no symbol at {center}");
    }
    let circle = at(&image, &window, close + 5, middle);
    let title = |from: i32, to: i32| {
        (from..to).any(|x| (-6..6).any(|dy| darker(at(&image, &window, x, middle + dy), circle)))
    };
    // After minimize and the room beside it, not across the middle.
    assert!(title(CLOSE + 15, CLOSE + 60), "no title after the buttons");
    assert!(!title(window.width / 2, window.width / 2 + 60));
}

fn icon_shape(session: &Session, theme: &str) -> Vec<bool> {
    session.change_settings(|desktop| theme.clone_into(&mut desktop.look.icon_theme));
    session.settle();
    let window = session.windows()[0].clone();
    let image = session.screenshot();
    let (x, y) = (window.width - CLOSE, TITLEBAR / 2);
    let circle = at(&image, &window, x - 5, y);
    (-4..4)
        .flat_map(|dy| (-4..4).map(move |dx| (dx, dy)))
        .map(|(dx, dy)| darker(at(&image, &window, x + dx, y + dy), circle))
        .collect()
}

#[test]
fn titlebar_buttons_are_drawn_for_meridian_whatever_the_icon_theme() {
    let session = Session::start();
    let (_client, _window) = open(&session, Decorations::Server);
    let adwaita = icon_shape(&session, "Adwaita");
    assert!(adwaita.iter().filter(|&&dark| dark).count() > 2, "no icon");
    for theme in ["breeze", "no-such-theme"] {
        assert_eq!(icon_shape(&session, theme), adwaita, "{theme}");
    }
}

#[test]
fn the_outline_of_a_frame_is_one_pixel_of_the_output_when_it_is_scaled() {
    let session = Session::start();
    let name = session.outputs()[0].name.clone();
    let scaled = Ask {
        scale: Some(2.0),
        ..Ask::default()
    };
    assert_eq!(
        displays::configure(session.connect(), &name, &scaled, false),
        Outcome::Succeeded
    );
    let (_client, window) = open(&session, Decorations::Server);
    session.settle();
    let image = session.shot(Shot::Output(name));
    let x = 2 * (window.x + window.width / 2);
    let below = 2 * (window.y + window.height);
    let (line, next) = (image.pixel(x, below)[0], image.pixel(x, below + 1)[0]);
    assert!(
        line + 6 <= next,
        "the first pixel out of the frame is its outline, {line} then {next}"
    );
}

const GREEN: [u8; 3] = [0x00, 0xFF, 0x00];

fn plain(color: [f32; 4]) -> BorderGradient {
    BorderGradient {
        start: color,
        end: color,
        angle: 0.0,
    }
}

fn bordered(width: i32, colored: bool) -> Session {
    Session::configured(|config| {
        config.desktop.look.border = Some(WindowBorder {
            width,
            colors: colored.then(|| [plain([0.0, 1.0, 0.0, 1.0]), plain([0.0, 0.0, 1.0, 1.0])]),
        });
    })
}

#[test]
fn a_border_of_the_width_set_lies_around_the_focused_window() {
    let session = bordered(2, true);
    let (_client, window) = open(&session, Decorations::Server);
    session.settle();
    let window = session.window(window.id);
    let image = session.screenshot();
    let (middle, bottom) = (window.x + window.width / 2, window.y + window.height);
    assert_color(&image, (middle, bottom), GREEN);
    assert_color(&image, (middle, bottom + 1), GREEN);
    assert!(!close_to(image.pixel(middle, bottom + 2), GREEN));
    assert_color(&image, (window.x - 1, window.y + window.height / 2), GREEN);
    assert_color(&image, (middle, bottom - 1), RED);
}

#[test]
fn the_other_windows_take_their_own_border() {
    let session = bordered(1, true);
    let (_first_client, first) = open(&session, Decorations::Server);
    session.move_window(first.id, 40, 40);
    let (_second_client, second) = open(&session, Decorations::Server);
    session.move_window(second.id, 500, 300);
    session.settle();
    let first = session.window(first.id);
    let image = session.screenshot();
    let below = (first.x + first.width / 2, first.y + first.height);
    assert!(!first.focused);
    assert_color(&image, below, [0x00, 0x00, 0xFF]);
}

fn below_a_window(border: bool) -> [u8; 3] {
    let session = Session::configured(|config| {
        config.desktop.look.border = border.then_some(WindowBorder {
            width: 1,
            colors: None,
        });
    });
    let (_client, window) = open(&session, Decorations::Server);
    session.settle();
    let window = session.window(window.id);
    session
        .screenshot()
        .pixel(window.x + window.width / 2, window.y + window.height)
}

#[test]
fn the_neutral_border_is_a_faint_grey_in_the_light_style() {
    let (line, shaded) = (below_a_window(true), below_a_window(false));
    let [r, g, b] = line;
    assert!(r.abs_diff(g) <= 2 && g.abs_diff(b) <= 2, "grey: {line:?}");
    // A little darker than the shadow there alone.
    assert!(darker(line, shaded), "{line:?} over {shaded:?}");
    assert!(r + 0x30 > shaded[0], "faint: {line:?} over {shaded:?}");
}

#[test]
fn a_tile_is_made_smaller_for_its_border_to_fit_its_place() {
    let session = bordered(2, true);
    let (_client, window) = open(&session, Decorations::Server);
    session.drag((window.x + window.width / 2, window.y + 20), (0, 300));
    session.settle();
    let (width, height) = session.size;
    let window = session.window(window.id);
    assert_eq!(
        (window.x, window.y, window.width, window.height),
        (10, 10, (width - 16) / 2 - 4 - 4, height - 20)
    );
    assert_color(&session.screenshot(), (8, height / 2), GREEN);
}

#[test]
fn a_square_tile_has_no_border_and_fills_its_place() {
    let session = Session::configured(|config| {
        config.desktop.behaviour.tile_gaps = TileGaps::default();
        config.desktop.look.border = Some(WindowBorder {
            width: 2,
            colors: Some([plain([0.0, 1.0, 0.0, 1.0]); 2]),
        });
    });
    let (_client, window) = open(&session, Decorations::Server);
    session.drag((window.x + window.width / 2, window.y + 20), (0, 300));
    session.settle();
    let (width, height) = session.size;
    let window = session.window(window.id);
    assert_eq!(
        (window.x, window.y, window.width, window.height),
        (0, 0, width / 2, height)
    );
    assert_color(&session.screenshot(), (width / 2 - 1, height - 1), RED);
}

#[test]
fn nothing_shows_between_a_round_corner_and_its_border() {
    let session = bordered(1, true);
    let (_client, window) = open(&session, Decorations::Server);
    session.settle();
    let window = session.window(window.id);
    let image = session.screenshot();
    let corner = (window.x + window.width - 1, window.y + window.height - 1);
    let across: Vec<[u8; 3]> = (0..24)
        .map(|back| image.pixel(corner.0 - back, corner.1 - back))
        .rev()
        .take_while(|&[red, green, _]| red >= green)
        .collect();
    assert!(across.first() == Some(&[0xFF, 0, 0]), "{across:?}");
    assert!(across.iter().all(|&[_, _, blue]| blue <= 2), "{across:?}");
}
