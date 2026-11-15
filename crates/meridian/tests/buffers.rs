//! How clients hand over what they draw.

use crate::support;
use std::{
    fs::File,
    os::fd::{AsFd, BorrowedFd},
};

use meridian::control::Request;
use meridian_kms::drm::{self, control::Device as _};
use support::{
    BLUE, Decorations, Heard, RED, Session, Solid, assert_color,
    capture::{Capture, Source},
    close_to,
    dmabuf::{self, ARGB8888, LINEAR, Outcome},
    pixel,
    shm::{self, Asked},
    solid::Running,
    syncobj::{self, Points},
    viewport, wait_until,
};
use wayland_client::protocol::{wl_shm, wl_surface::WlSurface};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1::Error as ParamsError;

#[test]
fn a_window_drawn_on_the_gpu_shows() {
    let session = Session::start();
    let (_client, window) = session.open_window(Solid::new("gpu", 0xFF0000).dmabuf());
    session.settle();
    let middle = (window.x + window.width / 2, window.y + window.height / 2);
    assert_color(&session.screenshot(), middle, RED);
}

mod yuv {
    use wayland_protocols::wp::color_representation::v1::client::wp_color_representation_surface_v1::{
        Coefficients, Range,
    };

    use super::*;

    /// Pure red in BT.601 and in BT.709, both limited to 16-235, and in
    /// BT.709 in ten bits, limited to 64-940.
    const RED_601: [u8; 3] = [81, 90, 240];
    const RED_709: [u8; 3] = [63, 102, 240];
    const RED_709_TEN: [u16; 3] = [250, 409, 960];

    fn middle_of(session: &Session, window: &meridian::control::WindowInfo) -> [u8; 3] {
        session.settle();
        session
            .screenshot()
            .pixel(window.x + window.width / 2, window.y + window.height / 2)
    }

    #[test]
    fn a_buffer_saying_nothing_is_taken_as_bt709() {
        let session = Session::start();
        let (_client, window) = session.open_window(Solid::new("video", 0).nv12(RED_709));
        session.settle();
        let middle = (window.x + window.width / 2, window.y + window.height / 2);
        assert_color(&session.screenshot(), middle, RED);
    }

    #[test]
    fn a_buffer_of_ten_bits_a_sample_shows_in_its_colours() {
        let session = Session::start();
        let (_client, window) = session.open_window(Solid::new("video", 0).p010(RED_709_TEN));
        session.settle();
        let middle = (window.x + window.width / 2, window.y + window.height / 2);
        assert_color(&session.screenshot(), middle, RED);
    }

    #[test]
    fn a_buffer_is_read_by_the_equations_it_says() {
        let session = Session::start();
        let (_client, window) = session.open_window(
            Solid::new("video", 0)
                .nv12(RED_601)
                .said(Coefficients::Bt601, Range::Limited),
        );
        session.settle();
        let middle = (window.x + window.width / 2, window.y + window.height / 2);
        assert_color(&session.screenshot(), middle, RED);
    }

    #[test]
    fn the_same_buffer_read_by_other_equations_is_another_colour() {
        let session = Session::start();
        let (_client, window) = session.open_window(
            Solid::new("video", 0)
                .nv12(RED_601)
                .said(Coefficients::Bt709, Range::Limited),
        );
        let [_, green, _] = middle_of(&session, &window);
        assert!(green > 16, "green is {green}: the equations were not used");
    }

    #[test]
    fn full_range_stretches_to_the_ends() {
        let session = Session::start();
        // Luma 16 is black in limited range, and only near it in full.
        let (_client, window) = session.open_window(
            Solid::new("video", 0)
                .nv12([235, 128, 128])
                .said(Coefficients::Bt709, Range::Full),
        );
        let [_, green, _] = middle_of(&session, &window);
        assert!(green.abs_diff(235) <= 3, "green is {green}, not 235");
    }

    #[test]
    fn saying_yuv_of_a_buffer_holding_rgb_is_an_error() {
        let session = Session::start();
        let error = dmabuf::yuv_said_of_rgb(session.connect()).expect("the client ended");
        assert_eq!(
            (error.object_interface.as_str(), error.code),
            ("wp_color_representation_surface_v1", 3)
        );
    }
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
fn a_single_pixel_seen_through_blends_with_what_is_under_it() {
    let session = Session::start();
    let (_client, window, surface) = green_window(&session);
    let _painted = pixel::subsurface(&surface, [0x80, 0, 0, 0x80], (40, 40));
    session.settle();
    assert_color(
        &session.screenshot(),
        (window.x + 20, window.y + 20),
        [0x80, 0x7F, 0],
    );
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

fn doomed_window(session: &Session) -> (Running, WlSurface) {
    let (client, _window) = session.open_window(Solid::new("synced", 0xFF0000).with_input());
    let surface = surface(&client);
    (client, surface)
}

#[test]
fn a_commit_is_given_both_points_exactly_when_it_attaches_a_buffer_on_the_gpu() {
    let session = Session::start();
    for (points, with_buffer, ended) in [
        (Points::None, false, None),
        (Points::None, true, Some(4)),
        (Points::Acquire, false, Some(3)),
        (Points::Release, false, Some(3)),
        (Points::Acquire, true, Some(5)),
        (Points::Conflicting, true, Some(6)),
        (Points::Both, true, Some(2)),
        (Points::Apart, true, Some(2)),
    ] {
        let (_client, surface) = doomed_window(&session);
        let error = syncobj::commit(&surface, points, with_buffer);
        assert_eq!(
            error.map(|error| (error.object_interface, error.code)),
            ended.map(|code| ("wp_linux_drm_syncobj_surface_v1".to_owned(), code)),
            "{points:?}, with a buffer: {with_buffer}"
        );
    }
}

#[test]
fn a_surface_has_one_syncobj_object_at_a_time() {
    let session = Session::start();
    let (_client, surface) = doomed_window(&session);
    let error = syncobj::twice(&surface).expect("the second object refused");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wp_linux_drm_syncobj_manager_v1", 0)
    );
}

#[test]
fn a_surface_synced_no_longer_takes_buffers_without_points_and_may_be_synced_again() {
    let session = Session::start();
    let (_client, surface) = doomed_window(&session);
    let error = syncobj::sync_again(&surface);
    assert!(error.is_none(), "{error:?}");
}

#[test]
fn a_syncobj_object_may_outlive_its_surface_but_is_given_no_points_after() {
    let session = Session::start();
    let (_client, surface) = doomed_window(&session);
    let error = syncobj::outlive_surface(&surface, false);
    assert!(error.is_none(), "{error:?}");
    let (_client, surface) = doomed_window(&session);
    let error = syncobj::outlive_surface(&surface, true).expect("the point refused");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wp_linux_drm_syncobj_surface_v1", 1)
    );
}

#[test]
fn a_file_that_is_no_sync_object_is_no_timeline() {
    let session = Session::start();
    let (_client, surface) = doomed_window(&session);
    let error = syncobj::import_no_timeline(&surface).expect("the timeline refused");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wp_linux_drm_syncobj_manager_v1", 1)
    );
}

fn green_window(session: &Session) -> (Running, meridian::control::WindowInfo, WlSurface) {
    let (client, window) = session.open_window(
        Solid::new("synced", 0x00FF00)
            .decorations(Decorations::Client)
            .with_input(),
    );
    let surface = surface(&client);
    session.settle();
    (client, window, surface)
}

#[test]
fn a_buffer_is_shown_once_its_acquire_point_is_signalled() {
    let session = Session::start();
    let (_client, window, surface) = green_window(&session);
    let waiting = syncobj::waiting_subsurface(&surface, (40, 40));
    let corner = (window.x + 20, window.y + 20);
    session.settle();
    let color = session.screenshot().pixel(corner.0, corner.1);
    assert!(
        !close_to(color, RED),
        "drawn before its point: {color:02x?}"
    );
    waiting.signal(1);
    wait_until(
        || close_to(session.screenshot().pixel(corner.0, corner.1), RED),
        "the buffer shown once its point is signalled",
    );
}

#[test]
fn a_buffer_shown_is_given_back_at_its_release_point_once_replaced() {
    let session = Session::start();
    let (_client, window, surface) = green_window(&session);
    let mut waiting = syncobj::waiting_subsurface(&surface, (40, 40));
    waiting.signal(1);
    wait_until(
        || {
            close_to(
                session.screenshot().pixel(window.x + 20, window.y + 20),
                RED,
            )
        },
        "the buffer shown",
    );
    session.settle();
    assert!(!waiting.released(1), "the buffer shown is kept");
    waiting.replace(2);
    wait_until(
        || waiting.released(1),
        "the buffer given back once replaced",
    );
    session.settle();
    assert!(!waiting.released(2), "the buffer shown now is kept");
}

#[test]
fn a_buffer_captured_is_given_back_once_replaced() {
    let session = Session::start();
    let (_client, window, surface) = green_window(&session);
    let mut waiting = syncobj::waiting_subsurface(&surface, (40, 40));
    waiting.signal(1);
    wait_until(
        || {
            close_to(
                session.screenshot().pixel(window.x + 20, window.y + 20),
                RED,
            )
        },
        "the buffer shown",
    );
    let capture = Capture::new(session.connect(), &Source::Window("synced"));
    let shot = capture.take();
    assert!(close_to(shot.image().pixel(20, 20), RED));
    waiting.replace(2);
    wait_until(
        || waiting.released(1),
        "the buffer given back once replaced",
    );
}

#[test]
fn a_window_whose_subsurface_goes_before_its_buffer_is_drawn_is_held_back_no_longer() {
    let session = Session::start();
    let (_client, window, surface) = green_window(&session);
    let mut waiting = syncobj::waiting_subsurface(&surface, (40, 40));
    waiting.destroy();
    wait_until(|| waiting.released(1), "the buffer never shown given back");
    session.request(Request::Resize {
        window: window.id,
        width: window.width + 100,
        height: window.height,
    });
    wait_until(
        || session.window(window.id).width == window.width + 100,
        "the window resized",
    );
}

#[test]
fn shared_memory_asked_for_wrongly_ends_its_client() {
    let session = Session::start();
    for (asked, ended) in [
        (Asked::EmptyPool, Some(("wl_shm", 1))),
        (Asked::PipePool, Some(("wl_shm", 2))),
        (Asked::UnknownFormat, Some(("wl_shm_pool", 0))),
        (Asked::ShortStride, Some(("wl_shm_pool", 1))),
        (Asked::PastPool, Some(("wl_shm_pool", 1))),
        (Asked::NegativeOffset, Some(("wl_shm_pool", 1))),
        (Asked::Shrunk, Some(("wl_shm_pool", 2))),
        (Asked::Emptied, Some(("wl_shm_pool", 2))),
        (Asked::Grown, None),
    ] {
        let (_client, surface) = doomed_window(&session);
        let error = shm::ask(&surface, asked);
        assert_eq!(
            error.map(|error| (error.object_interface, error.code)),
            ended.map(|(interface, code)| (interface.to_owned(), code)),
            "{asked:?}"
        );
    }
}

#[test]
fn a_buffer_whose_file_is_cut_under_it_ends_its_client() {
    let session = Session::start();
    let (_client, _window, surface) = green_window(&session);
    let mut shown = shm::subsurface(&surface, wl_shm::Format::Argb8888, [0, 0, 0xFF, 0xFF], true);
    let error = shown.ended().expect("the client ended");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wl_buffer", 2)
    );
}

#[test]
fn a_buffer_in_memory_shows_in_the_byte_order_of_its_format() {
    let session = Session::start();
    let (_client, window, surface) = green_window(&session);
    assert!(shm::offers(&surface, wl_shm::Format::Abgr8888));
    let _shown = shm::subsurface(
        &surface,
        wl_shm::Format::Abgr8888,
        [0xFF, 0, 0, 0xFF],
        false,
    );
    session.settle();
    assert_color(&session.screenshot(), (window.x + 8, window.y + 8), RED);
}

#[test]
fn a_buffer_in_memory_whose_rows_are_padded_shows_none_of_the_padding() {
    let session = Session::start();
    let (_client, window, surface) = green_window(&session);
    let _shown = shm::padded_subsurface(&surface, [0, 0, 0xFF, 0xFF], [0xFF, 0, 0, 0xFF]);
    session.settle();
    let shot = session.screenshot();
    for (x, y) in [(14, 2), (8, 8), (1, 14), (14, 14)] {
        assert_color(&shot, (window.x + x, window.y + y), RED);
    }
}

const RED_ARGB: [u8; 4] = [0, 0, 0xFF, 0xFF];
const BLUE_ARGB: [u8; 4] = [0xFF, 0, 0, 0xFF];

fn wide_window(session: &Session) -> (Running, meridian::control::WindowInfo, WlSurface) {
    let (client, window) = session.open_window(
        Solid::new("wide", 0x00FF00)
            .decorations(Decorations::Client)
            .size(900, 600)
            .with_input(),
    );
    let surface = surface(&client);
    session.settle();
    (client, window, surface)
}

#[test]
fn a_large_buffer_in_memory_shown_is_read_ahead_whole_and_then_where_it_changed() {
    let folder = tempfile::tempdir().unwrap();
    let log = folder.path().join("pacing");
    let session = Session::configured(|config| config.pacing_log = Some(log.clone()));
    let lines = || std::fs::read_to_string(&log).unwrap();
    for desync in [false, true] {
        let (_client, window, surface) = wide_window(&session);
        let at = |x, y| (window.x + x, window.y + y);
        let before = lines().lines().count();
        let mut canvas = shm::canvas(&surface, (1024, 512), RED_ARGB, desync);
        let read = format!(" surface={}", canvas.surface_id());
        let reads = || {
            lines()
                .lines()
                .skip(before)
                .filter(|line| line.starts_with("read ") && line.ends_with(&read))
                .count()
        };
        session.settle();
        assert_eq!(reads(), 0, "a buffer never drawn read ahead");
        canvas.paint((0, 0, 1024, 512), BLUE_ARGB);
        session.settle();
        assert_color(&session.screenshot(), at(8, 400), BLUE);
        canvas.paint((0, 0, 1024, 300), RED_ARGB);
        session.settle();
        let shot = session.screenshot();
        assert_color(&shot, at(8, 8), RED);
        assert_color(&shot, at(8, 400), BLUE);
        assert_eq!(reads(), 2, "desync: {desync}");
    }
}

#[test]
fn a_large_buffer_in_memory_made_another_size_shows_whole() {
    let session = Session::start();
    let (_client, window, surface) = wide_window(&session);
    let mut canvas = shm::canvas(&surface, (1024, 512), RED_ARGB, false);
    session.settle();
    canvas.resize((800, 560), BLUE_ARGB);
    session.settle();
    let shot = session.screenshot();
    for (x, y) in [(8, 8), (700, 8), (8, 500), (700, 500)] {
        assert_color(&shot, (window.x + x, window.y + y), BLUE);
    }
}

#[test]
fn a_large_buffer_whose_file_is_cut_under_it_ends_its_client() {
    let session = Session::start();
    let (_client, _window, surface) = green_window(&session);
    let mut canvas = shm::canvas(&surface, (1024, 512), RED_ARGB, false);
    canvas.cut();
    let error = canvas.ended().expect("the client ended");
    assert_eq!(
        (error.object_interface.as_str(), error.code),
        ("wl_buffer", 2)
    );
}

fn ended(outcome: &Outcome) -> Option<u32> {
    match outcome {
        Outcome::Ended(error) => {
            assert_eq!(error.object_interface, "zwp_linux_buffer_params_v1");
            Some(error.code)
        }
        _ => None,
    }
}

#[test]
fn a_buffer_on_the_gpu_asked_for_wrongly_ends_its_client() {
    let session = Session::start();
    for (asked, error) in [
        (dmabuf::Asked::PlaneOutOfRange, ParamsError::PlaneIdx),
        (dmabuf::Asked::PlaneTwice, ParamsError::PlaneSet),
        (dmabuf::Asked::MixedModifiers, ParamsError::InvalidFormat),
        (dmabuf::Asked::NoPlanes, ParamsError::Incomplete),
        (dmabuf::Asked::ExtraPlane, ParamsError::Incomplete),
        (dmabuf::Asked::NoFirstPlane, ParamsError::Incomplete),
        (dmabuf::Asked::NoWidth, ParamsError::InvalidDimensions),
        (dmabuf::Asked::UnknownFormat, ParamsError::InvalidFormat),
        (dmabuf::Asked::UnofferedFormat, ParamsError::InvalidFormat),
        (dmabuf::Asked::UnofferedModifier, ParamsError::InvalidFormat),
        (dmabuf::Asked::PastTheEnd, ParamsError::OutOfBounds),
        (dmabuf::Asked::HugeStride, ParamsError::OutOfBounds),
        (dmabuf::Asked::LastRowOnly, ParamsError::OutOfBounds),
        (dmabuf::Asked::MadeTwice, ParamsError::AlreadyUsed),
        (dmabuf::Asked::AddedAfter, ParamsError::AlreadyUsed),
        (dmabuf::Asked::ShortDevice, ParamsError::InvalidDevTSize),
    ] {
        for immediately in [false, true] {
            let outcome = dmabuf::ask(session.connect(), 6, asked, immediately);
            assert_eq!(
                ended(&outcome),
                Some(error as u32),
                "{asked:?}, immediately: {immediately}: {outcome:?}"
            );
        }
    }
    for immediately in [false, true] {
        let outcome = dmabuf::ask(session.connect(), 6, dmabuf::Asked::Rightly, immediately);
        assert!(matches!(outcome, Outcome::Created), "{outcome:?}");
    }
}

#[test]
fn a_buffer_on_the_gpu_is_checked_as_its_version_asks() {
    let session = Session::start();
    // Planes of mixed modifiers are refused from version 5 on; before, the
    // second plane is one too many for the first plane's modifier.
    let outcome = dmabuf::ask(session.connect(), 4, dmabuf::Asked::MixedModifiers, true);
    assert_eq!(
        ended(&outcome),
        Some(ParamsError::Incomplete as u32),
        "{outcome:?}"
    );
    // A modifier never offered is refused from version 4 on.
    let outcome = dmabuf::ask(session.connect(), 4, dmabuf::Asked::UnofferedModifier, true);
    assert_eq!(
        ended(&outcome),
        Some(ParamsError::InvalidFormat as u32),
        "{outcome:?}"
    );
    // Without the layouts of version 4, a format never offered is still
    // refused, and the planes are still to be consecutive.
    let outcome = dmabuf::ask(session.connect(), 3, dmabuf::Asked::UnofferedFormat, true);
    assert_eq!(
        ended(&outcome),
        Some(ParamsError::InvalidFormat as u32),
        "{outcome:?}"
    );
    let outcome = dmabuf::ask(session.connect(), 3, dmabuf::Asked::NoFirstPlane, true);
    assert_eq!(
        ended(&outcome),
        Some(ParamsError::Incomplete as u32),
        "{outcome:?}"
    );
    // Before version 4, a modifier never offered is left to the GPU, which
    // does not take it.
    let outcome = dmabuf::ask(
        session.connect(),
        3,
        dmabuf::Asked::UnofferedModifier,
        false,
    );
    assert!(matches!(outcome, Outcome::Failed), "{outcome:?}");
    let outcome = dmabuf::ask(session.connect(), 3, dmabuf::Asked::UnofferedModifier, true);
    assert_eq!(
        ended(&outcome),
        Some(ParamsError::InvalidWlBuffer as u32),
        "{outcome:?}"
    );
}

#[test]
fn an_interlaced_buffer_on_the_gpu_is_refused() {
    let session = Session::start();
    let outcome = dmabuf::ask(session.connect(), 6, dmabuf::Asked::Interlaced, false);
    assert!(matches!(outcome, Outcome::Failed), "{outcome:?}");
    let outcome = dmabuf::ask(session.connect(), 6, dmabuf::Asked::Interlaced, true);
    assert_eq!(
        ended(&outcome),
        Some(ParamsError::InvalidWlBuffer as u32),
        "{outcome:?}"
    );
    assert!(session.alive());
}

#[test]
fn clients_are_told_to_make_their_buffers_on_the_gpu_drawing_them() {
    use std::os::unix::fs::MetadataExt;

    let session = Session::start();
    let gpu = support::solid::render_node_file()
        .metadata()
        .expect("the render node")
        .rdev()
        .to_ne_bytes()
        .to_vec();
    for (version, of_surface) in [(4, false), (5, false), (6, false), (5, true), (6, true)] {
        let told = dmabuf::feedback(session.connect(), version, of_surface);
        let at = format!("version {version}, of a surface: {of_surface}");
        assert_eq!(told.main_device, (version < 6).then(|| gpu.clone()), "{at}");
        assert!(told.sealed, "{at}");
        assert!(told.table.contains(&(ARGB8888, LINEAR)), "{at}");
        let [tranche] = told.tranches.as_slice() else {
            panic!("{at}: {:?}", told.tranches);
        };
        assert_eq!(tranche.device, gpu, "{at}");
        // Sampling, a flag since version 6.
        assert_eq!(tranche.flags, if version < 6 { 0 } else { 2 }, "{at}");
        let mut indices = tranche.indices.clone();
        indices.sort_unstable();
        assert_eq!(
            indices,
            (0..u16::try_from(told.table.len()).expect("a table indexed")).collect::<Vec<_>>(),
            "{at}: every format offered once"
        );
    }
}

#[test]
fn clients_from_before_feedback_are_told_the_formats_as_they_bind() {
    let session = Session::start();
    let mut table = dmabuf::feedback(session.connect(), 6, false).table;
    table.sort_unstable();
    let mut modifiers = dmabuf::offered(session.connect(), 3);
    modifiers.sort_unstable();
    assert_eq!(
        modifiers,
        table
            .iter()
            .map(|&(format, modifier)| (format, Some(modifier)))
            .collect::<Vec<_>>()
    );
    let mut linear: Vec<_> = table
        .iter()
        .filter(|&&(_, modifier)| modifier == LINEAR)
        .map(|&(format, _)| (format, None))
        .collect();
    linear.dedup();
    for version in [1, 2] {
        let mut formats = dmabuf::offered(session.connect(), version);
        formats.sort_unstable();
        assert_eq!(formats, linear, "version {version}");
        assert!(formats.contains(&(ARGB8888, None)));
    }
    assert_eq!(dmabuf::offered(session.connect(), 4), []);
}
