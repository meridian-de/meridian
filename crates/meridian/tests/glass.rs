#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

mod support;

use meridian::control::{Switch, WindowInfo};
use meridian::geometry::Size;
use wayland_client::protocol::wl_surface::WlSurface;

use support::{
    Heard, Session, Solid, blur, close_to,
    glass::meridian_glass_v1::Contrast,
    solid::{Decorations, Running},
    wait_until,
};

const RED: u32 = 0xE0_2020;
const BLUE: u32 = 0x20_40E0;

fn rgb(color: u32) -> [u8; 3] {
    let [_, r, g, b] = color.to_be_bytes();
    [r, g, b]
}

fn luminance(color: [u8; 3]) -> f64 {
    (0.2126 * f64::from(color[0]) + 0.7152 * f64::from(color[1]) + 0.0722 * f64::from(color[2]))
        / 255.0
}

fn mixed(color: [u8; 3]) -> bool {
    let red = rgb(RED);
    color[0] > 0x40 && color[2] > 0x60 && color.iter().zip(red).any(|(&a, b)| a.abs_diff(b) > 20)
}

struct Behind {
    session: Session,
    _clients: Vec<Running>,
    blue: WindowInfo,
}

impl Behind {
    fn start() -> Self {
        let session =
            Session::configured(|config| config.output_size = Some(Size::from((800, 500))));
        let mut clients = Vec::new();
        let mut placed = Vec::new();
        for (name, color, x) in [("red", RED, 0), ("blue", BLUE, 400)] {
            let (client, window) = session.open_window(
                Solid::new(name, color)
                    .decorations(Decorations::Client)
                    .size(400, 500),
            );
            session.move_window(window.id, x, 0);
            clients.push(client);
            placed.push(window);
        }
        Self {
            session,
            _clients: clients,
            blue: placed.pop().unwrap(),
        }
    }

    fn glass_at(&self, x: i32, contrast: Contrast) -> Running {
        let (client, window) = self.session.open_window(
            Solid::new("glass", 0)
                .tint(0)
                .glass(30)
                .contrast(contrast)
                .decorations(Decorations::Client)
                .size(300, 200),
        );
        self.session.move_window(window.id, x, 150);
        self.session.settle();
        client
    }
}

#[test]
fn what_is_behind_shows_blurred() {
    let behind = Behind::start();
    let _glass = behind.glass_at(300, Contrast::None);
    let shot = behind.session.screenshot();
    for x in [398, 403] {
        let color = shot.pixel(x, 250);
        assert!(
            mixed(color),
            "red and blue do not run into each other under the glass: {color:02x?}"
        );
    }
    // Beside the glass the edge stays sharp, blue's shadow on the red.
    assert!(!mixed(shot.pixel(398, 100)));
    assert!(close_to(shot.pixel(403, 100), rgb(BLUE)));
}

impl Behind {
    fn terminal_at(&self, x: i32) -> (Running, WlSurface) {
        let (client, window) = self.session.open_window(
            Solid::new("terminal", 0)
                .tint(0)
                .decorations(Decorations::Client)
                .size(300, 200)
                .with_input(),
        );
        self.session.move_window(window.id, x, 150);
        let Heard::Opened { surface, .. } = client
            .heard()
            .wait_for("a window", |heard| matches!(heard, Heard::Opened { .. }))
        else {
            unreachable!()
        };
        (client, surface)
    }
}

#[test]
fn an_app_asking_for_what_is_behind_blurred_gets_it_until_it_lets_go() {
    let behind = Behind::start();
    let (_client, surface) = behind.terminal_at(300);
    let blurred = blur::blur_behind(&surface, (0, 0, 300, 200));
    behind.session.settle();
    let shot = behind.session.screenshot();
    for x in [398, 403] {
        let color = shot.pixel(x, 250);
        assert!(
            mixed(color),
            "red and blue do not run into each other behind the window: {color:02x?}"
        );
    }

    blurred.destroy();
    behind.session.settle();
    let shot = behind.session.screenshot();
    for x in [398, 403] {
        let shown = shot.pixel(x, 250);
        assert!(!mixed(shown), "still blurred: {shown:02x?}");
    }
}

#[test]
fn a_blur_reaches_no_further_than_its_surface() {
    let behind = Behind::start();
    let (_client, surface) = behind.terminal_at(450);
    let _blurred = blur::blur_behind(&surface, (-100, 0, 400, 200));
    behind.session.settle();
    let shot = behind.session.screenshot();
    for x in [398, 403] {
        let shown = shot.pixel(x, 250);
        assert!(!mixed(shown), "blurred beside the window: {shown:02x?}");
    }
}

#[test]
fn a_surface_blurred_behind_may_have_glass_too_but_once_and_stays_blurred_without() {
    let behind = Behind::start();
    let (_client, surface) = behind.terminal_at(300);
    let mut blurred = blur::blur_behind(&surface, (0, 0, 300, 200));
    let error = blurred.add_glass();
    assert!(error.is_none(), "{error:?}");
    blurred.drop_glass();
    behind.session.settle();
    let shot = behind.session.screenshot();
    for x in [398, 403] {
        let color = shot.pixel(x, 250);
        assert!(mixed(color), "unblurred with the glass: {color:02x?}");
    }
    assert!(blurred.add_glass().is_none(), "glass given again refused");
    let error = blurred.add_glass().expect("a second glass refused");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("meridian_glass_manager_v1", 0)
    );
}

#[test]
fn a_surface_has_one_background_effect_at_a_time() {
    let behind = Behind::start();
    let (_client, surface) = behind.terminal_at(300);
    let mut blurred = blur::blur_behind(&surface, (0, 0, 300, 200));
    let error = blurred.again().expect("the second effect refused");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("ext_background_effect_manager_v1", 0)
    );
}

#[test]
fn a_background_effect_may_be_destroyed_after_its_surface_but_not_set() {
    let behind = Behind::start();
    let (_client, surface) = behind.terminal_at(300);
    let error = blur::outlive_surface(&surface, false);
    assert!(error.is_none(), "{error:?}");
    let error = blur::outlive_surface(&surface, true).expect("the client ended");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("ext_background_effect_surface_v1", 0)
    );
}

#[test]
fn clearer_glass_blurs_less_but_still_blurs() {
    let behind = Behind::start();
    let _glass = behind.glass_at(300, Contrast::None);
    let frosted = behind.session.screenshot().pixel(386, 250);
    behind
        .session
        .change_settings(|desktop| desktop.glass_clarity = 1.0);
    let mut clear = frosted;
    wait_until(
        || {
            clear = behind.session.screenshot().pixel(386, 250);
            clear[2] + 0x10 < frosted[2]
        },
        "less of the blue beside it blurred into the red",
    );
    let edge = behind.session.screenshot().pixel(398, 250);
    assert!(mixed(edge), "clearest glass does not blur: {edge:02x?}");
}

#[test]
fn the_corners_are_round() {
    let behind = Behind::start();
    let _glass = behind.glass_at(405, Contrast::None);
    let shot = behind.session.screenshot();
    assert!(close_to(shot.pixel(500, 250), rgb(BLUE)));
    // Past its round corner what is behind shows as it is.
    assert!(
        close_to(shot.pixel(406, 151), rgb(BLUE)),
        "the corners are not round"
    );
}

#[test]
fn a_flared_corner_reaches_past_the_side_along_its_edge() {
    let behind = Behind::start();
    let (_glass, window) = behind.session.open_window(
        Solid::new("glass", 0)
            .tint(0)
            .glass_corners([-30, -30, 30, 30])
            .decorations(Decorations::Client)
            .size(300, 200),
    );
    behind.session.move_window(window.id, 410, 150);
    behind.session.settle();
    let shot = behind.session.screenshot();
    let flare = shot.pixel(398, 151);
    assert!(
        mixed(flare),
        "red and blue do not run into each other under the flare: {flare:02x?}"
    );
    assert!(
        !mixed(shot.pixel(398, 190)),
        "the flare reaches down the side"
    );
}

#[test]
fn the_blur_follows_what_moves_behind() {
    let behind = Behind::start();
    let _glass = behind.glass_at(300, Contrast::None);
    behind.session.move_window(behind.blue.id, 500, 0);
    behind.session.settle();
    // The plain background, which is light gray, is where blue was.
    wait_until(
        || behind.session.screenshot().pixel(450, 250)[0] > 0xA0,
        "the glass letting go of the blue that moved away",
    );
}

#[test]
fn glass_that_comes_again_shows_what_is_behind_now() {
    let behind = Behind::start();
    let (glass, window) = behind.session.open_window(
        Solid::new("glass", 0)
            .tint(0)
            .glass(30)
            .decorations(Decorations::Client)
            .size(300, 200),
    );
    behind.session.move_window(window.id, 300, 150);
    behind.session.settle();
    behind.session.minimize(window.id, Switch::On);
    behind.session.settle();
    behind.session.move_window(behind.blue.id, 500, 0);
    behind.session.minimize(window.id, Switch::Off);
    behind.session.settle();
    // The plain background, light gray, shows where blue was.
    wait_until(
        || behind.session.screenshot().pixel(450, 250)[0] > 0xA0,
        "the glass showing what is behind it now",
    );
    drop(glass);
}

#[test]
fn dark_glass_keeps_what_is_behind_dark_enough() {
    let behind = Behind::start();
    // Over red and the light gray background: bright on the whole.
    behind.session.move_window(behind.blue.id, 700, 0);
    let _glass = behind.glass_at(300, Contrast::Dark);
    let color = behind.session.screenshot().pixel(500, 250);
    assert!(
        luminance(color) < 0.5,
        "{color:02x?} is too bright for light text over it"
    );
}

#[test]
fn light_glass_keeps_what_is_behind_light_enough() {
    let behind = Behind::start();
    let _glass = behind.glass_at(300, Contrast::Light);
    let color = behind.session.screenshot().pixel(500, 250);
    assert!(
        luminance(color) > 0.45,
        "{color:02x?} is too dark for dark text over it"
    );
}

#[test]
fn light_glass_over_a_dark_window_still_reads_light() {
    let behind = Behind::start();
    let (_dark_client, dark) = behind.session.open_window(
        Solid::new("dark", 0x10_1010)
            .decorations(Decorations::Client)
            .size(800, 500),
    );
    behind.session.move_window(dark.id, 0, 0);
    let _glass = behind.glass_at(300, Contrast::Light);
    let color = behind.session.screenshot().pixel(450, 250);
    assert!(
        luminance(color) > 0.55,
        "{color:02x?} is a grey, not light glass"
    );
}

#[test]
fn light_glass_keeps_the_color_of_what_is_behind() {
    let session = Session::configured(|config| config.output_size = Some(Size::from((800, 500))));
    // A dim blue, as a dusk wallpaper has, with room to be brightened.
    let (_dusk, window) = session.open_window(
        Solid::new("dusk", 0x28_3070)
            .decorations(Decorations::Client)
            .size(800, 500),
    );
    session.move_window(window.id, 0, 0);
    let (_glass, pane) = session.open_window(
        Solid::new("glass", 0)
            .tint(0)
            .glass(30)
            .contrast(Contrast::Light)
            .decorations(Decorations::Client)
            .size(300, 200),
    );
    session.move_window(pane.id, 250, 150);
    session.settle();
    let color = session.screenshot().pixel(400, 250);
    assert!(
        color[2] > color[0].max(color[1]) + 0x30,
        "{color:02x?} is washed out"
    );
}

#[test]
fn dark_glass_keeps_the_color_of_what_is_behind() {
    let behind = Behind::start();
    // All blue under it.
    let _glass = behind.glass_at(450, Contrast::Dark);
    let color = behind.session.screenshot().pixel(600, 250);
    assert!(
        color[2] > color[0].max(color[1]) + 0x30,
        "{color:02x?} is no longer blue"
    );
}

#[test]
fn glass_without_contrast_leaves_it_be() {
    let behind = Behind::start();
    let _glass = behind.glass_at(300, Contrast::None);
    assert!(close_to(
        behind.session.screenshot().pixel(500, 250),
        rgb(BLUE)
    ));
}

#[test]
fn black_meeting_white_blurs_to_the_light_between_them() {
    let session = Session::configured(|config| config.output_size = Some(Size::from((800, 500))));
    let mut clients = Vec::new();
    for (name, color, x) in [("black", 0x00_0000, 0), ("white", 0xFF_FFFF, 400)] {
        let (client, window) = session.open_window(
            Solid::new(name, color)
                .decorations(Decorations::Client)
                .size(400, 500),
        );
        session.move_window(window.id, x, 0);
        clients.push(client);
    }
    let (_glass, window) = session.open_window(
        Solid::new("glass", 0)
            .tint(0)
            .glass(30)
            .decorations(Decorations::Client)
            .size(300, 200),
    );
    session.move_window(window.id, 300, 150);
    session.settle();
    // Half the light, encoded, is well above half the value.
    let middle = session.screenshot().pixel(400, 250);
    assert!(
        middle.iter().all(|&channel| (160..=205).contains(&channel)),
        "{middle:?}"
    );
}
