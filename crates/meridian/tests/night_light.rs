//! Night light: the displays shown warmer as the settings say, moving to a
//! new warmth over a moment; and giving way to an app that sets a display's
//! gamma ramps itself.

use crate::support;
use std::{thread, time::Duration};

use meridian::settings::NightLight;

use support::{
    Session,
    gamma::{Gamma, Told},
    wait_until,
};

fn warmth(session: &Session) -> u32 {
    session.outputs()[0].warmth
}

fn all_night(temperature: u32) -> NightLight {
    NightLight {
        enabled: true,
        scheduled: false,
        temperature,
        ..NightLight::default()
    }
}

#[test]
fn turned_on_the_displays_warm_and_turned_off_come_back() {
    let session = Session::start();
    assert_eq!(warmth(&session), 6500);
    session.change_settings(|desktop| desktop.night_light = all_night(3500));
    wait_until(|| warmth(&session) == 3500, "night light at 3500 K");
    session.change_settings(|desktop| desktop.night_light.enabled = false);
    wait_until(|| warmth(&session) == 6500, "the displays as they are");
}

#[test]
fn a_new_warmth_is_reached_over_a_moment() {
    let session = Session::start();
    session.change_settings(|desktop| {
        desktop.animations.enabled = true;
        desktop.night_light = all_night(2500);
    });
    thread::sleep(Duration::from_millis(150));
    let midway = warmth(&session);
    assert!(2500 < midway && midway < 6500, "{midway} K");
    wait_until(|| warmth(&session) == 2500, "night light at 2500 K");
}

#[test]
fn without_animations_a_new_warmth_is_there_at_once() {
    let session = Session::start();
    session.change_settings(|desktop| desktop.night_light = all_night(2500));
    thread::sleep(Duration::from_millis(100));
    assert_eq!(warmth(&session), 2500);
}

fn app_gamma(session: &Session) -> bool {
    session.outputs()[0].app_gamma
}

#[test]
fn an_app_holds_a_display_s_gamma_ramps_until_it_lets_go() {
    let session = Session::start();
    let mut tool = Gamma::connect(session.connect());
    let (control, told) = tool.control();
    assert_eq!(told, [Told::Size(256)]);
    assert!(tool.set(&control, &[0x8000; 3 * 256]));
    assert!(app_gamma(&session));

    let mut other = Gamma::connect(session.connect());
    let (_, told) = other.control();
    assert_eq!(told, [Told::Failed]);

    tool.destroy(&control);
    assert!(!app_gamma(&session));
    let (_, told) = other.control();
    assert_eq!(told, [Told::Size(256)]);
}

#[test]
fn gamma_ramps_of_another_size_are_refused() {
    let session = Session::start();
    let mut tool = Gamma::connect(session.connect());
    let (control, _) = tool.control();
    assert!(!tool.set(&control, &[0x8000; 3 * 100]));
    wait_until(|| !app_gamma(&session), "the ramps let go with the app");
}
