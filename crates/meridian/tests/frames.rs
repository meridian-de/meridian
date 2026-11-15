//! A display's frames handed over as they are drawn, over
//! `meridian_frames_v1`.

use crate::support;
use std::{thread, time::Duration};

use meridian::{
    WindowId,
    control::{PlugMode, Request, Response},
};
use support::{
    Session, Solid,
    displays::{self, Ask, Outcome},
    frames::{Taker, Told, gpu_told},
    locker::Locker,
    solid,
};

const WINDOW: u32 = 0x33_66_99;
const LOCK: u32 = 0xaa_55_00;
/// Longer than frames take to come, when they would.
const QUIET: Duration = Duration::from_millis(300);

fn taking(session: &Session) -> Option<(solid::Running, WindowId, Taker)> {
    let (client, window) = session.open_window(Solid::new("moved", WINDOW));
    session.settle();
    let taker = Taker::take(session.connect());
    let told = taker.client.heard().wait_for("the images", |told| {
        matches!(told, Told::Done | Told::Stopped)
    });
    if told == Told::Stopped && std::env::var_os("MERIDIAN_TESTS_WITHOUT_GPU").is_some() {
        return None;
    }
    assert_eq!(told, Told::Done, "the images are not shared");
    Some((client, window.id, taker))
}

fn change(session: &Session, window: WindowId, step: i32) {
    session.request(Request::Move {
        window,
        x: 40 + step * 8,
        y: 40,
    });
}

fn frames(taker: &Taker) -> Vec<(u32, u32, bool)> {
    taker
        .client
        .heard()
        .heard()
        .into_iter()
        .filter_map(|told| match told {
            Told::Frame {
                serial,
                image,
                fenced,
                ..
            } => Some((serial, image, fenced)),
            _ => None,
        })
        .collect()
}

fn wait_for_frame_past(taker: &Taker, mark: usize) -> (u32, u32, bool) {
    match taker
        .client
        .heard()
        .wait_since(mark, "a frame", |told| matches!(told, Told::Frame { .. }))
    {
        Told::Frame {
            serial,
            image,
            fenced,
            ..
        } => (serial, image, fenced),
        other => panic!("{other:?} is no frame"),
    }
}

#[test]
fn the_gpu_is_told_without_taking_a_display() {
    if std::env::var_os("MERIDIAN_TESTS_WITHOUT_GPU").is_some() {
        return;
    }
    let session = Session::start();
    assert!(gpu_told(session.connect()).is_some());
    assert!(taking(&session).is_some(), "a display stays free to take");
}

#[test]
fn frames_come_as_they_are_drawn_with_a_fence_in_images_told_first() {
    let session = Session::start();
    let Some((_client, window, taker)) = taking(&session) else {
        return;
    };
    let images: Vec<_> = taker
        .client
        .heard()
        .heard()
        .into_iter()
        .filter(|told| matches!(told, Told::Image { .. }))
        .collect();
    assert_eq!(images.len(), 3, "{images:?}");
    for told in &images {
        let Told::Image { planes, width, .. } = told else {
            unreachable!("only images are kept");
        };
        assert!(*planes >= 1, "{told:?}");
        assert!(*width > 0, "{told:?}");
    }
    let (first, image, fenced) = wait_for_frame_past(&taker, 0);
    assert!(fenced, "a frame without a fence");
    assert!(image < 3, "image {image}");
    taker.release(first);
    let mark = taker.client.heard().mark();
    change(&session, window, 1);
    let (second, _, _) = wait_for_frame_past(&taker, mark);
    assert_ne!(first, second);
}

#[test]
fn nothing_changing_tells_no_frames() {
    let session = Session::start();
    let Some((_client, _window, taker)) = taking(&session) else {
        return;
    };
    let (first, _, _) = wait_for_frame_past(&taker, 0);
    taker.release(first);
    session.settle();
    let before = frames(&taker).len();
    thread::sleep(QUIET);
    assert_eq!(frames(&taker).len(), before);
}

#[test]
fn every_image_held_holds_the_display_back_until_one_is_released() {
    let session = Session::start();
    let Some((_client, window, taker)) = taking(&session) else {
        return;
    };
    let mut step = 0;
    while frames(&taker).len() < 3 {
        step += 1;
        change(&session, window, step);
        session.settle();
    }
    step += 1;
    change(&session, window, step);
    session.settle();
    thread::sleep(QUIET);
    let held = frames(&taker);
    assert_eq!(held.len(), 3, "{held:?}");
    let images: std::collections::HashSet<u32> = held.iter().map(|frame| frame.1).collect();
    assert_eq!(images.len(), 3, "a frame drawn over one held: {held:?}");
    let mark = taker.client.heard().mark();
    taker.release(held[0].0);
    let (_, image, _) = wait_for_frame_past(&taker, mark);
    assert_eq!(image, held[0].1, "drawn into an image still held");
}

#[test]
fn nothing_is_told_while_the_screen_is_locked() {
    let session = Session::start();
    let Some((_client, window, taker)) = taking(&session) else {
        return;
    };
    let (first, _, _) = wait_for_frame_past(&taker, 0);
    taker.release(first);
    session.settle();
    let before = frames(&taker).len();
    let locker = Locker::lock(session.connect(), LOCK);
    session.settle();
    change(&session, window, 3);
    session.settle();
    thread::sleep(QUIET);
    assert_eq!(frames(&taker).len(), before, "a frame of the lock screen");
    let mark = taker.client.heard().mark();
    locker.unlock();
    wait_for_frame_past(&taker, mark);
}

#[test]
fn a_new_size_tells_new_images() {
    let session = Session::start();
    let Some((_client, _window, taker)) = taking(&session) else {
        return;
    };
    let mark = taker.client.heard().mark();
    let outcome = displays::configure(
        session.connect(),
        "HEADLESS-1",
        &Ask {
            custom_mode: Some((1000, 600)),
            ..Ask::default()
        },
        false,
    );
    assert_eq!(outcome, Outcome::Succeeded);
    taker
        .client
        .heard()
        .wait_since(mark, "the reset", |told| *told == Told::Reset);
    let image = taker
        .client
        .heard()
        .wait_since(mark, "an image of the new size", |told| {
            matches!(told, Told::Image { width: 1000, .. })
        });
    assert!(
        matches!(image, Told::Image { height: 600, .. }),
        "{image:?}"
    );
}

#[test]
fn a_display_unplugged_stops_its_frames_and_a_second_taker_is_refused() {
    let session = Session::start();
    let Some((_client, _window, taker)) = taking(&session) else {
        return;
    };
    let second = Taker::take(session.connect());
    second
        .client
        .heard()
        .wait_for("the refusal", |told| *told == Told::Stopped);
    let Response::Output(_) = session.request(Request::Plug {
        name: Some("OTHER-1".to_owned()),
        mode: Some(PlugMode {
            width: 800,
            height: 600,
            millihertz: 60_000,
        }),
    }) else {
        panic!("no output plugged in");
    };
    session.request(Request::Unplug("HEADLESS-1".to_owned()));
    taker
        .client
        .heard()
        .wait_for("the end", |told| *told == Told::Stopped);
}

#[test]
fn a_taker_gone_leaves_the_display_drawing_for_others() {
    let session = Session::start();
    let Some((_client, window, taker)) = taking(&session) else {
        return;
    };
    let (_held, _, _) = wait_for_frame_past(&taker, 0);
    taker.stop();
    session.settle();
    change(&session, window, 2);
    session.settle();
    let again = Taker::take(session.connect());
    again
        .client
        .heard()
        .wait_for("the images anew", |told| *told == Told::Done);
    wait_for_frame_past(&again, 0);
}

fn frames_shown_within(
    session: &Session,
    window: WindowId,
    taker: &Taker,
    period: Duration,
    from_step: i32,
) -> Vec<u128> {
    (0..6)
        .map(|step| {
            let mark = taker.client.heard().mark();
            change(session, window, from_step + step);
            match taker
                .client
                .heard()
                .wait_since(mark, "a frame", |told| matches!(told, Told::Frame { .. }))
            {
                Told::Frame { serial, shown, .. } => {
                    taker.release(serial);
                    shown.as_nanos() % period.as_nanos()
                }
                other => panic!("{other:?} is no frame"),
            }
        })
        .collect()
}

fn apart(one: u128, other: u128, period: Duration) -> u128 {
    let gap = one.abs_diff(other);
    gap.min(period.as_nanos() - gap)
}

#[test]
fn what_takes_the_frames_decides_when_they_are_shown() {
    const PERIOD: Duration = Duration::from_millis(20);
    const SHIFT: Duration = Duration::from_millis(5);
    const NEAR: u128 = 200_000;
    let session = Session::start();
    let Some((_client, window, taker)) = taking(&session) else {
        return;
    };
    let (first, _, _) = wait_for_frame_past(&taker, 0);
    taker.release(first);
    taker.steer(u32::try_from(PERIOD.as_nanos()).unwrap(), 0);
    session.settle();
    let before = frames_shown_within(&session, window, &taker, PERIOD, 1);
    for shown in &before {
        assert!(apart(*shown, before[0], PERIOD) < NEAR, "{before:?}");
    }
    taker.steer(0, i32::try_from(SHIFT.as_nanos()).unwrap());
    session.settle();
    let after = frames_shown_within(&session, window, &taker, PERIOD, 10);
    for shown in &after {
        let moved = apart(*shown, before[0], PERIOD);
        assert!(
            moved.abs_diff(SHIFT.as_nanos()) < NEAR,
            "{before:?} then {after:?}"
        );
    }
}
