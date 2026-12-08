//! Screen casts, read the way an app reads them: a PipeWire stream of its
//! own on a PipeWire of the session's.

use crate::support::{self, close_to};
use std::{
    cell::Cell,
    collections::HashMap,
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

use gio::{DBusSignalFlags, prelude::*};
use glib::{Variant, variant::ObjectPath};
use meridian_testing::{Session, Window, wait_until};
use support::{
    BACKEND, OBJECT, Portal,
    consumer::{Consumer, CursorImage, Gpu, Wants},
    response,
};

const RED: u32 = 0xff0000;
const GREEN: u32 = 0x00aa00;
const BACKDROP: u32 = 0xd0d0d0;
const SCREEN: (i32, i32) = (960, 640);

#[derive(Debug)]
struct Shared {
    node: u32,
    source_type: u32,
    position: Option<(i32, i32)>,
    size: (i32, i32),
    serial: u64,
}

struct Cast {
    portal: Portal,
    asked: Cell<u32>,
}

struct Sharing<'a> {
    cast: &'a Cast,
    path: String,
    answer: mpsc::Receiver<Result<Variant, glib::Error>>,
    request: String,
}

impl Cast {
    fn start() -> Self {
        Self::with_outputs(1)
    }

    fn with_outputs(outputs: usize) -> Self {
        Self {
            portal: Portal::start_in(Session::builder().pipewire().outputs(outputs).start()),
            asked: Cell::new(0),
        }
    }

    fn next(&self, what: &str) -> String {
        self.asked.set(self.asked.get() + 1);
        format!("{OBJECT}/{what}/test/{}", self.asked.get())
    }

    fn path(path: &str) -> Variant {
        ObjectPath::try_from(path.to_owned())
            .expect("an object path")
            .to_variant()
    }

    fn open(&self, title: &str, color: u32, (x, y): (i32, i32)) -> Window {
        let compositor = self.portal.session.compositor();
        let window = Window::open(compositor, title);
        window.paint(color);
        compositor.move_window(compositor.wait_window(title).id, x, y);
        window
    }

    fn settle(&self) {
        self.portal.session.compositor().settle();
    }

    fn ask(&self, options: &[(&str, Variant)]) -> Sharing<'_> {
        let path = self.next("session");
        let created = self.portal.call(
            "ScreenCast",
            "CreateSession",
            Variant::tuple_from_iter([
                Self::path(&self.next("request")),
                Self::path(&path),
                "org.example.App".to_variant(),
                HashMap::<&str, Variant>::new().to_variant(),
            ]),
        );
        assert_eq!(response(&created).0, 0);
        let options: HashMap<&str, Variant> = options.iter().cloned().collect();
        let selected = self.portal.call(
            "ScreenCast",
            "SelectSources",
            Variant::tuple_from_iter([
                Self::path(&self.next("request")),
                Self::path(&path),
                "org.example.App".to_variant(),
                options.to_variant(),
            ]),
        );
        assert_eq!(response(&selected).0, 0);
        let request = self.next("request");
        let answer = self.portal.call(
            "ScreenCast",
            "Start",
            Variant::tuple_from_iter([
                Self::path(&request),
                Self::path(&path),
                "org.example.App".to_variant(),
                "".to_variant(),
                HashMap::<&str, Variant>::new().to_variant(),
            ]),
        );
        Sharing {
            cast: self,
            path,
            answer,
            request,
        }
    }

    fn share(&self, options: &[(&str, Variant)]) -> (Sharing<'_>, Vec<Shared>) {
        let sharing = self.ask(options);
        self.pick(&["Tab", "space"]);
        let streams = sharing.started();
        (sharing, streams)
    }

    fn pick(&self, keys: &[&str]) {
        let compositor = self.portal.session.compositor();
        compositor.wait_window("Screen Sharing");
        compositor.settle();
        for key in keys {
            match key.split_once('+') {
                Some((held, key)) => compositor.chord(&[held, key]),
                None => compositor.tap(key),
            }
            compositor.settle();
        }
    }

    fn consume(&self, shared: &Shared, wants: Wants) -> Consumer {
        Consumer::start(&self.portal.session.pipewire_socket(), shared.serial, wants)
    }

    fn on_graph(&self, serial: u64) -> bool {
        let dump = self
            .portal
            .session
            .command("pw-dump")
            .stderr(std::process::Stdio::null())
            .output()
            .expect("pw-dump runs");
        String::from_utf8_lossy(&dump.stdout).contains(&format!("\"object.serial\": {serial},"))
    }

    fn screenshot(&self) -> meridian_testing::Image {
        self.portal.session.compositor().screenshot()
    }
}

impl Sharing<'_> {
    fn answered(&self) -> (u32, HashMap<String, Variant>) {
        response(&self.answer)
    }

    fn started(&self) -> Vec<Shared> {
        let (code, results) = self.answered();
        assert_eq!(code, 0, "{results:?}");
        streams(&results)
    }

    fn close(&self) {
        let closed = self
            .cast
            .portal
            .call_at(&self.path, "Session", "Close", None);
        closed
            .recv_timeout(meridian_testing::PATIENCE)
            .expect("an answer")
            .expect("the session closed");
    }
}

fn streams(results: &HashMap<String, Variant>) -> Vec<Shared> {
    let streams: Vec<(u32, HashMap<String, Variant>)> = results["streams"].get().expect("streams");
    streams
        .into_iter()
        .map(|(node, properties)| Shared {
            node,
            source_type: properties["source_type"].get().expect("a source type"),
            position: properties.get("position").and_then(Variant::get),
            size: properties["size"].get().expect("a size"),
            serial: properties["pipewire-serial"].get().expect("a serial"),
        })
        .collect()
}

mod screens {
    use super::*;

    fn cast() -> (Cast, Window, Window) {
        let cast = Cast::start();
        let red = cast.open("red", RED, (100, 100));
        let green = cast.open("green", GREEN, (500, 350));
        cast.settle();
        (cast, red, green)
    }

    #[test]
    fn the_whole_screen_is_what_a_screenshot_shows() {
        let (cast, _red, _green) = cast();
        let (sharing, streams) = cast.share(&[]);
        let [shared] = streams.as_slice() else {
            panic!("one stream: {streams:?}");
        };
        assert_eq!(shared.source_type, 1);
        assert_eq!(shared.position, Some((0, 0)));
        assert_eq!(shared.size, SCREEN);
        assert_ne!(shared.node, u32::MAX);
        assert!(cast.on_graph(shared.serial));
        let consumer = cast.consume(shared, Wants::default());
        consumer.wait_frames(1);
        let heard = consumer.heard();
        assert_eq!(heard.frames[0].size, (960, 640));
        assert!(!heard.frames[0].gpu);
        let picture = heard.picture.as_ref().expect("a picture");
        let shot = cast.screenshot();
        for (x, y) in [(150, 150), (600, 400), (20, 20), (955, 635)] {
            let seen = picture.pixel(x, y);
            let shown = shot.pixel(x.cast_signed(), y.cast_signed());
            assert!(
                seen.iter().zip(shown).all(|(a, b)| a.abs_diff(b) <= 3),
                "{seen:?} at {x},{y} against {shown:?}"
            );
        }
        assert!(close_to(picture.pixel(150, 150), RED));
        assert!(close_to(picture.pixel(600, 400), GREEN));
        drop(heard);

        sharing.close();
        wait_until("the stream off the graph", || !cast.on_graph(shared.serial));
    }

    #[test]
    fn cancelling_shares_nothing() {
        let (cast, _red, _green) = cast();
        let sharing = cast.ask(&[]);
        cast.pick(&["Escape"]);
        let (code, results) = sharing.answered();
        assert_eq!(code, 1);
        assert!(!results.contains_key("streams"));
    }

    #[test]
    fn the_cursor_is_hidden_or_embedded_as_asked() {
        let (cast, _red, _green) = cast();
        let compositor = cast.portal.session.compositor();
        let mut pictures = Vec::new();
        for mode in [1u32, 2] {
            compositor.move_pointer(800, 150);
            cast.settle();
            let (sharing, streams) = cast.share(&[("cursor_mode", mode.to_variant())]);
            let consumer = cast.consume(&streams[0], Wants::default());
            consumer.wait_frames(1);
            pictures.push(consumer.heard().picture.clone().expect("a picture"));
            sharing.close();
        }
        let area = (790..840).flat_map(|x| (140..190).map(move |y| (x, y)));
        assert!(
            area.clone()
                .all(|(x, y)| close_to(pictures[0].pixel(x, y), BACKDROP)),
            "a hidden cursor in the picture"
        );
        let differing = area
            .filter(|&(x, y)| pictures[0].pixel(x, y) != pictures[1].pixel(x, y))
            .count();
        assert!(differing > 20, "{differing} pixels of cursor");
    }

    #[test]
    fn the_cursor_as_metadata_follows_the_pointer_without_new_frames() {
        let (cast, _red, _green) = cast();
        let compositor = cast.portal.session.compositor();
        compositor.move_pointer(800, 150);
        cast.settle();
        let (_sharing, streams) = cast.share(&[("cursor_mode", 4u32.to_variant())]);
        let consumer = cast.consume(&streams[0], Wants::default());
        // The image comes once, then only where it is.
        consumer.wait_for("the cursor with its image", |heard| {
            heard.cursors.iter().any(|cursor| {
                cursor.position == (800, 150)
                    && matches!(cursor.image, CursorImage::Shown { visible, .. } if visible > 0)
            })
        });
        compositor.move_pointer(700, 420);
        consumer.wait_for("the cursor moved", |heard| {
            heard.cursors.last().is_some_and(|cursor| {
                cursor.position == (700, 420) && cursor.image == CursorImage::Unchanged
            })
        });
        assert_eq!(consumer.heard().frames.len(), 1);
    }

    #[test]
    fn an_app_can_take_its_question_back() {
        let (cast, _red, _green) = cast();
        let sharing = cast.ask(&[]);
        cast.portal
            .session
            .compositor()
            .wait_window("Screen Sharing");
        let closed = cast
            .portal
            .call_at(&sharing.request, "Request", "Close", None);
        closed
            .recv_timeout(meridian_testing::PATIENCE)
            .expect("an answer")
            .expect("the request closed");
        wait_until("the picker gone", || {
            cast.portal.dialogs("Screen Sharing") == 0
        });
        assert_eq!(sharing.answered().0, 2);
    }
}

mod windows {
    use super::*;

    #[test]
    fn a_window_under_another_is_seen_whole() {
        let cast = Cast::start();
        let _red = cast.open("red", RED, (100, 100));
        let _green = cast.open("green", GREEN, (200, 150));
        cast.settle();
        let window = cast.portal.session.compositor().wait_window("red");
        let (_sharing, streams) = cast.share(&[("types", 2u32.to_variant())]);
        let [shared] = streams.as_slice() else {
            panic!("one stream: {streams:?}");
        };
        assert_eq!(shared.source_type, 2);
        assert_eq!(shared.position, None);
        assert_eq!(shared.size, (window.width, window.height));
        let consumer = cast.consume(shared, Wants::default());
        consumer.wait_frames(1);
        let heard = consumer.heard();
        let picture = heard.picture.as_ref().expect("a picture");
        assert_eq!(
            (picture.width, picture.height),
            (window.width.unsigned_abs(), window.height.unsigned_abs())
        );
        assert!(picture.share(RED) > 0.99, "{}", picture.share(RED));
    }

    #[test]
    fn frames_come_only_when_the_window_changes() {
        let cast = Cast::start();
        let red = cast.open("red", RED, (100, 100));
        cast.settle();
        let (_sharing, streams) = cast.share(&[("types", 2u32.to_variant())]);
        let consumer = cast.consume(&streams[0], Wants::default());
        consumer.wait_frames(1);
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(consumer.heard().frames.len(), 1);

        red.paint_area((10, 20, 30, 40), GREEN);
        consumer.wait_frames(2);
        let heard = consumer.heard();
        let damage = heard.damage.last().expect("what changed");
        assert!(
            damage
                .iter()
                .all(|&(_, _, width, height)| width < 320 && height < 240),
            "{damage:?}"
        );
        assert!(
            damage.iter().any(|&(x, y, width, height)| {
                x <= 10
                    && y <= 20
                    && x + width.cast_signed() >= 40
                    && y + height.cast_signed() >= 60
            }),
            "{damage:?}"
        );
        let picture = heard.picture.as_ref().expect("a picture");
        assert!(close_to(picture.pixel(25, 40), GREEN));
        assert!(close_to(picture.pixel(100, 100), RED));
    }

    #[test]
    fn a_window_resized_while_streaming_streams_at_its_new_size() {
        let cast = Cast::start();
        let _red = cast.open("red", RED, (100, 100));
        cast.settle();
        let (_sharing, streams) = cast.share(&[("types", 2u32.to_variant())]);
        let consumer = cast.consume(&streams[0], Wants::default());
        consumer.wait_frames(1);
        let compositor = cast.portal.session.compositor();
        let window = compositor.wait_window("red");
        compositor.resize_window(window.id, 400, 250);
        consumer.wait_for("a frame at the new size", |heard| {
            heard
                .frames
                .last()
                .is_some_and(|frame| frame.size == (400, 250))
        });
        assert_eq!(
            consumer.heard().formats.last().expect("a format").size,
            (400, 250)
        );
        let heard = consumer.heard();
        assert!(heard.picture.as_ref().expect("a picture").share(RED) > 0.99);
    }

    #[test]
    fn the_session_ends_when_the_window_closes() {
        let cast = Cast::start();
        let red = cast.open("red", RED, (100, 100));
        cast.settle();
        let (sharing, streams) = cast.share(&[("types", 2u32.to_variant())]);
        let consumer = cast.consume(&streams[0], Wants::default());
        consumer.wait_frames(1);
        let context = glib::MainContext::new();
        let closed = Rc::new(Cell::new(false));
        let hearing = Rc::clone(&closed);
        let _subscription = context
            .with_thread_default(|| {
                cast.portal.connection.subscribe_to_signal(
                    Some(BACKEND),
                    Some("org.freedesktop.impl.portal.Session"),
                    Some("Closed"),
                    Some(&sharing.path),
                    None,
                    DBusSignalFlags::NONE,
                    move |_| hearing.set(true),
                )
            })
            .expect("the context taken");
        cast.portal.version("ScreenCast");
        drop(red);
        wait_until("the session closed", || {
            while context.iteration(false) {}
            closed.get()
        });
        wait_until("the stream off the graph", || {
            !cast.on_graph(streams[0].serial)
        });
    }
}

mod remembered {
    use super::*;

    fn token(results: &HashMap<String, Variant>) -> Variant {
        results["restore_data"].clone()
    }

    fn ask_again(cast: &Cast, token: &Variant) -> (u32, HashMap<String, Variant>) {
        let sharing = cast.ask(&[
            ("types", 2u32.to_variant()),
            ("persist_mode", 2u32.to_variant()),
            ("restore_data", token.clone()),
        ]);
        sharing.answered()
    }

    #[test]
    fn a_remembered_window_is_shared_again_without_asking() {
        let cast = Cast::start();
        let red = cast.open("red", RED, (100, 100));
        cast.settle();
        let sharing = cast.ask(&[
            ("types", 2u32.to_variant()),
            ("persist_mode", 2u32.to_variant()),
        ]);
        // The switch sits just before the buttons.
        cast.pick(&["Shift_L+Tab", "space", "Tab", "Tab", "space"]);
        let (code, results) = sharing.answered();
        assert_eq!(code, 0);
        assert_eq!(results["persist_mode"].get::<u32>(), Some(2));

        let (code, again) = ask_again(&cast, &token(&results));
        assert_eq!(code, 0, "{again:?}");
        assert_eq!(cast.portal.dialogs("Screen Sharing"), 0);
        let consumer = cast.consume(&streams(&again)[0], Wants::default());
        consumer.wait_frames(1);
        assert!(
            consumer
                .heard()
                .picture
                .as_ref()
                .expect("a picture")
                .share(RED)
                > 0.99
        );
        drop(consumer);

        // Found again by its app, once it has come back.
        drop(red);
        wait_until("the window gone", || cast.portal.dialogs("red") == 0);
        let red = cast.open("red", RED, (100, 100));
        cast.settle();
        let (code, third) = ask_again(&cast, &token(&again));
        assert_eq!(code, 0, "{third:?}");

        // Gone for good, with another window to pick from instead.
        let _green = cast.open("green", GREEN, (300, 250));
        drop(red);
        wait_until("the window gone", || cast.portal.dialogs("red") == 0);
        cast.settle();
        let fourth = cast.ask(&[
            ("types", 2u32.to_variant()),
            ("persist_mode", 2u32.to_variant()),
            ("restore_data", token(&third)),
        ]);
        cast.pick(&["Escape"]);
        assert_eq!(fourth.answered().0, 1);
    }

    #[test]
    fn without_the_switch_nothing_is_remembered() {
        let cast = Cast::start();
        let _red = cast.open("red", RED, (100, 100));
        cast.settle();
        let sharing = cast.ask(&[
            ("types", 2u32.to_variant()),
            ("persist_mode", 2u32.to_variant()),
        ]);
        cast.pick(&["Tab", "space"]);
        let (code, results) = sharing.answered();
        assert_eq!(code, 0);
        assert_eq!(results["persist_mode"].get::<u32>(), Some(0));
        assert!(!results.contains_key("restore_data"));
    }
}

#[test]
fn several_sources_at_once() {
    let cast = Cast::with_outputs(2);
    let _red = cast.open("red", RED, (100, 100));
    let _green = cast.open("green", GREEN, (300, 250));
    cast.settle();
    let sharing = cast.ask(&[
        ("types", 3u32.to_variant()),
        ("multiple", true.to_variant()),
    ]);
    // The first screen is picked already; add the last window, just before
    // the buttons.
    cast.pick(&["Shift_L+Tab", "space", "Tab", "Tab", "space"]);
    let streams = sharing.started();
    assert_eq!(
        streams
            .iter()
            .map(|shared| shared.source_type)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    let outputs = cast.portal.session.compositor().outputs();
    let (x, y) = streams[0].position.expect("a position");
    assert!(
        outputs
            .iter()
            .any(|output| (output.x, output.y, output.width, output.height)
                == (x, y, streams[0].size.0, streams[0].size.1)),
        "{streams:?} against {outputs:?}"
    );
    let consumer = cast.consume(&streams[1], Wants::default());
    consumer.wait_frames(1);
    assert!(
        consumer
            .heard()
            .picture
            .as_ref()
            .expect("a picture")
            .share(GREEN)
            > 0.99
    );
}

#[test]
fn it_says_which_version_it_implements() {
    assert_eq!(Cast::start().portal.version("ScreenCast"), 6);
}

#[test]
fn frames_keep_coming_while_the_screen_changes() {
    let cast = Cast::start();
    let red = cast.open("red", RED, (100, 100));
    cast.settle();
    let (_sharing, streams) = cast.share(&[]);
    let consumer = cast.consume(&streams[0], Wants::default());
    consumer.wait_frames(1);
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut color = GREEN;
    while Instant::now() < deadline {
        red.paint(color);
        color = if color == GREEN { RED } else { GREEN };
        std::thread::sleep(Duration::from_millis(50));
    }
    consumer.wait_frames(5);
}

#[test]
fn a_turned_screen_comes_as_drawn_with_its_transform() {
    let cast = Cast::start();
    let _red = cast.open("red", RED, (20, 30));
    for (turn, transform) in [("90", 1), ("flipped-270", 7)] {
        let mut randr = cast.portal.session.command("wlr-randr");
        randr.args(["--output", "HEADLESS-1", "--transform", turn]);
        let output = cast.portal.session.run(randr);
        assert!(output.status.success(), "{output:?}");
        cast.settle();
        let (sharing, streams) = cast.share(&[]);
        // The layout sees the screen turned; the frame is as the output
        // draws it, with the turn to undo alongside.
        assert_eq!(streams[0].size, (SCREEN.1, SCREEN.0));
        let consumer = cast.consume(&streams[0], Wants::default());
        consumer.wait_frames(1);
        let heard = consumer.heard();
        assert_eq!(heard.frames[0].size, (960, 640));
        assert_eq!(heard.transforms.last(), Some(&transform), "{heard:?}");
        assert!(heard.picture.as_ref().expect("a picture").share(RED) > 0.1);
        drop(heard);
        sharing.close();
    }
}

mod gpu {
    use super::*;

    const GPU: Wants = Wants {
        gpu: true,
        sync: false,
        release: true,
        device: false,
    };

    fn cast() -> (Cast, Window) {
        let cast = Cast::start();
        let red = cast.open("red", RED, (100, 100));
        cast.settle();
        (cast, red)
    }

    fn share_window(cast: &Cast, wants: Wants) -> (Sharing<'_>, Consumer) {
        let (sharing, streams) = cast.share(&[("types", 2u32.to_variant())]);
        let consumer = cast.consume(&streams[0], wants);
        (sharing, consumer)
    }

    #[test]
    fn the_whole_screen() {
        let (cast, _red) = cast();
        let (_sharing, streams) = cast.share(&[]);
        let consumer = cast.consume(&streams[0], GPU);
        consumer.wait_frames(1);
        let heard = consumer.heard();
        assert_eq!(heard.formats.last().expect("a format").modifier, Some(0));
        assert!(heard.frames[0].gpu);
        let picture = heard.picture.as_ref().expect("a picture");
        let shot = cast.screenshot();
        for (x, y) in [(150, 150), (600, 400), (20, 20), (955, 635)] {
            let seen = picture.pixel(x, y);
            let shown = shot.pixel(x.cast_signed(), y.cast_signed());
            assert!(
                seen.iter().zip(shown).all(|(a, b)| a.abs_diff(b) <= 3),
                "{seen:?} at {x},{y} against {shown:?}"
            );
        }
    }

    #[test]
    fn a_window_resized_while_streaming() {
        let (cast, _red) = cast();
        let (_sharing, consumer) = share_window(&cast, GPU);
        consumer.wait_frames(1);
        let compositor = cast.portal.session.compositor();
        compositor.resize_window(compositor.wait_window("red").id, 400, 250);
        consumer.wait_for("a GPU frame at the new size", |heard| {
            heard
                .frames
                .last()
                .is_some_and(|frame| frame.size == (400, 250) && frame.gpu)
        });
        assert!(
            consumer
                .heard()
                .picture
                .as_ref()
                .expect("a picture")
                .share(RED)
                > 0.99
        );
    }

    #[test]
    fn explicit_sync_hands_over_whole_frames() {
        let (cast, red) = cast();
        let (_sharing, consumer) = share_window(&cast, Wants { sync: true, ..GPU });
        consumer.wait_frames(1);
        for (step, color) in [GREEN, RED, GREEN].into_iter().enumerate() {
            red.paint(color);
            consumer.wait_frames(step + 2);
        }
        let heard = consumer.heard();
        assert_eq!(heard.acquired.len(), heard.frames.len(), "{heard:?}");
        assert!(heard.acquired.iter().all(|&reached| reached), "{heard:?}");
        assert!(heard.picture.as_ref().expect("a picture").share(GREEN) > 0.99);
    }

    #[test]
    fn an_app_that_never_releases_stalls_only_its_own_stream() {
        let (cast, red) = cast();
        let (sharing, consumer) = share_window(
            &cast,
            Wants {
                sync: true,
                release: false,
                ..GPU
            },
        );
        consumer.wait_frames(1);
        for step in 0..12 {
            red.paint(if step % 2 == 0 { GREEN } else { RED });
            std::thread::sleep(Duration::from_millis(100));
        }
        // No buffer is written again before the app lets go of it, and a
        // stream has at most eight.
        let frames = consumer.heard().frames.len();
        assert!(frames <= 8, "{frames} frames");
        drop(consumer);
        sharing.close();

        red.paint(RED);
        let (_sharing, again) = share_window(&cast, Wants::default());
        again.wait_frames(1);
        assert!(close_to(again.heard().frames[0].middle, RED));
    }

    #[test]
    fn the_device_is_agreed_on_with_an_app_that_negotiates_it() {
        let (cast, _red) = cast();
        let (_sharing, consumer) = share_window(
            &cast,
            Wants {
                device: true,
                ..GPU
            },
        );
        consumer.wait_frames(1);
        let heard = consumer.heard();
        assert_eq!(heard.negotiates, Some(true));
        let node = Gpu::open().expect("a render node").number();
        assert_eq!(heard.device, Some(node));
        assert!(heard.frames[0].gpu);
    }

    #[test]
    fn an_app_that_negotiates_devices_can_still_take_shared_memory() {
        let (cast, _red) = cast();
        let (_sharing, consumer) = share_window(
            &cast,
            Wants {
                device: true,
                ..Wants::default()
            },
        );
        consumer.wait_frames(1);
        let heard = consumer.heard();
        assert_eq!(heard.negotiates, Some(true));
        assert!(!heard.frames[0].gpu);
    }

    fn held(cast: &Cast) -> usize {
        let Ok(entries) = std::fs::read_dir(format!("/proc/{}/fd", cast.portal.pid())) else {
            return 0;
        };
        entries
            .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
            .filter(|link| {
                let link = link.to_string_lossy();
                link.contains("dmabuf") || link.contains("memfd:meridian-screencast")
            })
            .count()
    }

    #[test]
    fn the_portal_lets_go_of_the_buffers_of_a_window_that_closed() {
        let (cast, red) = cast();
        let before = held(&cast);
        let (_sharing, consumer) = share_window(&cast, GPU);
        consumer.wait_frames(1);
        assert!(held(&cast) > before);
        drop(red);
        wait_until("the buffers let go of", || held(&cast) == before);
    }
}

#[test]
fn closing_a_session_cancels_an_in_flight_start() {
    let cast = Cast::start();
    let sharing = cast.ask(&[]);
    cast.portal
        .session
        .compositor()
        .wait_window("Screen Sharing");
    sharing.close();
    let reply = sharing
        .answer
        .recv_timeout(Duration::from_secs(3))
        .expect("Start finishes promptly when session closes")
        .expect("Start returns a portal response");
    let code: u32 = reply.child_value(0).get().expect("response code");
    assert_ne!(code, 0, "closed session must not return Response::Success");
    wait_until("the Screen Sharing dialog closed", || {
        cast.portal.dialogs("Screen Sharing") == 0
    });
}

#[test]
fn disconnecting_caller_closes_screencast_session() {
    let mut cast = Cast::start();
    let serial = cast.share(&[]).1[0].serial;
    assert!(cast.on_graph(serial));

    cast.portal.reconnect_desktop();
    let deadline = Instant::now() + Duration::from_secs(3);
    while cast.on_graph(serial) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !cast.on_graph(serial),
        "PipeWire stream stayed active after caller disconnected"
    );
}
