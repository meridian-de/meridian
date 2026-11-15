//! High dynamic range and 10 bits a color channel on the displays, as
//! display settings switch them.

use crate::support;
use meridian::{config::BackendKind, control::Request};
use support::{
    Session,
    hdr::{Follower, Heard},
};

const DESCRIBED: [Heard; 5] = [
    Heard::Capable(false),
    Heard::Enabled(false),
    Heard::TenBitCapable(false),
    Heard::TenBit(false),
    Heard::Done,
];

#[test]
fn a_display_says_it_cannot_show_hdr_and_refuses_it() {
    let session = Session::start();
    let mut display = Follower::follow(session.connect(), "HEADLESS-1");
    assert_eq!(display.heard(), DESCRIBED);
    display.set_enabled(true);
    assert_eq!(display.heard(), [Heard::Failed]);
    display.set_enabled(false);
    assert_eq!(display.heard(), DESCRIBED);
}

#[test]
fn a_display_says_it_cannot_show_ten_bits_and_refuses_them() {
    let session = Session::start();
    let mut display = Follower::follow(session.connect(), "HEADLESS-1");
    assert_eq!(display.heard(), DESCRIBED);
    display.set_ten_bit(true);
    assert_eq!(display.heard(), [Heard::Failed]);
    assert!(!session.output("HEADLESS-1").ten_bit);
}

#[test]
fn a_display_without_hdr_has_no_picture_to_dim() {
    let session = Session::start();
    let mut display = Follower::follow(session.connect(), "HEADLESS-1");
    assert_eq!(display.heard(), DESCRIBED);
    display.set_picture_brightness(500);
    assert_eq!(display.heard(), [Heard::Failed]);
}

#[test]
fn a_display_that_is_not_there_is_gone() {
    let session = Session::start();
    let mut display = Follower::follow(session.connect(), "HEADLESS-9");
    assert_eq!(display.heard(), [Heard::Gone]);
}

#[test]
fn a_display_unplugged_is_gone() {
    let session = Session::configured(|config| {
        config.backend = BackendKind::Headless { outputs: 2 };
    });
    let mut display = Follower::follow(session.connect(), "HEADLESS-2");
    assert_eq!(display.heard().len(), DESCRIBED.len());
    session.request(Request::Unplug("HEADLESS-2".to_owned()));
    assert_eq!(display.heard(), [Heard::Gone]);
}
