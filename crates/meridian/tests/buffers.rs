//! How clients hand over what they draw.

mod support;

use std::{
    fs::File,
    os::fd::{AsFd, BorrowedFd},
};

use meridian::control::Request;
use meridian_kms::drm::{self, control::Device as _};
use support::{Decorations, Heard, RED, Session, Solid, assert_color, wait_until};

#[test]
fn a_window_drawn_on_the_gpu_shows() {
    let session = Session::start();
    let (_client, window) = session.open_window(Solid::new("gpu", 0xFF0000).dmabuf());
    session.settle();
    let middle = (window.x + window.width / 2, window.y + window.height / 2);
    assert_color(&session.screenshot(), middle, RED);
}

#[test]
fn a_single_pixel_can_fill_a_window() {
    let session = Session::start();
    let (_client, window) = session.open_window(
        Solid::new("pixel", 0xFF0000)
            .decorations(Decorations::Client)
            .single_pixel(),
    );
    session.settle();
    let shot = session.screenshot();
    for (x, y) in [
        (window.x + 2, window.y + 2),
        (window.x + window.width / 2, window.y + window.height / 2),
        (window.x + window.width - 3, window.y + window.height - 3),
    ] {
        assert_color(&shot, (x, y), RED);
    }
}

#[test]
fn clients_hear_when_what_they_drew_is_shown() {
    let session = Session::start();
    let (client, _window) =
        session.open_window(Solid::new("timed", 0xFF0000).hearing_presentation());
    client.heard().wait_for("the frame shown", |heard| {
        matches!(heard, Heard::Presented { .. })
    });
}

struct Node(File);

impl AsFd for Node {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Node {}
impl drm::control::Device for Node {}

#[test]
fn a_buffer_handed_over_with_explicit_sync_is_released_at_its_point() {
    let session = Session::start();
    let (client, window) = session.open_window(Solid::new("synced", 0xFF0000).explicit_sync());
    let Heard::Timeline(timeline) = client
        .heard()
        .wait_for("the timeline", |heard| matches!(heard, Heard::Timeline(_)))
    else {
        unreachable!("waited for")
    };
    let mut nodes: Vec<_> = std::fs::read_dir("/dev/dri")
        .expect("/dev/dri")
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("renderD"))
        })
        .collect();
    nodes.sort();
    let node = Node(
        File::options()
            .read(true)
            .write(true)
            .open(&nodes[0])
            .expect("the render node opens"),
    );
    let syncobj = node
        .fd_to_syncobj(timeline.0.as_fd(), false)
        .expect("the client's timeline");
    // Each size asked of the window gets a buffer of its own, which gives
    // the one before back.
    let resize = |width: i32| {
        session.request(Request::Resize {
            window: window.id,
            width,
            height: 300,
        });
        session.settle();
    };
    let signalled = |point: u64| {
        node.syncobj_timeline_wait(&[syncobj], &[point], 0, true, false, false)
            .is_ok()
    };
    // The release point of the buffer shown: the first not signaled.
    let shown = (1..1000)
        .find(|&point| !signalled(point))
        .expect("a buffer shown");
    session.settle();
    assert!(!signalled(shown), "the buffer shown is kept");
    resize(400);
    wait_until(
        || signalled(shown),
        "the buffer shown given back once replaced",
    );
    resize(500);
    resize(600);
    wait_until(|| signalled(shown + 2), "later buffers given back in turn");
    assert!(!signalled(shown + 3), "the buffer shown now is kept");
}
