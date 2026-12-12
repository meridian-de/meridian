use super::{
    ColorEncoding, DamageRect, FramePusher, FrameSink, FrameSlot, OwnedDmabuf, OwnedDmabufPlane,
    ReleaseCallback,
    dmabuf::dmabuf_plane_ids,
    present::{PendingV9Present, attach_acquire_sync, attach_release_sync, wait_v9_acquire},
    pusher::{CachedPushedSlot, MAX_PUSHED_DMABUF_SLOTS, wrap_release},
    shm::{copy_damaged_rows, validate_shm_geometry},
    sink::{FrameSlotInner, ReleaseGuard, fire_callbacks},
};
use crate::protocol::{
    meridian_canvas_image_v1::MeridianCanvasImageV1,
    meridian_canvas_manager_v1::MeridianCanvasManagerV1,
};

#[cfg(feature = "own-drawing")]
#[test]
fn own_release_defers_until_drop_after_fenced() {
    use meridian_vulkan::Fenced;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    let mut loop_ = meridian_loop::Loop::new().expect("loop");
    let fired = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&fired);
    let guard = super::present::OwnRelease::new(Box::new(move || {
        flag.store(true, Ordering::SeqCst);
    }));

    // Create a pipe fd whose read end becomes readable once write_fd closes.
    let (read_fd, write_fd) = rustix::pipe::pipe().expect("pipe");
    assert!(guard.fenced(std::os::fd::AsFd::as_fd(&read_fd)));
    assert!(
        !fired.load(Ordering::SeqCst),
        "fenced must not fire synchronously"
    );
    drop(guard);
    assert!(
        !fired.load(Ordering::SeqCst),
        "must wait for fence fd readability"
    );
    drop(write_fd);
    loop_.turn(Some(Duration::from_millis(50))).expect("turn");
    assert!(
        fired.load(Ordering::SeqCst),
        "must fire once fence fd becomes readable"
    );
}

#[test]
fn frame_fit_exact_crop_math_avoids_stretch() {
    // Texture larger than widget: crop to widget physical size.
    let room = (200.0_f32, 100.0_f32);
    let scale = 2.0_f32;
    let tex_larger = (400_u32, 300_u32);
    let dst_w = room.0.min(tex_larger.0 as f32).max(0.0);
    let dst_h = room.1.min(tex_larger.1 as f32).max(0.0);
    assert_eq!((dst_w, dst_h), (200.0, 100.0));
    assert_eq!((dst_w / scale, dst_h / scale), (100.0, 50.0));

    // Texture smaller than widget (mid-grow): clamp dst rect to texture size.
    let tex_smaller = (120_u32, 80_u32);
    let dst_w = room.0.min(tex_smaller.0 as f32).max(0.0);
    let dst_h = room.1.min(tex_smaller.1 as f32).max(0.0);
    assert_eq!((dst_w, dst_h), (120.0, 80.0));
    assert_eq!((dst_w / scale, dst_h / scale), (60.0, 40.0));
}

#[test]
fn copy_damaged_rows_updates_only_clamped_damage_rects() {
    use std::{fs::File, io::Read, io::Seek};

    let file = File::from(
        rustix::fs::memfd_create("damage-test", rustix::fs::MemfdFlags::CLOEXEC).unwrap(),
    );
    // 4x4 ARGB8888 buffer (stride 16, total 64 bytes), initialized to 0x11.
    let initial = vec![0x11_u8; 64];
    let written = copy_damaged_rows(&file, &initial, (4, 4, 16), &[]).unwrap();
    assert_eq!(written, 64);

    // Update only 2x2 rect at (1, 1) with 0xEE, plus an out-of-bounds rect that clamps safely.
    let updated = vec![0xEE_u8; 64];
    let damage = [
        DamageRect {
            x: 1,
            y: 1,
            width: 2,
            height: 2,
        },
        DamageRect {
            x: 10,
            y: 10,
            width: 4,
            height: 4,
        },
    ];
    let written = copy_damaged_rows(&file, &updated, (4, 4, 16), &damage).unwrap();
    assert_eq!(written, 2 * 2 * 4);

    let mut reader = file;
    reader.rewind().unwrap();
    let mut buf = Vec::new();
    reader.read_to_end(&mut buf).unwrap();
    assert_eq!(buf.len(), 64);
    for y in 0..4 {
        for x in 0..4 {
            let off = y * 16 + x * 4;
            let expected = if (1..3).contains(&x) && (1..3).contains(&y) {
                [0xEE; 4]
            } else {
                [0x11; 4]
            };
            assert_eq!(&buf[off..off + 4], &expected, "pixel ({x}, {y})");
        }
    }
}

#[test]
fn validate_shm_geometry_rejects_empty_and_undersized_strides() {
    assert!(validate_shm_geometry(0, 4, 16).is_err());
    assert!(validate_shm_geometry(4, 0, 16).is_err());
    assert!(validate_shm_geometry(4, 4, 0).is_err());
    assert!(validate_shm_geometry(4, 4, 12).is_err());
    assert_eq!(validate_shm_geometry(4, 4, 16).unwrap(), (4, 4, 16, 64));
}

#[test]
fn sender_frame_sink_and_pusher_deliver_frames_without_rebuilding_views() {
    use std::cell::Cell;

    fn assert_send_sync<T: Send + Sync + Clone>() {}

    struct Player {
        sink: FrameSink,
        builds: Cell<usize>,
    }
    impl crate::App for Player {
        type Message = ();
        fn update(&mut self, (): ()) {}
        fn body(&self, _: &crate::Context) -> crate::Body<()> {
            self.builds.set(self.builds.get() + 1);
            crate::Body::page(crate::Page::new(crate::frame_sink(&self.sink)))
        }
    }

    assert_send_sync::<FramePusher>();

    let mut driver = crate::testing::AppDriver::new(|sender| Player {
        sink: sender.frame_sink(),
        builds: Cell::new(0),
    });
    let initial_builds = driver.with(|app| app.builds.get());
    let pusher = driver.with(|app| app.sink.pusher());
    assert!(pusher.is_connected());

    // Push two frames from a background thread; latest coalesces onto the sink.
    let worker = pusher.clone();
    std::thread::spawn(move || {
        assert!(worker.push_pixels(4, 4, 16, vec![0xAA; 64]));
        assert!(worker.push_pixels(8, 6, 32, vec![0xBB; 192]));
    })
    .join()
    .expect("worker thread");

    driver.run_until("pushed frame reaches sink", |d| {
        d.with(|app| app.sink.size()) == Some((8, 6))
    });
    assert_eq!(
        driver.with(|app| app.builds.get()),
        initial_builds,
        "FramePusher must update pixels without rebuilding App::body()"
    );

    assert!(pusher.clear());
    driver.run_until("clear reaches sink", |d| {
        d.with(|app| app.sink.size()).is_none()
    });
    assert_eq!(driver.with(|app| app.builds.get()), initial_builds);

    drop(driver);
    assert!(
        !pusher.is_connected(),
        "dropping FrameSink must disconnect FramePusher"
    );
    assert!(!pusher.push_pixels(2, 2, 8, vec![0; 16]));
}

struct TestCamera {
    sink: FrameSink,
    builds: std::cell::Cell<usize>,
}

impl crate::App for TestCamera {
    type Message = ();
    fn update(&mut self, (): ()) {}
    fn body(&self, _: &crate::Context) -> crate::Body<()> {
        self.builds.set(self.builds.get() + 1);
        crate::Body::page(crate::Page::new(crate::frame_sink_contain(&self.sink)))
    }
}

fn test_nv12(width: u32, height: u32) -> OwnedDmabuf {
    let y = rustix::fs::memfd_create("y", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd y");
    let uv = rustix::fs::memfd_create("uv", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd uv");
    OwnedDmabuf {
        width,
        height,
        fourcc: drm_fourcc::DrmFourcc::Nv12 as u32,
        modifier: 0,
        planes: vec![
            OwnedDmabufPlane {
                fd: y,
                offset: 0,
                stride: width,
            },
            OwnedDmabufPlane {
                fd: uv,
                offset: 0,
                stride: width,
            },
        ],
        encoding: ColorEncoding::FULL_BT709,
    }
}

#[test]
fn frame_pusher_dmabuf_coalesces_and_releases_every_frame_without_rebuilds() {
    use std::{
        cell::Cell,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    let mut driver = crate::testing::AppDriver::new(|sender| TestCamera {
        sink: sender.frame_sink(),
        builds: Cell::new(0),
    });
    let initial_builds = driver.with(|app| app.builds.get());
    let pusher = driver.with(|app| app.sink.pusher());
    let released = Arc::new(AtomicUsize::new(0));

    let worker = pusher.clone();
    let r1 = Arc::clone(&released);
    let r2 = Arc::clone(&released);
    std::thread::spawn(move || {
        assert!(worker.push_dmabuf(test_nv12(320, 240), None, move || {
            r1.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(
            worker.push_dmabuf_slot(0, test_nv12(640, 480), None, move || {
                r2.fetch_add(1, Ordering::SeqCst);
            })
        );
    })
    .join()
    .expect("worker thread");

    driver.run_until("pushed dmabuf reaches sink", |d| {
        d.with(|app| app.sink.size()) == Some((640, 480))
    });
    assert_eq!(released.load(Ordering::SeqCst), 2);
    assert_eq!(driver.with(|app| app.builds.get()), initial_builds);

    drop(driver);
    let r3 = Arc::clone(&released);
    assert!(!pusher.push_dmabuf(test_nv12(160, 120), None, move || {
        r3.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(
        released.load(Ordering::SeqCst),
        3,
        "disconnected push must still release caller buffer"
    );
}

#[test]
fn frame_pusher_register_and_present_dmabuf_slot_avoids_per_frame_fds() {
    use std::{
        cell::Cell,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    let mut driver = crate::testing::AppDriver::new(|sender| TestCamera {
        sink: sender.frame_sink(),
        builds: Cell::new(0),
    });
    let initial_builds = driver.with(|app| app.builds.get());
    let pusher = driver.with(|app| app.sink.pusher());
    let released = Arc::new(AtomicUsize::new(0));

    // Unregistered slot returns false and still runs the release callback.
    let r_unreg = Arc::clone(&released);
    assert!(!pusher.present_dmabuf_slot(7, None, move || {
        r_unreg.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(released.load(Ordering::SeqCst), 1);

    // Invalid geometry is rejected on registration.
    assert!(!pusher.register_dmabuf_slot(7, test_nv12(0, 240)));
    assert!(!pusher.present_dmabuf_slot(7, None, || {}));

    // Register two slots once, then present back-to-back from a worker thread
    // without passing OwnedDmabuf on present.
    let worker = pusher.clone();
    let r1 = Arc::clone(&released);
    let r2 = Arc::clone(&released);
    std::thread::spawn(move || {
        assert!(worker.register_dmabuf_slot(0, test_nv12(320, 240)));
        assert!(worker.register_dmabuf_slot(1, test_nv12(640, 480)));
        assert!(worker.present_dmabuf_slot(0, None, move || {
            r1.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(worker.present_dmabuf_slot(1, None, move || {
            r2.fetch_add(1, Ordering::SeqCst);
        }));
    })
    .join()
    .expect("worker thread");

    driver.run_until("presented registered slot reaches sink", |d| {
        d.with(|app| app.sink.size()) == Some((640, 480))
    });
    assert_eq!(released.load(Ordering::SeqCst), 3);
    assert_eq!(driver.with(|app| app.builds.get()), initial_builds);

    let r3 = Arc::clone(&released);
    assert!(pusher.present_dmabuf_slot(0, None, move || {
        r3.fetch_add(1, Ordering::SeqCst);
    }));
    driver.run_until("second slot present reaches sink", |d| {
        d.with(|app| app.sink.size()) == Some((320, 240))
    });
    assert_eq!(released.load(Ordering::SeqCst), 4);

    // Invalidating slots clears registrations; back-to-back re-register + present works.
    pusher.invalidate_slots();
    let r_inv = Arc::clone(&released);
    assert!(!pusher.present_dmabuf_slot(0, None, move || {
        r_inv.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(released.load(Ordering::SeqCst), 5);

    assert!(pusher.register_dmabuf_slot(0, test_nv12(800, 600)));
    let r4 = Arc::clone(&released);
    assert!(pusher.present_dmabuf_slot(0, None, move || {
        r4.fetch_add(1, Ordering::SeqCst);
    }));
    driver.run_until("re-registered slot reaches sink", |d| {
        d.with(|app| app.sink.size()) == Some((800, 600))
    });
    assert_eq!(released.load(Ordering::SeqCst), 6);

    // Disconnected sink rejects both registration and presentation while releasing.
    drop(driver);
    assert!(!pusher.register_dmabuf_slot(2, test_nv12(160, 120)));
    let r5 = Arc::clone(&released);
    assert!(!pusher.present_dmabuf_slot(0, None, move || {
        r5.fetch_add(1, Ordering::SeqCst);
    }));
    assert_eq!(released.load(Ordering::SeqCst), 7);
}

#[test]
fn dmabuf_plane_ids_distinguish_reallocated_fds_and_release_guard_runs_on_drop() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let make = || {
        let fd =
            rustix::fs::memfd_create("slot-id", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd");
        OwnedDmabuf {
            width: 64,
            height: 64,
            fourcc: drm_fourcc::DrmFourcc::Nv12 as u32,
            modifier: 0,
            planes: vec![OwnedDmabufPlane {
                fd,
                offset: 0,
                stride: 64,
            }],
            encoding: ColorEncoding::LIMITED_BT709,
        }
    };
    let first = make();
    let second = make();
    let id1 = dmabuf_plane_ids(&first).expect("fstat first");
    let id2 = dmabuf_plane_ids(&second).expect("fstat second");
    assert_ne!(id1, id2);

    let fired = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&fired);
    {
        let _guard = ReleaseGuard::new(Some(Box::new(move || {
            flag.store(true, Ordering::SeqCst);
        })));
    }
    assert!(fired.load(Ordering::SeqCst));
}

#[test]
fn attach_acquire_sync_preserves_fence_fd_without_drm_device() {
    use std::{fs::File, io::Write, os::unix::net::UnixStream};
    use wayland_client::{Connection, Proxy};

    let (client, _server) = UnixStream::pair().expect("socket pair");
    let connection = Connection::from_socket(client).expect("wayland connection");
    let manager = MeridianCanvasManagerV1::inert(connection.backend().downgrade());
    let sink = FrameSink::headless();
    let (read_fd, write_fd) = rustix::pipe::pipe().expect("pipe");
    let mut writer = File::from(write_fd);

    let mut live = sink.0.borrow_mut();
    let kept_sync = attach_acquire_sync(&mut live, &manager, Some(read_fd)).expect("acquire sync");
    assert!(
        writer.write_all(b"1").is_ok(),
        "acquire sync fd must stay open when no drm syncobj device is available"
    );
    drop(kept_sync);
}

#[test]
fn attach_release_sync_defers_callback_without_drm_device() {
    use std::{
        cell::RefCell,
        os::unix::net::UnixStream,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    use wayland_client::{Connection, Proxy};

    let (client, _server) = UnixStream::pair().expect("socket pair");
    let connection = Connection::from_socket(client).expect("wayland connection");
    let manager = MeridianCanvasManagerV1::inert(connection.backend().downgrade());
    let sink = FrameSink::headless();
    let fired = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&fired);
    let mut guard = ReleaseGuard::new(Some(Box::new(move || {
        flag.store(true, Ordering::SeqCst);
    })));
    let slot_release = RefCell::new(None);

    let mut live = sink.0.borrow_mut();
    let _rel =
        attach_release_sync(&mut live, &manager, &slot_release, &mut guard).expect("release sync");
    assert!(
        !fired.load(Ordering::SeqCst),
        "release callback must not run before presentation when drm_device is None"
    );
    drop(live);
    drop(guard);
    assert!(fired.load(Ordering::SeqCst));
}

fn test_connection() -> (wayland_client::Connection, std::os::unix::net::UnixStream) {
    let (client, server) = std::os::unix::net::UnixStream::pair().expect("socket pair");
    let connection = wayland_client::Connection::from_socket(client).expect("connection");
    (connection, server)
}

fn inert_slot(connection: &wayland_client::Connection, id: u32) -> FrameSlot {
    use wayland_client::Proxy;

    FrameSlot(FrameSlotInner::Compositor {
        id: meridian_canvas::ImageId(id),
        size: (64, 64),
        object: MeridianCanvasImageV1::inert(connection.backend().downgrade()),
        buffer: None,
        release: std::rc::Rc::new(std::cell::RefCell::new(None)),
        connection: connection.clone(),
    })
}

fn test_cached_slot(
    connection: &wayland_client::Connection,
    id: u32,
    last_used: u64,
    in_flight: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> CachedPushedSlot {
    CachedPushedSlot {
        width: 64,
        height: 64,
        fourcc: drm_fourcc::DrmFourcc::Nv12 as u32,
        modifier: 0,
        encoding: ColorEncoding::LIMITED_BT709,
        plane_ids: vec![(0, u64::from(id))],
        slot: inert_slot(connection, id),
        last_used,
        in_flight,
    }
}

fn flag_callback() -> (
    std::sync::Arc<std::sync::atomic::AtomicBool>,
    ReleaseCallback,
) {
    let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = std::sync::Arc::clone(&fired);
    let cb: ReleaseCallback = Box::new(move || {
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    (fired, cb)
}

#[test]
fn pending_v9_preserves_sync_until_superseded_or_cleared() {
    use std::{cell::RefCell, fs::File, io::Write, rc::Rc, sync::atomic::Ordering};

    let sink = FrameSink::headless();
    let (read_one, pipe_one) = rustix::pipe::pipe().expect("pipe one");
    let mut tx_one = File::from(pipe_one);
    let (fired_one, cb_one) = flag_callback();
    let pending_one = PendingV9Present {
        source_id: meridian_canvas::ImageId(1),
        size: (64, 64),
        slot_release: Rc::new(RefCell::new(None)),
        damage: Vec::new(),
        acquire_sync_file: Some(read_one),
        released: Some(cb_one),
    };

    let canceled = sink.0.borrow_mut().queue_pending_v9(pending_one);
    fire_callbacks(canceled);
    assert!(!fired_one.load(Ordering::SeqCst));
    assert!(tx_one.write_all(b"1").is_ok());

    let (read_two, pipe_two) = rustix::pipe::pipe().expect("pipe two");
    let mut tx_two = File::from(pipe_two);
    let (fired_two, cb_two) = flag_callback();
    let pending_two = PendingV9Present {
        source_id: meridian_canvas::ImageId(2),
        size: (128, 64),
        slot_release: Rc::new(RefCell::new(None)),
        damage: Vec::new(),
        acquire_sync_file: Some(read_two),
        released: Some(cb_two),
    };
    let canceled = sink.0.borrow_mut().queue_pending_v9(pending_two);
    fire_callbacks(canceled);
    assert!(fired_one.load(Ordering::SeqCst));
    assert!(!fired_two.load(Ordering::SeqCst));
    assert!(tx_two.write_all(b"1").is_ok());

    sink.clear();
    assert!(fired_two.load(Ordering::SeqCst));
    assert!(sink.0.borrow().pending_v9.is_none());
}

#[test]
fn retired_ephemeral_slots_stay_alive_until_released() {
    use std::sync::atomic::Ordering;

    let (connection, _server) = test_connection();
    let sink = FrameSink::headless();
    let (fired_one, cb_one) = flag_callback();
    let (fired_two, cb_two) = flag_callback();
    let (done_one, wrapped_one) = wrap_release(cb_one);
    let (done_two, wrapped_two) = wrap_release(cb_two);

    {
        let mut live = sink.0.borrow_mut();
        live.retire_slot(done_one, inert_slot(&connection, 1));
        live.retire_slot(done_two, inert_slot(&connection, 2));
        assert_eq!(live.retired_slots.len(), 2);
    }

    wrapped_one();
    assert!(fired_one.load(Ordering::SeqCst));
    {
        let mut live = sink.0.borrow_mut();
        live.prune_retired_slots();
        assert_eq!(live.retired_slots.len(), 1);
    }

    wrapped_two();
    assert!(fired_two.load(Ordering::SeqCst));
    {
        let mut live = sink.0.borrow_mut();
        live.prune_retired_slots();
        assert!(live.retired_slots.is_empty());
    }
}

#[test]
fn pushed_slots_evict_lru_without_dropping_active_or_in_flight() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let (connection, _server) = test_connection();
    let sink = FrameSink::headless();
    let in_flight_one = Arc::new(AtomicBool::new(false));
    let mut live = sink.0.borrow_mut();
    for key in 0..MAX_PUSHED_DMABUF_SLOTS as u64 {
        let flag = (key == 1).then(|| Arc::clone(&in_flight_one));
        live.insert_pushed_slot(
            key,
            test_cached_slot(&connection, key as u32 + 1, key + 1, flag),
        );
    }
    live.active_pushed_slot = Some(0);

    live.insert_pushed_slot(16, test_cached_slot(&connection, 17, 100, None));
    assert_eq!(live.pushed_slots.len(), MAX_PUSHED_DMABUF_SLOTS);
    assert!(live.pushed_slots.contains_key(&0));
    assert!(live.pushed_slots.contains_key(&1));
    assert!(!live.pushed_slots.contains_key(&2));
    assert!(live.pushed_slots.contains_key(&16));

    for (&key, cached) in &mut live.pushed_slots {
        if key != 0 && key != 1 {
            cached.in_flight = Some(Arc::new(AtomicBool::new(false)));
        }
    }
    live.insert_pushed_slot(17, test_cached_slot(&connection, 18, 101, None));
    assert!(live.pushed_slots.contains_key(&0));
    assert!(!live.pushed_slots.contains_key(&1));
    assert_eq!(live.retired_slots.len(), 1);

    in_flight_one.store(true, Ordering::Release);
    live.prune_retired_slots();
    assert!(live.retired_slots.is_empty());
}

#[test]
fn wait_v9_acquire_defers_until_fence_readable_or_clear() {
    use std::{cell::RefCell, rc::Rc, sync::atomic::Ordering, time::Duration};

    let mut loop_ = meridian_loop::Loop::new().expect("event loop");
    let sink = FrameSink::headless();

    let (read_one, write_one) = rustix::pipe::pipe().expect("pipe one");
    let (fired_one, cb_one) = flag_callback();
    let pending_one = PendingV9Present {
        source_id: meridian_canvas::ImageId(1),
        size: (64, 64),
        slot_release: Rc::new(RefCell::new(None)),
        damage: Vec::new(),
        acquire_sync_file: None,
        released: None,
    };
    let mut guard_one = ReleaseGuard::new(Some(cb_one));
    wait_v9_acquire(
        &sink.0,
        sink.0.borrow_mut(),
        read_one,
        pending_one,
        &mut guard_one,
        true,
        Vec::new(),
    );
    loop_.turn(Some(Duration::from_millis(10))).expect("turn");
    assert!(!fired_one.load(Ordering::SeqCst));
    sink.clear();
    assert!(fired_one.load(Ordering::SeqCst));
    drop(write_one);

    let (read_two, write_two) = rustix::pipe::pipe().expect("pipe two");
    let (fired_two, cb_two) = flag_callback();
    let pending_two = PendingV9Present {
        source_id: meridian_canvas::ImageId(2),
        size: (64, 64),
        slot_release: Rc::new(RefCell::new(None)),
        damage: Vec::new(),
        acquire_sync_file: None,
        released: None,
    };
    let mut guard_two = ReleaseGuard::new(Some(cb_two));
    wait_v9_acquire(
        &sink.0,
        sink.0.borrow_mut(),
        read_two,
        pending_two,
        &mut guard_two,
        true,
        Vec::new(),
    );
    assert!(!fired_two.load(Ordering::SeqCst));
    drop(write_two);
    loop_.turn(Some(Duration::from_millis(50))).expect("turn");
    assert!(fired_two.load(Ordering::SeqCst));
    assert!(sink.0.borrow().pending_v9_acquire.is_none());
}

#[cfg(feature = "own-drawing")]
fn test_own_context() -> (
    wayland_client::Connection,
    std::os::unix::net::UnixStream,
    std::rc::Rc<crate::drawing::OwnDrawing>,
    std::cell::RefCell<crate::picture::Pictures>,
) {
    use std::{
        cell::RefCell,
        rc::{Rc, Weak},
    };
    use wayland_client::{Proxy, protocol::wl_compositor::WlCompositor};

    let (connection, server) = test_connection();
    let queue = connection.new_event_queue::<crate::display::Heard>();
    let bound = crate::drawing::Bound {
        compositor: WlCompositor::inert(connection.backend().downgrade()),
        shm: None,
        dmabuf: None,
        fractional: None,
        viewporter: None,
        effects: None,
        syncobj: None,
        presentation: None,
    };
    let drawing = Rc::new(
        crate::drawing::OwnDrawing::open(None, bound, &[], queue.handle())
            .expect("software OwnDrawing"),
    );
    let pictures = RefCell::new(crate::picture::Pictures::new(
        crate::display::Canvases::Own(Rc::clone(&drawing)),
        (None, None),
        queue.handle(),
        Weak::new(),
    ));
    (connection, server, drawing, pictures)
}

#[cfg(feature = "own-drawing")]
#[test]
fn take_own_image_runs_release_callback_on_import_error_and_drop() {
    use std::{os::fd::AsFd, sync::atomic::Ordering};

    let (connection, _server, drawing, pictures) = test_own_context();
    let memfd =
        rustix::fs::memfd_create("bad-dmabuf", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd");
    let plane = super::DmabufPlane {
        fd: memfd.as_fd(),
        offset: 0,
        stride: 64,
    };
    let bad_dmabuf = super::Dmabuf {
        width: 16,
        height: 16,
        fourcc: drm_fourcc::DrmFourcc::Argb8888 as u32,
        modifier: 0,
        planes: &[plane],
        encoding: ColorEncoding::default(),
    };

    let (fired_err, cb_err) = flag_callback();
    let failed = super::take_own_image(
        &pictures,
        &connection,
        &drawing,
        (16, 16),
        |drawing, id| drawing.image_of_dmabuf(id, bad_dmabuf),
        Some(cb_err),
    );
    assert!(failed.is_none());
    assert!(
        fired_err.load(Ordering::SeqCst),
        "own_image must run release callback when import fails"
    );

    let (fired_ok, cb_ok) = flag_callback();
    let image = super::take_own_image(
        &pictures,
        &connection,
        &drawing,
        (2, 2),
        |drawing, id| drawing.image(id, (2, 2), 8, &[0xFF; 16]),
        Some(cb_ok),
    )
    .expect("valid own image");
    assert!(!fired_ok.load(Ordering::SeqCst));
    drop(image);
    assert!(fired_ok.load(Ordering::SeqCst));
}

#[cfg(feature = "own-drawing")]
#[test]
fn populate_own_slot_rolls_back_initial_slot_and_keeps_existing_slot() {
    use std::rc::Rc;

    let (_connection, _server, drawing, pictures) = test_own_context();
    let sink = FrameSink::headless();

    let err = super::present::populate_own_slot(&sink.0.borrow(), &pictures, &drawing, |id| {
        drawing.upload_slot_pixels(id.0, (0, 0), 0, &[], &[])
    });
    assert!(matches!(err, Err(Some(_))));
    assert!(sink.0.borrow().own.is_none());

    let id = super::present::populate_own_slot(&sink.0.borrow(), &pictures, &drawing, |id| {
        drawing.upload_slot_pixels(id.0, (2, 2), 8, &[0xAA; 16], &[])
    })
    .expect("initial pixel upload");
    sink.0.borrow_mut().own = Some((id, Rc::downgrade(&drawing)));

    let err = super::present::populate_own_slot(&sink.0.borrow(), &pictures, &drawing, |id| {
        drawing.upload_slot_pixels(id.0, (0, 0), 0, &[], &[])
    });
    assert!(matches!(err, Err(Some(_))));

    let reuse = super::present::populate_own_slot(&sink.0.borrow(), &pictures, &drawing, |id| {
        drawing.upload_slot_pixels(
            id.0,
            (2, 2),
            8,
            &[0xBB; 16],
            &[DamageRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            }],
        )
    });
    assert_eq!(reuse.expect("reuse existing slot"), id);
}

#[cfg(feature = "own-drawing")]
#[test]
fn hand_over_pictures_rejects_non_compositor_backend() {
    use wayland_client::{Proxy, protocol::wl_buffer::WlBuffer};

    let (connection, _server, _drawing, pictures) = test_own_context();
    let buffer = WlBuffer::inert(connection.backend().downgrade());
    let outcome = super::hand_over_pictures(
        &mut pictures.borrow_mut(),
        16,
        16,
        ColorEncoding::default(),
        |_| Ok((buffer, super::Kept::UntilReleased)),
    );
    assert!(outcome.is_err());
}
