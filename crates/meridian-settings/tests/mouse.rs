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
    settings.choose("Primary Button", &["Down", "Down"]);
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
