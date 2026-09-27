//! Night light: the displays shown warmer as the settings say, moving to a
//! new warmth over a moment.

mod support;

use std::{thread, time::Duration};

use meridian::settings::NightLight;

use support::{Session, wait_until};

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
    session.change_settings(|desktop| desktop.night_light = all_night(2500));
    thread::sleep(Duration::from_millis(500));
    let midway = warmth(&session);
    assert!(2500 < midway && midway < 6500, "{midway} K");
    wait_until(|| warmth(&session) == 2500, "night light at 2500 K");
}
