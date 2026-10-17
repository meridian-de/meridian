//! How clients hand over what they draw.

mod support;

use std::{
    fs::File,
    os::fd::{AsFd, BorrowedFd},
};

use meridian::control::Request;
use meridian_kms::drm::{self, control::Device as _};
use support::{
    Decorations, Heard, RED, Session, Solid, assert_color, solid::Running, viewport, wait_until,
};
use wayland_client::protocol::wl_surface::WlSurface;

#[test]
fn a_window_drawn_on_the_gpu_shows() {
    let session = Session::start();
    let (_client, window) = session.open_window(Solid::new("gpu", 0xFF0000).dmabuf());
    session.settle();
    let middle = (window.x + window.width / 2, window.y + window.height / 2);
    assert_color(&session.screenshot(), middle, RED);
}

fn surface(client: &Running) -> WlSurface {
    let Heard::Opened { surface, .. } = client
        .heard()
        .wait_for("a window", |heard| matches!(heard, Heard::Opened { .. }))
    else {
        unreachable!()
    };
    surface
}

fn cropped_window(session: &Session) -> (Running, meridian::control::WindowInfo) {
    session.open_window(
        Solid::new("cropped", 0xFF0000)
            .decorations(Decorations::Client)
            .with_input(),
    )
}

#[test]
fn a_window_cropped_by_its_viewport_shows_only_the_part_kept_until_it_is_destroyed() {
    let session = Session::start();
    let (client, window) = cropped_window(&session);
    let viewed = viewport::crop(&surface(&client), (100.0, 100.0, 60.0, 40.0), None)
        .expect("the crop taken");
    wait_until(
        || {
            let cropped = session.window(window.id);
            (cropped.width, cropped.height) == (60, 40)
        },
        "the window at the size of the crop",
    );
    session.settle();
    let cropped = session.window(window.id);
    let shot = session.screenshot();
    assert_color(&shot, (cropped.x + 30, cropped.y + 20), RED);
    assert_ne!(shot.pixel(cropped.x + 70, cropped.y + 20), [0xFF, 0, 0]);

    viewed.destroy();
    wait_until(
        || {
            let whole = session.window(window.id);
            (whole.width, whole.height) == (window.width, window.height)
        },
        "the window whole again",
    );
}

#[test]
fn a_source_of_no_whole_size_without_a_destination_ends_its_client() {
    let session = Session::start();
    let (client, _window) = cropped_window(&session);
    let error = viewport::crop(&surface(&client), (0.0, 0.0, 10.5, 10.0), None)
        .err()
        .expect("the client ended");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wp_viewport", 1)
    );
}

#[test]
fn a_source_past_the_buffer_ends_its_client() {
    let session = Session::start();
    let (client, window) = cropped_window(&session);
    let error = viewport::crop(
        &surface(&client),
        (0.0, 0.0, f64::from(window.width) + 10.0, 10.0),
        Some((10, 10)),
    )
    .err()
    .expect("the client ended");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wp_viewport", 2)
    );
}

#[test]
fn a_negative_source_ends_its_client() {
    let session = Session::start();
    let (client, _window) = cropped_window(&session);
    let error = viewport::crop(&surface(&client), (-1.0, 0.0, 10.0, 10.0), None)
        .err()
        .expect("the client ended");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wp_viewport", 0)
    );
}

#[test]
fn a_surface_has_one_viewport_at_a_time() {
    let session = Session::start();
    let (client, _window) = cropped_window(&session);
    let mut viewed =
        viewport::crop(&surface(&client), (0.0, 0.0, 60.0, 40.0), None).expect("the crop taken");
    let error = viewed.again().expect("the second viewport refused");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wp_viewporter", 0)
    );
}

#[test]
fn a_viewport_may_be_destroyed_after_its_surface_but_not_set() {
    let session = Session::start();
    let (client, _window) = cropped_window(&session);
    let surface = surface(&client);
    let error = viewport::outlive_surface(&surface, false);
    assert!(error.is_none(), "{error:?}");
    let error = viewport::outlive_surface(&surface, true).expect("the client ended");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wp_viewport", 3)
    );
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
