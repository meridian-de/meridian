use super::*;

const TALL_HEIGHT: i32 = 900;
// Their arrangement, HEADLESS-2 on the left, whether they mirror and
// which is primary, then a group each, the first for HEADLESS-1, and the
// question whether to keep a change.
const RIGHT_DISPLAY: (i32, i32) = (730, 226);
const BELOW_LEFT_DISPLAY: (i32, i32) = (469, 371);
const MIRROR: i32 = 377;
const PRIMARY_DISPLAY: i32 = 431;
const FIRST_DISPLAY: i32 = 549;
// Mirrored there is nothing to drag.
const MIRRORED: i32 = 137;
// With one display on there is no arrangement.
const FIRST_DISPLAY_ALONE: i32 = 136;
const SCALE_ROW: i32 = 165;
const ORIENTATION_ROW: i32 = 220;
const KEEP: (i32, i32) = (563, 498);
const REVERT: (i32, i32) = (395, 498);

fn settings() -> Settings {
    let settings = Settings::start(Session::builder().size(1600, 900).outputs(2)).tall(TALL_HEIGHT);
    settings.open(Page::Displays);
    settings
}

impl Settings {
    fn layouts(&self) -> Vec<Vec<meridian_config::groups::KeptDisplay>> {
        displays(self).layouts
    }

    #[track_caller]
    fn wait_output(
        &self,
        name: &str,
        what: &str,
        check: impl Fn(&meridian_testing::OutputInfo) -> bool,
    ) {
        wait_until(&format!("{name} {what}"), || {
            check(&self.session.compositor().output(name))
        });
    }

    fn keep(&self) {
        self.click(KEEP.0, KEEP.1);
    }
}

#[test]
fn a_scale_that_is_kept() {
    let settings = settings();
    settings.pick(FIRST_DISPLAY + SCALE_ROW, &["Down", "Down", "Down", "Down"]);
    settings.wait_output("HEADLESS-1", "at 200%", |output| {
        (output.scale, output.width, output.height) == (2.0, 800, 450)
    });
    settings.keep();
    let compositor = settings.session.compositor();
    assert!((compositor.output("HEADLESS-1").scale - 2.0).abs() < f64::EPSILON);
    // Still against the display it was beside.
    assert_eq!(compositor.output("HEADLESS-2").x, 800);
    // For the next time these displays are plugged in.
    let kept = meridian_config::groups::KeptDisplay {
        identity: meridian_config::groups::DisplayIdentity {
            connector: "HEADLESS-1".to_owned(),
            ..Default::default()
        },
        enabled: true,
        width: 1600,
        height: 900,
        refresh: 60000,
        x: 0,
        y: 0,
        transform: 0,
        scale: 2.0,
        primary: false,
        variable_refresh_rate: false,
        hdr: false,
    };
    wait_until("the scale to be kept", || {
        settings.layouts().concat().contains(&kept)
    });
}

#[test]
fn an_orientation_that_is_reverted() {
    let settings = settings();
    settings.pick(FIRST_DISPLAY + ORIENTATION_ROW, &["Down"]);
    settings.wait_output("HEADLESS-1", "turned", |output| {
        (output.width, output.height) == (900, 1600)
    });
    settings.click(REVERT.0, REVERT.1);
    settings.wait_output("HEADLESS-1", "turned back", |output| {
        (output.width, output.height) == (1600, 900)
    });
    assert!(settings.layouts().is_empty());
}

#[test]
fn mirroring_and_joining() {
    let settings = settings();
    settings.click(SWITCH_X, MIRROR);
    for name in ["HEADLESS-1", "HEADLESS-2"] {
        settings.wait_output(name, "at the origin", |output| {
            (output.x, output.y) == (0, 0)
        });
    }
    settings.keep();
    settings.click(SWITCH_X, MIRRORED);
    wait_until("the displays side by side", || {
        let mut xs: Vec<i32> = settings
            .session
            .compositor()
            .outputs()
            .iter()
            .map(|output| output.x)
            .collect();
        xs.sort_unstable();
        xs == [0, 1600]
    });
    settings.keep();
}

#[test]
fn choosing_the_primary_display() {
    let settings = settings();
    // HEADLESS-1, the one after None.
    settings.pick(PRIMARY_DISPLAY, &["Down"]);
    settings.wait_output("HEADLESS-1", "primary", |output| output.primary);
}

#[test]
fn dragging_a_display_below_the_other() {
    let settings = settings();
    // Let go a little off, to line up with the display it goes against.
    settings.session.compositor().drag(
        RIGHT_DISPLAY,
        (BELOW_LEFT_DISPLAY.0 + 10, BELOW_LEFT_DISPLAY.1 - 10),
    );
    settings.wait_output("HEADLESS-2", "below", |output| {
        (output.x, output.y) == (0, 900)
    });
    assert_eq!(settings.session.compositor().output("HEADLESS-1").x, 0);
    settings.keep();
}

#[test]
fn brightness_of_each_display_and_of_all() {
    // One display, its group, then the brightness of all.
    const BRIGHTNESS_CONTROL: i32 = 412;
    const EXTERNAL: i32 = 530;
    const SAME: i32 = 585;
    const LOWEST_UP: (i32, i32) = (845, 640);
    let settings = Settings::start(Session::builder().size(1600, 900)).tall(TALL_HEIGHT);
    settings.open(Page::Displays);
    settings.click(SWITCH_X, BRIGHTNESS_CONTROL);
    wait_until("the brightness left alone", || {
        displays(&settings).brightness_off == ["HEADLESS-1"]
    });
    settings.click(SWITCH_X, BRIGHTNESS_CONTROL);
    wait_until("the brightness set again", || {
        displays(&settings).brightness_off.is_empty()
    });
    settings.click(SWITCH_X, EXTERNAL);
    wait_until("external displays left alone", || {
        !displays(&settings).external_brightness
    });
    settings.click(SWITCH_X, SAME);
    wait_until("the same brightness everywhere", || {
        displays(&settings).same_brightness
    });
    // Shown in percent, kept from 0 to 0.5.
    settings.click(LOWEST_UP.0, LOWEST_UP.1);
    wait_until("the lowest brightness raised", || {
        (displays(&settings).lowest_brightness - 0.05).abs() < 1e-9
    });
}

#[test]
fn turning_a_display_off_and_on() {
    let settings = settings();
    settings.click(SWITCH_X, FIRST_DISPLAY);
    settings.wait_output("HEADLESS-1", "off", |output| output.width == 0);
    settings.keep();
    settings.click(SWITCH_X, FIRST_DISPLAY_ALONE);
    settings.wait_output("HEADLESS-1", "on again, on the right", |output| {
        (output.x, output.width, output.height) == (1600, 1600, 900)
    });
    settings.keep();
}
