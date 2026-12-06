use meridian_config::groups::{AccelProfile, Mouse, ScrollMethod};

use super::*;

fn settings() -> Settings {
    let settings = Settings::start(Session::builder().size(1600, 1100)).tall(1000);
    settings.open(Page::Mouse);
    settings
}

fn mouse(settings: &Settings) -> Mouse {
    settings.session.config().get()
}

#[test]
fn the_primary_button() {
    let settings = settings();
    settings.choose("Primary Button", &["Down"]);
    wait_until("the right button primary", || mouse(&settings).left_handed);
}

#[test]
fn acceleration_and_natural_scrolling() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Mouse Acceleration");
    wait_until("the mouse's acceleration flat", || {
        mouse(&settings).accel_profile == AccelProfile::Flat
    });
    settings.click_within(
        &[(Role::Panel, "Mouse")],
        Role::ToggleButton,
        "Natural Scrolling",
    );
    wait_until("the mouse's natural scrolling on", || {
        mouse(&settings).natural_scroll
    });
}

#[test]
fn when_the_pointer_hides() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Hide While Typing");
    wait_until("the pointer hidden while typing", || {
        mouse(&settings).pointer_hides_while_typing
    });
    settings.choose("Hide When Still", &["Home", "Down", "Down"]);
    wait_until("the pointer hidden after 3 seconds", || {
        mouse(&settings).pointer_hides_when_still == 3
    });
}

#[test]
fn a_touchpad_scrolling_along_its_edge() {
    let settings = settings();
    settings.choose("Scrolling", &["Home", "Down"]);
    wait_until("the touchpad scrolling along its edge", || {
        mouse(&settings).touchpad_scrolling == ScrollMethod::Edge
    });
}

#[test]
fn dragging_mouse_speed_leaves_touchpad_speed_still() {
    let settings = settings();
    let mouse_slider = settings.view(&[(Role::Panel, "Mouse")], Role::Slider, "Pointer Speed");
    let touchpad_slider =
        settings.view(&[(Role::Panel, "Touchpad")], Role::Slider, "Pointer Speed");
    let sample = |slider: &View| {
        let shot = settings.session.compositor().screenshot();
        let (x, y) = along(slider, 0.8);
        shot.pixel(x, y)
    };
    let mouse_before = sample(&mouse_slider);
    let touchpad_before = sample(&touchpad_slider);
    let (mx, my) = along(&mouse_slider, 0.92);
    settings.session.compositor().press(mx, my);
    wait_until("the mouse slider moved while held", || {
        sample(&mouse_slider) != mouse_before
    });
    assert_eq!(
        sample(&touchpad_slider),
        touchpad_before,
        "touchpad speed slider moved while dragging mouse speed"
    );
}
