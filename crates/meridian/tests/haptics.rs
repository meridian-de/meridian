//! The vibration motor, as the session's own clients have it felt over
//! `meridian_haptics_v1`.

use crate::support;
use std::time::{Duration, Instant};

use meridian::control::{Fake, Request, Response};
use support::{
    Session,
    haptics::{Feel, Haptics},
    wait_until,
};

fn felt(session: &Session) -> Vec<String> {
    match session.request(Request::Felt) {
        Response::Felt(felt) => felt,
        other => panic!("felt: {other:?}"),
    }
}

#[test]
fn a_client_is_told_whether_the_device_has_a_motor() {
    let session = Session::start();
    let mut haptics = Haptics::connect(session.connect());
    assert_eq!(haptics.motor(), [false]);
    session.request(Request::Fake(Fake::Motor(true)));
    haptics.wait_told(2);
    session.request(Request::Fake(Fake::Motor(false)));
    haptics.wait_told(3);
    assert_eq!(haptics.motor(), [false, true, false]);
}

#[test]
fn each_kind_of_tick_is_felt_only_while_it_is_on() {
    let session = Session::configured(|config| config.desktop.vibration.keys = false);
    session.request(Request::Fake(Fake::Motor(true)));
    let mut haptics = Haptics::connect(session.connect());
    haptics.feel(Feel::Key);
    haptics.feel(Feel::Control);
    haptics.feel(Feel::Notification);
    assert_eq!(felt(&session), ["control", "notification"]);
}

/// An urgent feel buzzes three times 700 ms apart, each started on its
/// own as a driver that plays effects at once whatever their delay needs.
#[test]
fn an_urgent_feel_buzzes_three_times_apart() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Motor(true)));
    let mut haptics = Haptics::connect(session.connect());
    let asked = Instant::now();
    haptics.feel(Feel::Urgent);
    assert_eq!(felt(&session), ["urgent"]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(
        felt(&session),
        Vec::<String>::new(),
        "the next pulse came early"
    );
    let mut pulses = 1;
    wait_until(
        || {
            pulses += felt(&session).len();
            pulses >= 3
        },
        "three pulses",
    );
    assert!(asked.elapsed() >= Duration::from_millis(1400));
    std::thread::sleep(Duration::from_millis(900));
    assert_eq!(felt(&session), Vec::<String>::new(), "a fourth pulse");
}

#[test]
fn a_stopped_urgent_feel_buzzes_no_more() {
    let session = Session::start();
    session.request(Request::Fake(Fake::Motor(true)));
    let mut haptics = Haptics::connect(session.connect());
    haptics.feel(Feel::Urgent);
    haptics.stop();
    std::thread::sleep(Duration::from_millis(1600));
    assert_eq!(felt(&session), ["urgent"]);
}
