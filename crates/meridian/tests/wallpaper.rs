#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

use crate::support;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use meridian::{
    config::BackendKind,
    control::{Request, Response, Shot},
    settings::{Placement, Shading, Wallpaper},
};
use tempfile::TempDir;
use wayland_client::protocol::wl_output::Transform;

use support::{Session, displays, wait_until, write_png};

const PRIMARY: [u8; 3] = [0x10, 0x20, 0x30];
const SECONDARY: [u8; 3] = [0xF0, 0xE0, 0xD0];
const RED: [u8; 3] = [0xFF, 0x00, 0x00];
const BLUE: [u8; 3] = [0x00, 0x00, 0xFF];

fn rgba([r, g, b]: [u8; 3]) -> [f32; 4] {
    let channel = |value: u8| f32::from(value) / 255.0;
    [channel(r), channel(g), channel(b), 1.0]
}

struct Desk {
    session: Session,
    pictures: TempDir,
    width: i32,
    height: i32,
}

impl Desk {
    fn new() -> Self {
        Self::on(Session::start())
    }

    fn on(session: Session) -> Self {
        let (width, height) = session.size;
        let desk = Self {
            session,
            pictures: tempfile::tempdir().unwrap(),
            width,
            height,
        };
        desk.set(|wallpaper| {
            wallpaper.primary = rgba(PRIMARY);
            wallpaper.secondary = rgba(SECONDARY);
        });
        desk
    }

    fn set(&self, change: impl FnOnce(&mut Wallpaper)) {
        self.session
            .change_settings(|desktop| change(&mut desktop.look.wallpaper));
    }

    fn picture(
        &self,
        name: &str,
        width: u32,
        height: u32,
        pixel: impl Fn(u32, u32) -> [u8; 4],
    ) -> PathBuf {
        let path = self.pictures.path().join(name);
        write_png(&path, width, height, pixel);
        path
    }

    fn red(&self) -> PathBuf {
        self.picture("red.png", 200, 100, |_, _| [0xFF, 0x00, 0x00, 0xFF])
    }

    fn show(&self, path: &Path, placement: Placement) {
        self.set(|wallpaper| {
            wallpaper.picture = format!("file://{}", path.display());
            wallpaper.placement = placement;
        });
    }

    #[track_caller]
    fn shows(&self, shot: &Shot, expected: &[((i32, i32), [u8; 3])], tolerance: u8) {
        let matching = || {
            let image = self.session.shot(shot.clone());
            expected.iter().all(|&((x, y), color)| {
                image
                    .pixel(x, y)
                    .iter()
                    .zip(color)
                    .all(|(&a, b)| a.abs_diff(b) <= tolerance)
            })
        };
        wait_until(matching, &format!("the wallpaper showing {expected:02x?}"));
    }

    #[track_caller]
    fn screen_shows(&self, expected: &[((i32, i32), [u8; 3])]) {
        self.shows(&Shot::Screen, expected, 8);
    }
}

#[test]
fn solid_and_shaded_colors() {
    let desk = Desk::new();
    let (width, height) = (desk.width, desk.height);
    desk.screen_shows(&[((0, 0), PRIMARY), ((width - 1, height - 1), PRIMARY)]);
    desk.set(|wallpaper| wallpaper.shading = Shading::Vertical);
    desk.screen_shows(&[
        ((width / 2, 0), PRIMARY),
        ((width / 2, height - 1), SECONDARY),
    ]);
    desk.set(|wallpaper| wallpaper.shading = Shading::Horizontal);
    desk.screen_shows(&[
        ((0, height / 2), PRIMARY),
        ((width - 1, height / 2), SECONDARY),
    ]);
}

#[test]
fn a_centered_picture_sits_on_the_color() {
    let desk = Desk::new();
    desk.show(&desk.red(), Placement::Centered);
    let (left, top) = ((desk.width - 200) / 2, (desk.height - 100) / 2);
    desk.screen_shows(&[
        ((0, 0), PRIMARY),
        ((left + 2, top + 2), RED),
        ((left + 197, top + 97), RED),
        ((left - 2, top), PRIMARY),
    ]);
}

#[test]
fn a_scaled_picture_fits_without_cropping() {
    // 200x100 into 960x640: 960x480, with bands above and below.
    let desk = Desk::new();
    desk.show(&desk.red(), Placement::Scaled);
    let middle = desk.width / 2;
    desk.screen_shows(&[
        ((middle, 70), PRIMARY),
        ((middle, 90), RED),
        ((0, desk.height / 2), RED),
    ]);
}

#[test]
fn a_picture_drawn_smaller_is_averaged_rather_than_picked_from() {
    // Four times the screen, one white column in every four: each pixel
    // of the screen covers four columns, a quarter of them white.
    let desk = Desk::new();
    let (width, height) = (
        desk.width.unsigned_abs() * 4,
        desk.height.unsigned_abs() * 4,
    );
    let stripes = desk.picture("stripes.png", width, height, |x, _| {
        if x % 4 == 3 {
            [0xFF, 0xFF, 0xFF, 0xFF]
        } else {
            [0x00, 0x00, 0x00, 0xFF]
        }
    });
    desk.show(&stripes, Placement::Stretched);
    let quarter = [0x40; 3];
    desk.screen_shows(&[
        ((desk.width / 2, desk.height / 2), quarter),
        ((desk.width / 3, desk.height / 3), quarter),
    ]);
}

#[test]
fn a_zoomed_picture_fills_and_crops() {
    let desk = Desk::new();
    desk.show(&desk.red(), Placement::Zoomed);
    desk.screen_shows(&[((0, 0), RED), ((desk.width - 1, desk.height - 1), RED)]);
}

#[test]
fn a_zoomed_picture_keeps_its_shape_on_a_turned_display() {
    let desk = Desk::new();
    let ask = displays::Ask {
        transform: Some(Transform::_90),
        ..displays::Ask::default()
    };
    displays::configure(desk.session.connect(), "HEADLESS-1", &ask, false);
    let (width, height) = (desk.height, desk.width);
    wait_until(
        || {
            let output = &desk.session.outputs()[0];
            (output.width, output.height) == (width, height)
        },
        "the display turned",
    );
    // Of the turned display's shape, its top third red.
    let third = desk.picture("third.png", 200, 300, |_, y| {
        if y < 100 {
            [0xFF, 0x00, 0x00, 0xFF]
        } else {
            [0x00, 0x00, 0xFF, 0xFF]
        }
    });
    desk.show(&third, Placement::Zoomed);
    desk.screen_shows(&[
        ((width / 2, 10), RED),
        ((width / 2, height / 3 - 10), RED),
        ((width / 2, height / 3 + 10), BLUE),
        ((width - 1, height - 1), BLUE),
    ]);
}

#[test]
fn a_stretched_picture_fills() {
    let desk = Desk::new();
    desk.show(&desk.red(), Placement::Stretched);
    desk.screen_shows(&[((0, 0), RED), ((desk.width - 1, desk.height - 1), RED)]);
}

#[test]
fn a_tiled_picture_repeats_over_the_color() {
    let desk = Desk::new();
    let half = desk.picture("half.png", 200, 100, |x, _| {
        if x < 100 {
            [0x00, 0x00, 0x80, 0x80]
        } else {
            [0; 4]
        }
    });
    desk.show(&half, Placement::Tiled);
    // Half-transparent blue over the color: (0, 0, 128) and (16, 32, 48)
    // half and half.
    let blend = [8, 16, 88];
    desk.shows(
        &Shot::Screen,
        &[((50, 50), blend), ((150, 50), PRIMARY), ((250, 150), blend)],
        10,
    );
}

#[test]
fn a_missing_picture_leaves_the_color() {
    let desk = Desk::new();
    desk.show(&desk.pictures.path().join("missing.png"), Placement::Zoomed);
    desk.screen_shows(&[
        ((0, 0), PRIMARY),
        ((desk.width / 2, desk.height / 2), PRIMARY),
    ]);
}

#[test]
fn the_dark_picture_follows_the_color_scheme() {
    let desk = Desk::new();
    let blue = desk.picture("blue.png", 10, 10, |_, _| [0x00, 0x00, 0xFF, 0xFF]);
    desk.show(&desk.red(), Placement::Zoomed);
    desk.set(|wallpaper| wallpaper.dark_picture = format!("file://{}", blue.display()));
    desk.screen_shows(&[((10, 10), RED)]);
    desk.session
        .change_settings(|desktop| desktop.look.dark = true);
    desk.screen_shows(&[((10, 10), BLUE)]);
    // Without a dark picture of its own, dark uses the light one.
    desk.set(|wallpaper| wallpaper.dark_picture.clear());
    desk.screen_shows(&[((10, 10), RED)]);
}

#[test]
fn both_styles_pictures_are_kept_scaled_and_only_while_set() {
    let copies = tempfile::tempdir().unwrap();
    let kept = copies.path().join("wallpapers");
    let desk = Desk::on(Session::configured(|config| {
        config.wallpaper_copies = Some(kept.clone());
    }));
    let blue = desk.picture("blue.png", 10, 10, |_, _| [0x00, 0x00, 0xFF, 0xFF]);
    desk.show(&desk.red(), Placement::Zoomed);
    desk.set(|wallpaper| wallpaper.dark_picture = format!("file://{}", blue.display()));
    desk.screen_shows(&[((10, 10), RED)]);
    let count = || std::fs::read_dir(&kept).map_or(0, Iterator::count);
    wait_until(|| count() == 2, "the dark style's picture made ready too");
    desk.session
        .change_settings(|desktop| desktop.look.dark = true);
    desk.screen_shows(&[((10, 10), BLUE)]);
    desk.set(|wallpaper| wallpaper.dark_picture.clear());
    desk.screen_shows(&[((10, 10), RED)]);
    wait_until(|| count() == 1, "the dark picture's copy deleted");
}

#[test]
fn a_spanned_picture_stretches_across_the_layout() {
    let desk = Desk::on(Session::configured(|config| {
        config.backend = BackendKind::Headless { outputs: 2 };
    }));
    let bands = desk.picture("bands.png", 400, 100, |x, _| {
        if x < 200 {
            [0xFF, 0x00, 0x00, 0xFF]
        } else {
            [0x00, 0x00, 0xFF, 0xFF]
        }
    });
    desk.show(&bands, Placement::Spanned);
    let mut outputs = desk.session.outputs();
    outputs.sort_by_key(|output| output.x);
    let middle = (desk.width / 2, desk.height / 2);
    desk.shows(&Shot::Output(outputs[0].name.clone()), &[(middle, RED)], 8);
    desk.shows(&Shot::Output(outputs[1].name.clone()), &[(middle, BLUE)], 8);
}

#[test]
fn a_changed_picture_fades_in_over_the_one_before() {
    let desk = Desk::on(Session::configured(|config| {
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.1;
    }));
    let blue = desk.picture("blue.png", 10, 10, |_, _| [0x00, 0x00, 0xFF, 0xFF]);
    desk.show(&desk.red(), Placement::Zoomed);
    desk.screen_shows(&[((10, 10), RED)]);
    desk.show(&blue, Placement::Zoomed);
    let between = || {
        let [r, _, b] = desk.session.shot(Shot::Screen).pixel(10, 10);
        r > 0x30 && b > 0x30
    };
    wait_until(between, "red and blue at once");
    desk.screen_shows(&[((10, 10), BLUE)]);
}

#[test]
fn a_picture_for_the_style_not_in_use_draws_nothing() {
    let desk = Desk::on(Session::configured(|config| {
        config.desktop.animations.enabled = true;
        config.desktop.animations.speed = 0.1;
    }));
    let blue = desk.picture("blue.png", 10, 10, |_, _| [0x00, 0x00, 0xFF, 0xFF]);
    desk.show(&desk.red(), Placement::Zoomed);
    desk.screen_shows(&[((10, 10), RED)]);
    desk.session.settle();
    desk.set(|wallpaper| wallpaper.dark_picture = format!("file://{}", blue.display()));
    let idle = desk
        .session
        .ask(Request::WaitIdle {
            timeout: Duration::from_secs(2),
        })
        .recv()
        .unwrap();
    assert!(matches!(idle, Response::Done), "still drawing: {idle:?}");
}

#[test]
fn a_wallpaper_of_its_own_stays_over_the_settings() {
    let neutral = [0x1E, 0x1E, 0x24];
    let desk = Desk::on(Session::configured(|config| {
        config.wallpaper = Some(Wallpaper {
            primary: rgba(neutral),
            secondary: rgba(neutral),
            ..Wallpaper::default()
        });
    }));
    let (width, height) = (desk.width, desk.height);
    desk.screen_shows(&[((0, 0), neutral)]);
    desk.show(&desk.red(), Placement::Zoomed);
    desk.session.settle();
    desk.screen_shows(&[((0, 0), neutral), ((width / 2, height / 2), neutral)]);
}

#[test]
fn a_gradient_of_one_color_between_two_steps_is_dithered_across_both() {
    let desk = Desk::new();
    let between = 100.5 / 255.0;
    desk.set(|wallpaper| {
        wallpaper.primary = [between, between, between, 1.0];
        wallpaper.secondary = wallpaper.primary;
        wallpaper.shading = Shading::Vertical;
    });
    desk.screen_shows(&[((0, 0), [100, 100, 100])]);
    let mut seen = std::collections::BTreeSet::new();
    wait_until(
        || {
            let shot = desk.session.shot(Shot::Screen);
            seen = (0..desk.height)
                .flat_map(|y| (0..desk.width).map(move |x| (x, y)))
                .map(|(x, y)| shot.pixel(x, y)[0])
                .collect();
            seen.contains(&100) && seen.contains(&101)
        },
        "both steps around the colour",
    );
    assert!(
        seen.iter().all(|value| (100..=101).contains(value)),
        "{seen:?}"
    );
}
