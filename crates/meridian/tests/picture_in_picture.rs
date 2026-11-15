//! Picture-in-picture: a browser's video window, known by its title, kept
//! above the rest on every workspace, in the corner it is dropped nearest.

use crate::support;
use support::{RED, Session, Solid, assert_color};

const WIDTH: i32 = support::SIZE.0;
const HEIGHT: i32 = support::SIZE.1;
const MARGIN: i32 = 24;

fn video() -> Solid {
    Solid {
        title: "Picture-in-Picture".to_owned(),
        ..Solid::new("org.example.Browser", 0xFF0000).size(200, 120)
    }
}

#[test]
fn a_video_opens_in_the_corner_over_everything_on_every_workspace() {
    let session = Session::start();
    let (_video, video) = session.open_window(video());
    let (_other, other) = session.open_window(Solid::new("other", 0x0000FF).size(900, 580));
    session.settle();
    let video = session.window(video.id);
    assert!(video.above && video.sticky);
    assert_eq!(
        (video.x, video.y),
        (WIDTH - video.width - MARGIN, HEIGHT - video.height - MARGIN)
    );
    assert!(session.window(other.id).focused);
    assert_color(&session.screenshot(), (video.x + 100, video.y + 100), RED);
}

#[test]
fn a_video_let_go_goes_to_the_nearest_corner() {
    let session = Session::start();
    let (_video, video) = session.open_window(video());
    session.settle();
    let video = session.window(video.id);
    session.drag((video.x + 100, video.y + 20), (300, 150));
    session.settle();
    let dropped = session.window(video.id);
    assert_eq!((dropped.x, dropped.y), (MARGIN, MARGIN));
    assert_eq!((dropped.width, dropped.height), (video.width, video.height));
}
