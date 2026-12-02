#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use std::num::NonZeroU32;

use meridian::control::{Switch, WindowInfo};
use meridian::geometry::Size;
use meridian_canvas::{Contrast, Edit, Glass, NodeData, NodeId, Rect};
use meridian_renderer::glass::pane::Bend;
use wayland_client::protocol::wl_surface::WlSurface;

use support::{
    Heard, Session, Solid, blur,
    canvas::Painted,
    close_to,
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

fn pane(painted: &mut Painted, at: (f32, f32), radii: [f32; 4], contrast: Contrast) {
    let id = NodeId(NonZeroU32::new(1).unwrap());
    let size = if at == (0.0, 0.0) {
        (300, 200)
    } else {
        (800, 500)
    };
    painted.edit(&[
        Edit::Size {
            width: size.0,
            height: size.1,
        },
        Edit::Node {
            id,
            node: NodeData::Glass(Glass {
                rect: Rect {
                    x: at.0,
                    y: at.1,
                    width: 300.0,
                    height: 200.0,
                },
                radii,
                opacity: 1.0,
                contrast,
                frost: 4,
                fade: 0.0,
            }),
        },
        Edit::Root(Some(id)),
    ]);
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

    fn glass_at(&self, x: i32, contrast: Contrast) -> Painted {
        self.glass_rounded(x, [30.0; 4], contrast)
    }

    fn bending_outward(&self) {
        self.session
            .change_settings(|desktop| desktop.glass_optics.bend = Bend::Outward);
    }

    fn glass_rounded(&self, x: i32, radii: [f32; 4], contrast: Contrast) -> Painted {
        let mut painted = Painted::at_top_left(self.session.connect(), (800, 500));
        pane(&mut painted, (x as f32, 150.0), radii, contrast);
        self.session.settle();
        painted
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
    behind
        .session
        .change_settings(|desktop| desktop.glass_optics.clarity = 0.0);
    let _glass = behind.glass_at(300, Contrast::None);
    let frosted = behind.session.screenshot().pixel(386, 250);
    behind
        .session
        .change_settings(|desktop| desktop.glass_optics.clarity = 1.0);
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
fn the_edge_shows_what_lies_further_in() {
    let behind = Behind::start();
    behind
        .session
        .change_settings(|desktop| desktop.glass_optics.refraction = 1.0);
    let _glass = behind.glass_at(385, Contrast::None);
    let bent = behind.session.screenshot().pixel(386, 250);
    behind
        .session
        .change_settings(|desktop| desktop.glass_optics.refraction = 0.0);
    let straight = behind.session.screenshot().pixel(386, 250);
    assert!(
        bent[2] > straight[2].saturating_add(8) && bent[0] < straight[0],
        "the edge shows no more of the blue further in: {bent:02x?}, straight {straight:02x?}"
    );
}

#[test]
fn the_edge_bent_outward_compresses_what_lies_outside_into_the_rim() {
    let behind = Behind::start();
    behind.bending_outward();
    let _glass = behind.glass_at(402, Contrast::None);
    let shot = behind.session.screenshot();
    let edge = shot.pixel(403, 250);
    assert!(
        edge[0] > edge[2],
        "the edge shows only the blue under it: {edge:02x?}"
    );
    // Past the band along the edge, what is behind shows where it is.
    let inside = shot.pixel(420, 250);
    assert!(
        inside[2] > inside[0],
        "the bend reaches too far in: {inside:02x?}"
    );
    // Moving the blue window left over the red outside the pane updates the
    // bent rim even though the border moved outside the pane itself.
    behind.session.move_window(behind.blue.id, 360, 0);
    behind.session.settle();
    wait_until(
        || {
            let now = behind.session.screenshot().pixel(403, 250);
            now[2] > now[0]
        },
        "the bent edge updating when what lies outside it changes",
    );
}

#[test]
fn glass_set_to_no_refraction_shows_what_is_under_its_edge() {
    let behind = Behind::start();
    behind
        .session
        .change_settings(|desktop| desktop.glass_optics.refraction = 0.0);
    let _glass = behind.glass_at(402, Contrast::None);
    let edge = behind.session.screenshot().pixel(403, 250);
    assert!(edge[2] > edge[0], "the edge still bends: {edge:02x?}");
}

#[test]
fn glass_at_the_edge_of_the_display_bends_nothing_there() {
    let behind = Behind::start();
    // Blue along the left edge, red further in.
    behind.session.move_window(behind.blue.id, -385, 0);
    behind.session.settle();
    let _glass = behind.glass_at(0, Contrast::None);
    let bent = behind.session.screenshot().pixel(2, 250);
    behind
        .session
        .change_settings(|desktop| desktop.glass_optics.refraction = 0.0);
    let straight = behind.session.screenshot().pixel(2, 250);
    assert!(
        close_to(bent, straight),
        "the edge at the display's bends: {bent:02x?}, not {straight:02x?}"
    );
}

#[test]
fn an_apps_blur_bends_nothing_along_its_edge() {
    let behind = Behind::start();
    behind.bending_outward();
    let (_client, surface) = behind.terminal_at(402);
    let _blurred = blur::blur_behind(&surface, (0, 0, 300, 200));
    behind.session.settle();
    let edge = behind.session.screenshot().pixel(404, 250);
    assert!(edge[2] > edge[0], "the edge bends: {edge:02x?}");
}

/// Where both corners at its left flare, they go past its top and bottom,
/// along the edge it hangs from there.
#[test]
fn flares_at_both_corners_of_a_side_reach_along_it() {
    let behind = Behind::start();
    let _glass = behind.glass_rounded(398, [-30.0, 30.0, 30.0, -30.0], Contrast::None);
    let shot = behind.session.screenshot();
    let flare = shot.pixel(401, 149);
    assert!(
        mixed(flare),
        "red and blue do not run into each other under the flare: {flare:02x?}"
    );
    assert!(
        !mixed(shot.pixel(390, 151)),
        "the flare reaches past the side"
    );
    assert!(!mixed(shot.pixel(401, 110)), "the flare reaches too far up");
}

#[test]
fn a_side_beside_a_flare_bends_nothing() {
    let behind = Behind::start();
    behind.bending_outward();
    let _glass = behind.glass_rounded(402, [-30.0, -30.0, 30.0, 30.0], Contrast::None);
    let edge = behind.session.screenshot().pixel(404, 195);
    assert!(edge[2] > edge[0], "the side bends: {edge:02x?}");
}

#[test]
fn a_flared_corner_reaches_past_the_side_along_its_edge() {
    let behind = Behind::start();
    let _glass = behind.glass_rounded(410, [-30.0, -30.0, 30.0, 30.0], Contrast::None);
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
    let mut glass = Painted::window(behind.session.connect(), "glass", 0);
    pane(&mut glass, (0.0, 0.0), [30.0; 4], Contrast::None);
    let window = behind
        .session
        .windows()
        .into_iter()
        .find(|window| window.app_id == "glass")
        .unwrap();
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
fn glass_moved_away_shows_what_is_behind_it_there() {
    let behind = Behind::start();
    let mut glass = behind.glass_at(40, Contrast::None);
    let red = behind.session.screenshot().pixel(190, 250);
    assert!(close_to(red, rgb(RED)), "{red:02x?}");
    pane(&mut glass, (460.0, 150.0), [30.0; 4], Contrast::None);
    behind.session.settle();
    let blue = behind.session.screenshot().pixel(610, 250);
    assert!(close_to(blue, rgb(BLUE)), "{blue:02x?}");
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
    let mut glass = Painted::at_top_left(session.connect(), (800, 500));
    pane(&mut glass, (250.0, 150.0), [30.0; 4], Contrast::Light);
    session.settle();
    let color = session.screenshot().pixel(400, 250);
    assert!(
        color[2] > color[0].max(color[1]) + 0x30,
        "{color:02x?} is washed out"
    );
}

/// A color already colourful is not made so much more so that its least
/// colors go to black: a natural green stays a green with some red and
/// blue in it.
#[test]
fn light_glass_keeps_a_colourful_backdrop_from_turning_garish() {
    let session = Session::configured(|config| config.output_size = Some(Size::from((800, 500))));
    let (_grass, window) = session.open_window(
        Solid::new("grass", 0x2D_A541)
            .decorations(Decorations::Client)
            .size(800, 500),
    );
    session.move_window(window.id, 0, 0);
    let mut glass = Painted::at_top_left(session.connect(), (800, 500));
    pane(&mut glass, (250.0, 150.0), [30.0; 4], Contrast::Light);
    session.settle();
    let color = session.screenshot().pixel(400, 250);
    assert!(
        color[0] > 0x20 && color[2] > 0x20 && color[1] > color[0].max(color[2]) + 0x30,
        "{color:02x?} is not a natural green"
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
    let mut glass = Painted::at_top_left(session.connect(), (800, 500));
    pane(&mut glass, (300.0, 150.0), [30.0; 4], Contrast::None);
    session.settle();
    // Half the light, encoded, is well above half the value.
    let middle = session.screenshot().pixel(400, 250);
    assert!(
        middle.iter().all(|&channel| (160..=205).contains(&channel)),
        "{middle:?}"
    );
}
