use std::{
    num::NonZeroU32,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use meridian_testing::{Fake, Session, wait_until};
use meridian_toolkit::{
    Anchor, Component, Context, Display, Layer, LayerOptions, LayerSurface, Running, Surface,
    WindowOptions,
    canvas::{Edit, NodeData, NodeId, Rect, Rectangle},
    label, window,
};

fn run_until(what: &str, mut done: impl FnMut() -> bool) {
    wait_until(what, || {
        crate::looping::turn();
        done()
    });
}

#[test]
fn a_layer_surface_shows_its_canvas() {
    let session = Session::start();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(session.compositor().connect()).unwrap();
        let surface = LayerSurface::new(
            &display,
            &LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (120, 80),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
        );
        run_until("configured", || surface.size().is_some());
        assert_eq!(surface.size(), Some((120, 80)));
        let id = NodeId(NonZeroU32::new(1).unwrap());
        surface.edit(&[
            Edit::Size {
                width: 120,
                height: 80,
            },
            Edit::Node {
                id,
                node: NodeData::Rectangle(Rectangle {
                    rect: Rect {
                        x: 0.0,
                        y: 0.0,
                        width: 120.0,
                        height: 80.0,
                    },
                    radii: [0.0; 4],
                    color: [1.0, 0.0, 0.0, 1.0],
                    bottom: None,
                    border: None,
                }),
            },
            Edit::Root(Some(id)),
        ]);
        run_until("the canvas shown", || {
            session.compositor().screenshot().pixel(60, 40) == [0xFF, 0, 0]
        });
        drop(surface);
        display.roundtrip();
        run_until("the surface gone", || {
            session.compositor().screenshot().pixel(60, 40) != [0xFF, 0, 0]
        });
    })
    .unwrap();
}

#[test]
fn a_display_tells_when_the_compositor_is_gone() {
    let session = Session::start();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(session.compositor().connect()).unwrap();
        let lost = std::rc::Rc::new(std::cell::Cell::new(0));
        let told = std::rc::Rc::clone(&lost);
        display.on_lost(move || told.set(told.get() + 1));
        display.roundtrip();
        assert_eq!(lost.get(), 0);
        session.compositor().quit();
        run_until("the compositor gone", || lost.get() > 0);
        assert_eq!(lost.get(), 1);
        display.flush();
        display.roundtrip();
        assert_eq!(lost.get(), 1);
    })
    .unwrap();
}

#[test]
fn a_display_tells_when_roundtrip_finds_the_compositor_gone() {
    let session = Session::start();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(session.compositor().connect()).unwrap();
        let lost = std::rc::Rc::new(std::cell::Cell::new(0));
        let told = std::rc::Rc::clone(&lost);
        display.on_lost(move || told.set(told.get() + 1));
        session.compositor().quit();
        display.roundtrip();
        assert_eq!(lost.get(), 1);
        display.flush();
        assert_eq!(lost.get(), 1);
    })
    .unwrap();
}

#[test]
fn a_display_tells_when_a_touchscreen_comes_and_goes() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let told = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let heard = std::rc::Rc::clone(&told);
        display.on_touchscreen(move |there| heard.borrow_mut().push(there));
        assert!(!display.touchscreen());
        compositor.fake(Fake::Touchscreen(true));
        run_until("the touchscreen", || display.touchscreen());
        compositor.fake(Fake::Touchscreen(false));
        run_until("no touchscreen", || !display.touchscreen());
        assert_eq!(*told.borrow(), [true, false]);
    })
    .unwrap();
}

struct ExportWindow {
    shown: bool,
}

impl Component for ExportWindow {
    type Message = bool;

    fn update(&mut self, shown: bool) {
        self.shown = shown;
    }

    fn view(&self, _: &Context) -> Vec<Surface<bool>> {
        if !self.shown {
            return Vec::new();
        }
        vec![window("main", WindowOptions::default(), label("Export"))]
    }
}

#[test]
fn exporting_a_destroyed_surface_returns_none() {
    let session = Session::start();
    crate::looping::on_loop(|| {
        let display =
            Display::from_socket(session.compositor().connect()).expect("the session's display");
        let running = Running::new(&display, |_| ExportWindow { shown: true });
        run_until("the window created", || {
            running.wl_surface("main").is_some() && !session.compositor().windows().is_empty()
        });
        let surface = running.wl_surface("main").expect("the window surface");
        let live = display.export(&surface);
        assert!(
            live.as_ref()
                .is_some_and(|exported| !exported.handle().is_empty()),
            "a live toplevel surface exports a non-empty handle"
        );
        drop(live);

        running.sender().send(false);
        run_until("the window destroyed", || {
            session.compositor().windows().is_empty()
        });
        display.roundtrip();

        let timed_out = AtomicBool::new(false);
        let (done_tx, done_rx) = mpsc::channel();
        let compositor = session.compositor();
        let timed_out_ref = &timed_out;
        let exported = std::thread::scope(|scope| {
            scope.spawn(move || {
                if done_rx.recv_timeout(Duration::from_secs(2)).is_err() {
                    timed_out_ref.store(true, Ordering::Relaxed);
                    compositor.quit();
                }
            });
            let exported = display.export(&surface);
            let _ = done_tx.send(());
            exported
        });
        assert!(
            !timed_out.load(Ordering::Relaxed),
            "exporting a destroyed surface must return without blocking"
        );
        assert!(exported.is_none());
    })
    .expect("the thread's own loop");
}
