mod support;

use meridian::{
    control::{Image, PointerAction, Request, Shot, Switch, WindowInfo},
    settings::{ButtonLayout, TileGaps},
};

use support::{
    BACKGROUND, Decorations, RED, Session, Solid, assert_color, close_to,
    displays::{self, Ask, Outcome},
    solid::Running,
};

const TITLEBAR: i32 = 40;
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
fn a_titlebar_button_stands_out_under_the_pointer_and_more_when_pressed() {
    let session = Session::start();
    let (_client, window) = open(&session, Decorations::Server);
    // On the disc under Close, beside its icon.
    let (dx, dy) = (-30, TITLEBAR / 2);
    let disc = || at(&session.screenshot(), &window, dx, dy)[0];
    let point = |action| {
        session.request(Request::Pointer(action));
        session.settle();
    };
    let rest = disc();
    point(PointerAction::MoveTo {
        x: f64::from(window.x + window.width - 20),
        y: f64::from(window.y + TITLEBAR / 2),
    });
    let under = disc();
    point(PointerAction::Press(BTN_LEFT));
    let pressed = disc();
    point(PointerAction::MoveTo {
        x: f64::from(window.x + window.width / 2),
        y: f64::from(window.y + 120),
    });
    point(PointerAction::Release(BTN_LEFT));
    assert!(
        under + 4 <= rest,
        "{rest} at rest, {under} under the pointer"
    );
    assert!(pressed + 8 <= under, "{under} under it, {pressed} pressed");
    assert_eq!(disc(), rest, "let go off the button");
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
    // Slots are 28 wide from 6 in, 4 apart; icons sit in a 16 px box.
    let (close, maximize, minimize) = (-(6 + 14), -(6 + 28 + 4 + 14), 6 + 14);
    for center in [close, maximize, minimize] {
        let ring = at(&image, &window, center, middle - 10);
        assert!(
            darker(ring, bar),
            "{ring:02x?} under {bar:02x?} at {center}"
        );
        assert!(!darker(at(&image, &window, center, middle - 14), ring));
    }
    let ring = at(&image, &window, close, middle - 10);
    let glyphs = [
        (close, middle),
        (maximize - 4, middle - 3),
        (minimize, middle + 2),
    ];
    for (x, y) in glyphs {
        let glyph = at(&image, &window, x, y);
        assert!(darker(glyph, ring), "{glyph:02x?} at ({x}, {y})");
    }
    let title =
        (-30..30).any(|dx| darker(at(&image, &window, window.width / 2 + dx, middle), ring));
    assert!(title, "no title across the middle of the bar");
}

fn icon_shape(session: &Session, theme: &str) -> Vec<bool> {
    session.change_settings(|desktop| theme.clone_into(&mut desktop.look.icon_theme));
    session.settle();
    let window = session.windows()[0].clone();
    let image = session.screenshot();
    let (x, y) = (window.width - 6 - 14, TITLEBAR / 2);
    let ring = at(&image, &window, x - 10, y);
    (-8..8)
        .flat_map(|dy| (-8..8).map(move |dx| (dx, dy)))
        .map(|(dx, dy)| darker(at(&image, &window, x + dx, y + dy), ring))
        .collect()
}

#[test]
fn titlebar_buttons_take_their_icons_from_the_icon_theme() {
    let session = Session::start();
    let (_client, _window) = open(&session, Decorations::Server);
    let adwaita = icon_shape(&session, "Adwaita");
    let breeze = icon_shape(&session, "breeze");
    let none = icon_shape(&session, "no-such-theme");
    for shape in [&adwaita, &breeze, &none] {
        assert!(shape.iter().filter(|&&dark| dark).count() > 10, "no icon");
    }
    assert_ne!(adwaita, breeze);
    assert_ne!(adwaita, none, "the theme's icon is its own glyph");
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
