//! What an output holds as drawn frame by frame, each frame over an image
//! a few frames old as a display's swapchain hands them out, is what a
//! frame drawn afresh shows, with the animations that fade and slide what
//! changes playing.

use crate::support;
use std::time::{Duration, Instant};

use meridian::{
    control::{Image, Request, Shot},
    settings::Animations,
};

use support::{Decorations, Session, Solid};

const OUTPUT: &str = "HEADLESS-1";
const SETTLING: Duration = Duration::from_secs(3);

fn animated() -> Session {
    Session::configured(|config| {
        config.desktop.animations = Animations {
            enabled: true,
            ..Animations::default()
        };
    })
}

fn differing(drawn: &Image, fresh: &Image) -> (usize, Option<(u32, u32)>) {
    assert_eq!((drawn.width, drawn.height), (fresh.width, fresh.height));
    let mut count = 0;
    let mut first = None;
    for (index, (a, b)) in drawn
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(fresh.pixels.as_chunks::<4>().0.iter())
        .enumerate()
    {
        if a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 2) {
            count += 1;
            let index = u32::try_from(index).expect("an image this small");
            first.get_or_insert((index % drawn.width, index / drawn.width));
        }
    }
    (count, first)
}

#[track_caller]
fn assert_drawn_as_fresh(session: &Session, what: &str) {
    let deadline = Instant::now() + SETTLING;
    loop {
        session.settle();
        let drawn = session.shot(Shot::Drawn(OUTPUT.to_owned()));
        let fresh = session.shot(Shot::Output(OUTPUT.to_owned()));
        let (count, first) = differing(&drawn, &fresh);
        if count == 0 {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "after {what}, {count} pixels drawn frame by frame differ from a fresh frame, first at {first:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn framed(app_id: &str, color: u32, (width, height): (i32, i32)) -> Solid {
    Solid::new(app_id, color)
        .decorations(Decorations::Server)
        .size(width, height)
}

#[test]
fn windows_moved_over_each_other_leave_nothing_behind() {
    let session = animated();
    let (_below, _) = session.open_window(framed("below", 0x2060C0, (500, 400)));
    assert_drawn_as_fresh(&session, "opening one window");
    let (_moving, moving) = session.open_window(framed("moving", 0xC04020, (300, 200)));
    assert_drawn_as_fresh(&session, "opening a window over it");
    for step in 0..12 {
        session.move_window(moving.id, 40 + step * 37, 30 + step * 23);
        session.settle();
    }
    assert_drawn_as_fresh(&session, "moving a window in steps");
}

#[test]
fn a_window_resized_in_steps_leaves_nothing_behind() {
    let session = animated();
    let (_client, window) = session.open_window(framed("resized", 0x30A050, (300, 200)));
    for step in 0..10 {
        let size = if step % 2 == 0 { 40 * step } else { -20 * step };
        session.request(Request::Resize {
            window: window.id,
            width: 360 + size,
            height: 280 + size / 2,
        });
        session.settle();
    }
    assert_drawn_as_fresh(&session, "resizing a window up and down");
}

#[test]
fn a_window_closed_fades_out_without_a_trace() {
    let session = animated();
    let (_below, _) = session.open_window(framed("below", 0x2060C0, (500, 400)));
    let (_closed, closed) = session.open_window(framed("closed", 0xC04020, (300, 200)));
    assert_drawn_as_fresh(&session, "opening two windows");
    session.request(Request::Close(closed.id));
    session.wait_count(1);
    assert_drawn_as_fresh(&session, "closing the window in front");
}
