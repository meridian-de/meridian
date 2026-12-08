use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use meridian_testing::{
    Compositor, ContentPurpose, Copier, Fake, InputMethod, KeyAction, Keys, Paster, Session,
    TouchAction, WindowId,
    sandbox::{self, Sandbox},
    wait_until,
};
use meridian_toolkit::meridian::{LayerEvents, OutputPictures};
use meridian_toolkit::{
    Align, Anchor, Axis, BoxShadow, ClipboardImage, Component, Context, CopyError, Display, Drag,
    DragData, DragPhase, DropAction, Font, Glass, Image, KeyboardInteractivity, Layer,
    LayerOptions, Locking, Output, Pixels, Placed, Running, Secret, Sender, SessionLock, Side,
    Spring, Surface, Task, Timer, Widget, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook,
    WidgetMotion, WindowControl, WindowOptions, WindowState,
    canvas::Point,
    carousel, column, combo_row, copy, dialog, empty, entry, fitted_picture, grid, icon, image,
    image_part, label, layer, layer as layer_of, lazy_grid, lock_surface, overlay, paint,
    password_entry, picture, row, scroll,
    settings::{self, Group, Settings},
    slider, spinner, stack,
    style::{self, Scheme, Style},
    subscription::{self, Subscription},
    switch_row, window,
};
use wayland_client::protocol::wl_surface::WlSurface;

const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const YELLOW: [f32; 4] = [1.0, 1.0, 0.0, 1.0];
const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

fn run_until(what: &str, mut done: impl FnMut() -> bool) {
    wait_until(what, || {
        crate::looping::turn();
        done()
    });
}

#[test]
fn a_listener_told_may_add_another_of_its_kind() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let told = Rc::new(Cell::new(0));
        let (inner, counted) = (display.clone(), Rc::clone(&told));
        display.on_touchscreen(move |_| {
            let counted = Rc::clone(&counted);
            inner.on_touchscreen(move |_| counted.set(counted.get() + 1));
        });
        compositor.fake(Fake::Touchscreen(true));
        run_until("a touchscreen", || display.touchscreen());
        compositor.fake(Fake::Touchscreen(false));
        run_until("the one added told", || told.get() == 1);
    })
    .unwrap();
}

struct Counter {
    presses: u32,
}

impl Component for Counter {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.presses += 1;
    }

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "counter",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            row![
                label("Press")
                    .min_size(100.0, 40.0)
                    .background(RED)
                    .hover_background(YELLOW)
                    .pressed_background(BLUE)
                    .on_press(()),
                label(format!("{} presses", self.presses))
                    .min_size(100.0, 40.0)
                    .background(if self.presses > 0 { GREEN } else { WHITE }),
            ]
            // Not the session's, which the test is not to depend on.
            .foreground([0.0, 0.0, 0.0, 1.0]),
        )]
    }
}

#[test]
fn a_view_pressed_tells_its_component() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    compositor.move_pointer(500, 500);
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Counter { presses: 0 });
        let shows = |x, y, color: [u8; 3]| compositor.screenshot().pixel(x, y) == color;
        run_until("the views shown", || {
            shows(3, 3, [0xFF, 0, 0]) && shows(103, 3, [0xFF; 3])
        });
        let text = compositor.screenshot();
        assert!(
            (100..200)
                .flat_map(|x| (0..40).map(move |y| (x, y)))
                .any(|(x, y)| text.pixel(x, y)[0] < 0x80),
            "no text drawn"
        );

        compositor.move_pointer(50, 20);
        run_until("hovered", || shows(3, 3, [0xFF, 0xFF, 0]));
        compositor.press(50, 20);
        run_until("pressed", || shows(3, 3, [0, 0, 0xFF]));
        assert_eq!(app.with(|counter| counter.presses), 0);
        compositor.release();
        run_until("told", || shows(103, 3, [0, 0xFF, 0]));
        assert_eq!(app.with(|counter| counter.presses), 1);
        assert!(shows(3, 3, [0xFF, 0xFF, 0]));

        compositor.press(50, 20);
        run_until("pressed again", || shows(3, 3, [0, 0, 0xFF]));
        compositor.move_pointer(150, 20);
        run_until("left while pressed", || shows(3, 3, [0xFF, 0, 0]));
        compositor.release();
        compositor.move_pointer(400, 400);
        display.roundtrip();
        run_until("let go elsewhere", || shows(3, 3, [0xFF, 0, 0]));
        assert_eq!(app.with(|counter| counter.presses), 1);

        compositor.tap_touch(50, 20);
        run_until("tapped", || app.with(|counter| counter.presses) == 2);
    })
    .unwrap();
}

#[derive(Default)]
struct Widening {
    number: u32,
    laid: Vec<f32>,
}

#[derive(Clone)]
enum Widened {
    To(u32),
    Laid(f32),
}

impl Component for Widening {
    type Message = Widened;

    fn update(&mut self, widened: Widened) {
        match widened {
            Widened::To(number) => self.number = number,
            Widened::Laid(width) => self.laid.push(width),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Widened>> {
        vec![layer(
            "widening",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty()
                .min_size(10.0 + self.number as f32, 40.0)
                .background(RED)
                .on_sized(|width, _| Widened::Laid(width)),
        )]
    }
}

#[test]
fn a_surface_is_drawn_once_a_frame_whatever_it_is_told_meanwhile() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Widening::default());
        let red = |x: i32| compositor.screenshot().pixel(x, 3) == [0xFF, 0, 0];
        run_until("shown", || red(9) && !red(10));
        compositor.settle();
        // Away, nothing drawn is shown and surfaces draw once a second.
        compositor.fake(Fake::Away(true));
        let before = app.with(|widening| widening.laid.len());
        for number in 1..=21 {
            app.sender().send(Widened::To(number));
            crate::looping::turn();
            display.roundtrip();
            crate::looping::turn();
        }
        let drawn = app.with(|widening| widening.laid.len()) - before;
        assert!(drawn <= 2, "drawn {drawn} times");
        compositor.fake(Fake::Away(false));
        run_until("the last told drawn", || {
            app.with(|widening| widening.laid.last() == Some(&31.0))
        });
        run_until("and shown", || red(30) && !red(31));
    })
    .unwrap();
}

#[derive(Default)]
struct Moving {
    aside: bool,
    slow: Cell<bool>,
    placed: Option<Placed>,
    pressed: Vec<Option<Placed>>,
}

#[derive(Clone)]
enum Shift {
    Aside,
    Placed(Placed),
    Pressed,
}

impl Component for Moving {
    type Message = Shift;

    fn update(&mut self, shift: Shift) {
        match shift {
            Shift::Aside => {
                self.aside = true;
                self.slow.set(true);
            }
            Shift::Placed(placed) => self.placed = Some(placed),
            Shift::Pressed => self.pressed.push(self.placed),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Shift>> {
        if self.slow.take() {
            std::thread::sleep(Duration::from_millis(400));
        }
        let left = if self.aside { 110.0 } else { 10.0 };
        vec![layer(
            "moving",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            overlay![
                empty()
                    .min_size(40.0, 40.0)
                    .background(RED)
                    .align(Align::Start, Align::Start)
                    .margin(meridian_toolkit::Insets {
                        left,
                        top: 10.0,
                        ..meridian_toolkit::Insets::default()
                    })
                    .on_placed(Shift::Placed)
                    .on_press(Shift::Pressed)
            ]
            .min_size(200.0, 60.0),
        )]
    }
}

#[test]
fn a_view_pressed_where_it_was_just_drawn_knows_it_is_there() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Moving::default());
        run_until("laid out", || app.with(|moving| moving.placed.is_some()));
        compositor.settle();
        app.sender().send(Shift::Aside);
        // Pressed where it goes while it is drawn there, the press is
        // taken after that drawing.
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(150));
                compositor.press(130, 30);
                compositor.release();
            });
            run_until("the press", || {
                app.with(|moving| !moving.pressed.is_empty())
            });
        });
        let knew = app.with(|moving| moving.pressed[0]);
        assert_eq!(knew.map(|placed| placed.x), Some(110.0));
    })
    .unwrap();
}

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Up,
    Down,
}

fn stepper() -> meridian_toolkit::View<Step> {
    row![
        empty()
            .min_size(100.0, 40.0)
            .background(RED)
            .on_press(Step::Up),
        meridian_toolkit::with_style(|_| empty()
            .min_size(100.0, 40.0)
            .background(BLUE)
            .on_press(Step::Down)),
    ]
    .into()
}

#[derive(Clone, Debug, PartialEq)]
enum Parent {
    Stepped(Step),
}

#[derive(Default)]
struct Steps(Vec<Step>);

impl Component for Steps {
    type Message = Parent;

    fn update(&mut self, Parent::Stepped(step): Parent) {
        self.0.push(step);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Parent>> {
        vec![layer(
            "steps",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            stepper().map(Parent::Stepped),
        )]
    }
}

#[test]
fn a_part_mapped_into_its_parent_tells_the_parent_its_messages() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Steps::default());
        run_until("the views shown", || {
            compositor.screenshot().pixel(103, 3) == [0, 0, 0xFF]
        });
        compositor.press(50, 20);
        compositor.release();
        run_until("told up", || app.with(|steps| steps.0.len()) == 1);
        compositor.press(150, 20);
        compositor.release();
        run_until("told down", || app.with(|steps| steps.0.len()) == 2);
        assert_eq!(app.with(|steps| steps.0.clone()), [Step::Up, Step::Down]);
    })
    .unwrap();
}

struct Spawned {
    told: Vec<&'static str>,
    _kept: Task,
    unblock_blocking: Option<std::sync::mpsc::SyncSender<()>>,
    unblock_late: Option<async_channel::Sender<()>>,
}

impl Component for Spawned {
    type Message = &'static str;

    fn update(&mut self, told: &'static str) {
        self.told.push(told);
        if told == "kept"
            && let Some(unblock) = self.unblock_blocking.take()
        {
            unblock.send(()).expect("blocking task waiting");
        } else if told == "blocking"
            && let Some(unblock) = self.unblock_late.take()
        {
            unblock.try_send(()).expect("late task waiting");
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<&'static str>> {
        Vec::new()
    }
}

#[test]
fn spawned_work_tells_what_it_comes_to_unless_its_task_is_dropped() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).expect("session display");
        let app = Running::new(&display, |sender| {
            let (unblock_dropped, dropped_ready) = async_channel::bounded::<()>(1);
            let (unblock_blocking, blocking_ready) = std::sync::mpsc::sync_channel::<()>(1);
            let (unblock_late, late_ready) = async_channel::bounded::<()>(1);
            let dropped = sender.spawn(async move {
                dropped_ready.recv().await.expect("dropped task channel");
                "dropped"
            });
            unblock_dropped
                .try_send(())
                .expect("dropped task holds receiver");
            drop(dropped);
            sender
                .spawn(async move {
                    late_ready.recv().await.expect("blocking task signals late");
                    meridian_loop::sleep(Duration::ZERO).await;
                    "late"
                })
                .detach();
            sender
                .spawn_blocking(move || {
                    blocking_ready.recv().expect("kept task signals blocking");
                    "blocking"
                })
                .detach();
            Spawned {
                told: Vec::new(),
                _kept: sender.spawn(async {
                    meridian_loop::sleep(Duration::ZERO).await;
                    "kept"
                }),
                unblock_blocking: Some(unblock_blocking),
                unblock_late: Some(unblock_late),
            }
        });
        run_until("the late one told", || {
            app.with(|spawned| spawned.told.contains(&"late"))
        });
        assert_eq!(
            app.with(|spawned| spawned.told.clone()),
            ["kept", "blocking", "late"]
        );
    })
    .expect("thread loop");
}

struct Slid {
    value: f32,
    held: bool,
    told: Vec<(f32, bool)>,
}

impl Component for Slid {
    type Message = (f32, bool);

    fn update(&mut self, (value, held): (f32, bool)) {
        self.value = value;
        self.held = held;
        self.told.push((value, held));
    }

    fn view(&self, _: &Context) -> Vec<Surface<(f32, bool)>> {
        vec![layer(
            "slider",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            slider(self.value, |value, held| (value, held))
                .min_width(228.0)
                .foreground([0.0, 0.0, 0.0, 1.0]),
        )]
    }
}

#[test]
fn a_slider_is_set_where_it_is_pressed_and_slid_until_let_go() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Slid {
            value: 0.0,
            held: false,
            told: Vec::new(),
        });
        // The track's middle.
        let accent = |x| {
            let [red, green, blue] = compositor.screenshot().pixel(x, 16);
            green.min(blue) > 0x70 && red < 0x40
        };
        run_until("the slider shown", || {
            !accent(40) && compositor.screenshot().pixel(2, 16) != [0; 3]
        });
        compositor.press(114, 16);
        run_until("set where pressed", || accent(40) && accent(90));
        compositor.move_pointer(64, 30);
        run_until("slid back", || accent(40) && !accent(90));
        compositor.release();
        run_until("let go", || app.with(|slid| !slid.held));
        let told = app.with(|slid| slid.told.clone());
        assert_eq!(told.first(), Some(&(0.5, true)), "{told:?}");
        // The knob's middle travels between half its width in from either
        // end.
        let (share, held) = *told.last().expect("a value told");
        assert!((share - 54.0 / 208.0).abs() < 1e-4 && !held, "{told:?}");
    })
    .unwrap();
}

struct Rows {
    pressed: Option<usize>,
}

impl Component for Rows {
    type Message = usize;

    fn update(&mut self, row: usize) {
        self.pressed = Some(row);
    }

    fn view(&self, _: &Context) -> Vec<Surface<usize>> {
        vec![layer(
            "rows",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (100, 100),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            scroll(
                meridian_toolkit::Axis::Down,
                lazy_grid(1, 100, (100.0, 20.0), |at| {
                    empty()
                        .background(if at % 2 == 0 { RED } else { BLUE })
                        .on_press(at)
                }),
            ),
        )]
    }
}

#[test]
fn rows_scroll_by_the_wheel_and_fingers() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Rows { pressed: None });
        let shows = |y, color: [u8; 3]| compositor.screenshot().pixel(50, y) == color;
        run_until("the first rows", || {
            shows(3, [0xFF, 0, 0]) && shows(30, [0, 0, 0xFF])
        });

        // A notch moves a 100 pixel view 100^(2/3), 22 pixels whole:
        // the second row is at the top, ending 18 pixels down. Above
        // 16 pixels down it fades out.
        compositor.move_pointer(50, 50);
        compositor.scroll(0.0, 1.0);
        run_until("wheeled", || {
            shows(17, [0, 0, 0xFF]) && shows(18, [0xFF, 0, 0])
        });
        compositor.tap_touch(50, 3);
        run_until("the second row tapped", || {
            app.with(|rows| rows.pressed) == Some(1)
        });

        // The finger takes the rows after 8 pixels, and moves them 64
        // more: the fifth row ends 14 pixels down, the sixth 34.
        compositor.touch_drag(&[((50, 90), (50, 10))], true);
        run_until("dragged", || {
            shows(33, [0, 0, 0xFF]) && shows(34, [0xFF, 0, 0])
        });
        assert_eq!(app.with(|rows| rows.pressed), Some(1));
    })
    .unwrap();
}

struct Reds;

impl Component for Reds {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "reds",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (100, 100),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            scroll(
                meridian_toolkit::Axis::Down,
                lazy_grid(1, 100, (100.0, 20.0), |_| empty().background(RED)),
            ),
        )]
    }
}

#[test]
fn a_list_fades_out_at_an_end_it_goes_on_past() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| Reds);
        // Over the light background, the less of the red shows the more
        // green there is.
        let faded = |y| compositor.screenshot().pixel(50, y)[1];
        run_until(
            "the list, sharp at the top and fading at the bottom",
            || faded(50) == 0 && faded(3) == 0 && faded(97) > 0x80,
        );
        // 22 pixels on, the first row is no longer made, and the list
        // still fades at the top for all it goes on past it.
        compositor.move_pointer(50, 50);
        compositor.scroll(0.0, 1.0);
        run_until("fading at the top", || faded(3) > 0x80 && faded(50) == 0);
    })
    .unwrap();
}

struct Shades;

impl Component for Shades {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "shades",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (100, 100),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            scroll(
                meridian_toolkit::Axis::Down,
                lazy_grid(1, 100, (100.0, 20.0), |at| {
                    empty().background([at as f32 / 99.0, 0.0, 0.0, 1.0])
                }),
            ),
        )]
    }
}

#[test]
fn rows_flung_glide_on_as_fast_as_the_finger_went_however_late_it_is_read() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| Shades);
        let top = || {
            let red = compositor.screenshot().pixel(50, 3)[0];
            (f32::from(red) * 99.0 / 255.0).round() as u32
        };
        run_until("the first row", || top() == 0);

        // The finger takes the rows 10 pixels down and moves them 40
        // more in 40 milliseconds, all read at once after it lifts:
        // 1000 pixels a second, which glide on 250 more. Left where
        // the finger lifted, the third row would be at the top.
        compositor.touch(TouchAction::Down {
            finger: 0,
            x: 50.0,
            y: 90.0,
        });
        for step in 1..=5 {
            std::thread::sleep(Duration::from_millis(10));
            compositor.touch(TouchAction::Move {
                finger: 0,
                x: 50.0,
                y: f64::from(90 - 10 * step),
            });
        }
        compositor.touch(TouchAction::Up { finger: 0 });
        run_until("flung on", || top() >= 10);
    })
    .unwrap();
}

struct Pages {
    shown: u8,
    turned: u32,
}

impl Component for Pages {
    type Message = u8;

    fn update(&mut self, page: u8) {
        self.shown = page;
        self.turned += 1;
    }

    fn view(&self, _: &Context) -> Vec<Surface<u8>> {
        vec![layer(
            "pages",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            grid([
                stack(
                    self.shown,
                    [
                        empty()
                            .key(1u8)
                            .min_size(100.0, 40.0)
                            .background(RED)
                            .on_press(2),
                        empty().key(2u8).min_size(100.0, 40.0).background(BLUE),
                    ],
                )
                .cell(0, 0, 2, 1)
                .into(),
                empty()
                    .min_size(50.0, 50.0)
                    .background(WHITE)
                    .cell(0, 1, 1, 1),
                empty()
                    .min_size(50.0, 50.0)
                    .background(GREEN)
                    .cell(1, 1, 1, 1),
            ]),
        )]
    }
}

#[test]
fn a_stack_shows_and_takes_presses_for_one_view() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Pages {
            shown: 1,
            turned: 0,
        });
        let shows = |x, y, color: [u8; 3]| compositor.screenshot().pixel(x, y) == color;
        run_until("the first page", || {
            shows(50, 20, [0xFF, 0, 0]) && shows(25, 65, [0xFF; 3]) && shows(75, 65, [0, 0xFF, 0])
        });
        compositor.click(50, 20);
        run_until("the second page", || shows(50, 20, [0, 0, 0xFF]));
        compositor.click(50, 20);
        display.roundtrip();
        run_until("still the second page", || shows(50, 20, [0, 0, 0xFF]));
        assert_eq!(app.with(|pages| pages.turned), 1);
    })
    .unwrap();
}

struct Fading {
    pressed: u32,
}

impl Component for Fading {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.pressed += 1;
    }

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        let mut top = vec![
            empty()
                .key(1u8)
                .min_size(50.0, 50.0)
                .background(WHITE)
                .on_press(()),
        ];
        if self.pressed == 0 {
            top.push(
                empty()
                    .key(2u8)
                    .min_size(50.0, 50.0)
                    .background(GREEN)
                    .animate(Spring::QUICK),
            );
        }
        vec![layer(
            "fading",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (100, 100),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            grid([
                meridian_toolkit::View::from(row(top).cell(0, 0, 1, 1)),
                stack(
                    self.pressed.min(1),
                    [
                        empty().key(0u32).min_size(100.0, 50.0).background(RED),
                        empty().key(1u32).min_size(100.0, 50.0).background(BLUE),
                    ],
                )
                .crossfade(Spring::QUICK)
                .cell(0, 1, 1, 1)
                .into(),
            ])
            .background([0.0, 0.0, 0.0, 1.0]),
        )]
    }
}

#[test]
fn views_fade_out_and_crossfade_on_the_compositors_springs() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Fading { pressed: 0 });
        let shows = |x, y, color: [u8; 3]| compositor.screenshot().pixel(x, y) == color;
        run_until("shown", || {
            shows(75, 25, [0, 0xFF, 0]) && shows(50, 75, [0xFF, 0, 0])
        });
        compositor.click(25, 25);
        run_until("faded", || {
            shows(75, 25, [0, 0, 0]) && shows(50, 75, [0, 0, 0xFF])
        });
        compositor.click(25, 25);
        run_until("pressed again", || app.with(|fading| fading.pressed) == 2);
        assert!(shows(50, 75, [0, 0, 0xFF]));
    })
    .unwrap();
}

#[derive(Debug, Clone)]
enum Gesture {
    Pressed,
    Held,
    Dragged(Drag),
    Later,
}

struct Gestures {
    sender: Sender<Gesture>,
    told: Vec<String>,
}

impl Component for Gestures {
    type Message = Gesture;

    fn update(&mut self, gesture: Gesture) {
        if let Gesture::Pressed = gesture {
            let sender = self.sender.clone();
            meridian_loop::spawn(async move {
                meridian_loop::sleep(Duration::from_millis(50)).await;
                sender.send(Gesture::Later);
            });
        }
        let told = match gesture {
            Gesture::Dragged(drag) => format!("{:?} {} {}", drag.phase, drag.dx, drag.dy),
            other => format!("{other:?}"),
        };
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Gesture>> {
        vec![layer(
            "gestures",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            row![
                empty()
                    .min_size(100.0, 100.0)
                    .background(RED)
                    .on_press(Gesture::Pressed)
                    .on_long_press(Gesture::Held),
                empty()
                    .min_size(100.0, 100.0)
                    .background(BLUE)
                    .on_drag(Gesture::Dragged),
            ],
        )]
    }
}

#[test]
fn views_are_held_long_dragged_and_told_later() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |sender| Gestures {
            sender,
            told: Vec::new(),
        });
        let told = || app.with(|gestures| gestures.told.clone());
        run_until("shown", || {
            compositor.screenshot().pixel(150, 50) == [0, 0, 0xFF]
        });

        compositor.press(50, 50);
        run_until("held long", || told() == ["Held"]);
        compositor.release();
        compositor.click(50, 50);
        run_until("pressed, then told later", || told().len() == 3);
        assert_eq!(told()[1..], ["Pressed", "Later"]);

        compositor.drag((150, 50), (170, 90));
        run_until("dragged", || {
            told().last().is_some_and(|last| last.starts_with("Ended"))
        });
        let dragged = told()[3..].to_vec();
        assert!(
            dragged
                .first()
                .unwrap()
                .starts_with(&format!("{:?}", DragPhase::Began))
        );
        assert_eq!(dragged.last().unwrap(), "Ended 20 40", "{dragged:?}");
    })
    .unwrap();
}

#[test]
fn a_long_press_ticks_the_motor() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Motor(true));
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        assert!(display.motor());
        let app = Running::new(&display, |sender| Gestures {
            sender,
            told: Vec::new(),
        });
        let told = || app.with(|gestures| gestures.told.clone());
        run_until("shown", || {
            compositor.screenshot().pixel(150, 50) == [0, 0, 0xFF]
        });
        compositor.click(50, 50);
        // Pressed, it tells Later after a while.
        run_until("pressed", || told() == ["Pressed", "Later"]);
        compositor.press(50, 50);
        run_until("held long", || told().iter().any(|told| told == "Held"));
        compositor.release();
        display.roundtrip();
        assert_eq!(compositor.felt(), ["press"]);
    })
    .unwrap();
}

struct Flipped {
    on: bool,
}

impl Component for Flipped {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.on = !self.on;
    }

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "switch",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            switch_row("Flip", self.on, ()).min_size(300.0, 0.0),
        )]
    }
}

#[test]
fn a_switch_flipped_ticks_the_motor() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Motor(true));
    compositor.fake(Fake::Touchscreen(true));
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Flipped { on: false });
        run_until("shown", || compositor.screenshot().pixel(5, 5) != [0; 3]);
        compositor.tap_touch(50, 20);
        run_until("flipped", || app.with(|flipped| flipped.on));
        display.roundtrip();
        assert_eq!(compositor.felt(), ["control"]);
    })
    .unwrap();
}

#[test]
fn rows_are_roomier_while_the_app_is_used_by_touch() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| Flipped { on: false });
        let height = || {
            compositor
                .layers()
                .into_iter()
                .find(|layer| layer.namespace == "test")
                .map(|layer| layer.height)
        };
        run_until("shown", || height().is_some_and(|height| height > 0));
        let pointed = height().unwrap();
        compositor.tap_touch(50, 20);
        run_until("roomier after a finger", || {
            height().is_some_and(|touched| touched > pointed)
        });
        compositor.click(50, 20);
        run_until("tighter again under the pointer", || {
            height() == Some(pointed)
        });
    })
    .unwrap();
}

#[test]
fn a_slider_ticks_the_motor_as_it_reaches_an_end() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Motor(true));
    compositor.fake(Fake::Touchscreen(true));
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Slid {
            value: 0.5,
            held: false,
            told: Vec::new(),
        });
        run_until("the slider shown", || {
            compositor.screenshot().pixel(2, 17) != [0; 3]
        });
        let told = || app.with(|slid| slid.told.len());
        let slide = |x: f64| {
            let before = told();
            compositor.touch(TouchAction::Move {
                finger: 0,
                x,
                y: 17.0,
            });
            run_until("slid", || told() > before);
            display.roundtrip();
            compositor.felt()
        };
        compositor.touch(TouchAction::Down {
            finger: 0,
            x: 114.0,
            y: 17.0,
        });
        run_until("held", || told() > 0);
        assert_eq!(slide(160.0), Vec::<String>::new());
        assert_eq!(slide(226.0), ["control"], "at the end");
        assert_eq!(slide(227.0), Vec::<String>::new(), "still at the end");
        assert_eq!(slide(150.0), Vec::<String>::new());
        assert_eq!(slide(1.0), ["control"], "at the other end");
        compositor.touch(TouchAction::Up { finger: 0 });
    })
    .unwrap();
}

struct Popovers {
    open: bool,
}

impl Component for Popovers {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.open = false;
    }

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        let mut anchor = empty().min_size(100.0, 40.0).background(RED);
        if self.open {
            let card = empty()
                .min_size(60.0, 30.0)
                .background(GREEN)
                .on_press(())
                .popover(Side::Right, empty().min_size(20.0, 20.0).background(BLUE));
            anchor = anchor.popover(Side::Bottom, card);
        }
        vec![layer(
            "popovers",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            anchor,
        )]
    }
}

#[test]
fn popovers_show_beside_their_views_and_take_presses() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Popovers { open: true });
        let shows = |x, y, color: [u8; 3]| compositor.screenshot().pixel(x, y) == color;
        run_until("both popovers", || {
            shows(50, 20, [0xFF, 0, 0])
                && shows(50, 55, [0, 0xFF, 0])
                && shows(90, 55, [0, 0, 0xFF])
        });
        compositor.click(40, 55);
        run_until("closed", || {
            !shows(50, 55, [0, 0xFF, 0]) && !shows(90, 55, [0, 0, 0xFF])
        });
        assert!(!app.with(|popovers| popovers.open));
        assert!(shows(50, 20, [0xFF, 0, 0]));
    })
    .unwrap();
}

#[derive(Clone, Debug, PartialEq)]
enum Pressed {
    Picked,
    Closed,
}

#[derive(Default)]
struct OnPress {
    told: Vec<Pressed>,
}

impl Component for OnPress {
    type Message = Pressed;

    fn update(&mut self, told: Pressed) {
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Pressed>> {
        let card = empty()
            .min_size(60.0, 30.0)
            .background(GREEN)
            .on_press(Pressed::Picked);
        let anchor = empty()
            .min_size(100.0, 40.0)
            .background(RED)
            .popover_on_press(Side::Bottom, card, Some(Pressed::Closed));
        vec![layer(
            "on-press",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            anchor,
        )]
    }
}

#[test]
fn a_popover_opened_by_a_press_closes_on_a_pick_or_a_press_elsewhere() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| OnPress::default());
        let shows = |x, y, color: [u8; 3]| compositor.screenshot().pixel(x, y) == color;
        run_until("the view", || shows(50, 20, [0xFF, 0, 0]));
        assert!(!shows(50, 55, [0, 0xFF, 0]));
        compositor.click(50, 20);
        run_until("the popover", || shows(50, 55, [0, 0xFF, 0]));
        compositor.click(50, 55);
        run_until("picked and closed", || {
            app.with(|on_press| on_press.told.clone()) == vec![Pressed::Picked, Pressed::Closed]
                && !shows(50, 55, [0, 0xFF, 0])
        });
        compositor.click(50, 20);
        run_until("open again", || shows(50, 55, [0, 0xFF, 0]));
        compositor.click(400, 400);
        run_until("closed by a press elsewhere", || {
            app.with(|on_press| on_press.told.clone())
                == vec![Pressed::Picked, Pressed::Closed, Pressed::Closed]
                && !shows(50, 55, [0, 0xFF, 0])
        });
    })
    .unwrap();
}

struct OnOutput {
    output: Option<String>,
    went: Vec<String>,
}

impl Component for OnOutput {
    type Message = String;

    fn update(&mut self, went: String) {
        self.went.push(went);
    }

    fn view(&self, _: &Context) -> Vec<Surface<String>> {
        vec![
            layer(
                "square",
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: Anchor::Top | Anchor::Left,
                    output: self.output.clone(),
                    namespace: "on-output".to_owned(),
                    ..LayerOptions::default()
                },
                empty().min_size(40.0, 40.0).background(RED),
            )
            .on_output(|name| name),
        ]
    }
}

#[test]
fn outputs_are_listed_and_a_surface_goes_on_the_one_named() {
    let session = Session::builder().outputs(2).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let mut listed: Vec<Output> = display
            .outputs()
            .into_iter()
            .map(|output| Output {
                description: String::new(),
                ..output
            })
            .collect();
        listed.sort_by(|one, other| one.name.cmp(&other.name));
        let mut expected: Vec<Output> = compositor
            .outputs()
            .into_iter()
            .map(|output| Output {
                name: output.name,
                description: String::new(),
                x: output.x,
                y: output.y,
                width: output.width,
                height: output.height,
                transform: meridian_toolkit::Transform::Normal,
                mode: Some((output.width, output.height)),
            })
            .collect();
        expected.sort_by(|one, other| one.name.cmp(&other.name));
        assert_eq!(listed, expected);
        let second = compositor.outputs()[1].clone();
        let app = Running::new(&display, |_| OnOutput {
            output: Some(second.name.clone()),
            went: Vec::new(),
        });
        run_until("the square on the second output", || {
            compositor.layers().iter().any(|layer| {
                layer.namespace == "on-output" && layer.output == second.name && layer.x == second.x
            })
        });
        run_until("told it went on the second output", || {
            app.with(|square| square.went == [second.name.clone()])
        });
    })
    .unwrap();
}

#[derive(Debug, Clone, PartialEq)]
enum Shown {
    Under,
    Over,
    Placed(Placed),
}

#[derive(Default)]
struct Through {
    told: Vec<Shown>,
}

impl Component for Through {
    type Message = Shown;

    fn update(&mut self, shown: Shown) {
        self.told.push(shown);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Shown>> {
        vec![layer(
            "through",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty()
                .min_size(100.0, 40.0)
                .background(RED)
                .on_press(Shown::Under)
                .popover(
                    Side::Bottom,
                    empty()
                        .min_size(60.0, 30.0)
                        .background(GREEN)
                        .on_press(Shown::Over),
                )
                .popover_offset(0.0, -20.0)
                .passive_popover()
                .on_popover_placed(Shown::Placed),
        )]
    }
}

#[test]
fn a_passive_popover_lets_presses_through_and_tells_where_it_went() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Through::default());
        run_until("the popover over its view", || {
            compositor.screenshot().pixel(50, 35) == [0, 0xFF, 0]
        });
        let placed = Shown::Placed(Placed {
            x: 20.0,
            y: 20.0,
            width: 60.0,
            height: 30.0,
        });
        run_until("told where it went", || {
            app.with(|through| through.told.contains(&placed))
        });
        compositor.click(50, 30);
        run_until("pressed under it", || {
            app.with(|through| through.told.contains(&Shown::Under))
        });
        assert!(!app.with(|through| through.told.contains(&Shown::Over)));
    })
    .unwrap();
}

struct Named;

impl Component for Named {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "named",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            row![
                empty()
                    .min_size(100.0, 40.0)
                    .background(RED)
                    .on_press(())
                    .tooltip("First"),
                empty()
                    .min_size(100.0, 40.0)
                    .background(BLUE)
                    .on_press(())
                    .tooltip("Second"),
            ],
        )]
    }
}

#[test]
fn a_tooltip_shows_once_the_pointer_rests_and_goes_as_it_is_pressed() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| Named);
        run_until("the views", || {
            compositor.screenshot().pixel(150, 20) == [0, 0, 0xFF]
        });
        let bare = compositor.screenshot();
        let under = |x: i32| {
            let shot = compositor.screenshot();
            (x - 10..x + 10)
                .flat_map(|x| (46..70).map(move |y| (x, y)))
                .any(|(x, y)| shot.pixel(x, y) != bare.pixel(x, y))
        };

        compositor.move_pointer(50, 20);
        let rested = Instant::now();
        run_until("the first tooltip", || under(50));
        assert!(
            rested.elapsed() >= Duration::from_millis(400),
            "shown after {:?}",
            rested.elapsed()
        );

        compositor.move_pointer(150, 20);
        let moved = Instant::now();
        run_until("the second tooltip", || under(150));
        assert!(
            moved.elapsed() < Duration::from_millis(400),
            "shown after {:?}, as if none showed just before",
            moved.elapsed()
        );
        run_until("the first gone", || !under(50));

        compositor.press(150, 20);
        run_until("put away as it is pressed", || !under(150));
        compositor.release();
        let pressed = Instant::now();
        run_until("a while after", || {
            pressed.elapsed() > Duration::from_millis(800)
        });
        assert!(!under(150), "back while the pointer stays");

        compositor.move_pointer(150, 300);
        run_until("left", || !under(150));
        compositor.move_pointer(150, 20);
        run_until("back as the pointer comes again", || under(150));
    })
    .unwrap();
}

#[derive(Debug, Clone, PartialEq)]
enum Menu {
    Open,
    Dismissed,
}

#[derive(Default)]
struct Menus {
    open: bool,
    told: Vec<Menu>,
}

impl Component for Menus {
    type Message = Menu;

    fn update(&mut self, told: Menu) {
        self.open = told == Menu::Open;
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Menu>> {
        let mut anchor = empty()
            .min_size(100.0, 40.0)
            .background(RED)
            .on_press(Menu::Open);
        if self.open {
            anchor = anchor
                .popover(Side::Bottom, empty().min_size(60.0, 30.0).background(GREEN))
                .on_popover_dismissed(Menu::Dismissed);
        }
        vec![layer(
            "menus",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            anchor,
        )]
    }
}

#[test]
fn a_menu_takes_the_input_and_is_dismissed_by_a_press_outside_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Menus::default());
        let shows = |x, y, color: [u8; 3]| compositor.screenshot().pixel(x, y) == color;
        run_until("the view", || shows(50, 20, [0xFF, 0, 0]));
        compositor.click(50, 20);
        run_until("the menu", || shows(50, 55, [0, 0xFF, 0]));
        compositor.click(400, 300);
        run_until("told it was dismissed", || {
            app.with(|menus| menus.told == [Menu::Open, Menu::Dismissed])
        });
        run_until("the menu gone", || !shows(50, 55, [0, 0xFF, 0]));
        compositor.click(50, 20);
        run_until("the menu again", || shows(50, 55, [0, 0xFF, 0]));
    })
    .unwrap();
}

struct Beside {
    presses: u32,
}

impl Component for Beside {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.presses += 1;
    }

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "beside",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                margins: [0, 0, 0, 300],
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty().min_size(100.0, 40.0).background(BLUE).on_press(()),
        )]
    }
}

#[test]
fn a_press_on_another_surface_of_the_program_only_closes_a_menu() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Menus::default());
        let beside = Running::new(&display, |_| Beside { presses: 0 });
        let shows = |x, y, color: [u8; 3]| compositor.screenshot().pixel(x, y) == color;
        run_until("the views", || {
            shows(50, 20, [0xFF, 0, 0]) && shows(350, 20, [0, 0, 0xFF])
        });
        compositor.click(50, 20);
        run_until("the menu", || shows(50, 55, [0, 0xFF, 0]));
        compositor.click(350, 20);
        run_until("told it was dismissed", || {
            app.with(|menus| menus.told == [Menu::Open, Menu::Dismissed])
        });
        run_until("the menu gone", || !shows(50, 55, [0, 0xFF, 0]));
        assert_eq!(beside.with(|beside| beside.presses), 0, "the press went on");

        compositor.tap_touch(50, 20);
        run_until("the menu by a finger", || shows(50, 55, [0, 0xFF, 0]));
        compositor.tap_touch(350, 20);
        run_until("told it was dismissed again", || {
            app.with(|menus| menus.told.len() == 4)
        });
        assert_eq!(beside.with(|beside| beside.presses), 0, "the tap went on");

        compositor.click(350, 20);
        run_until("pressed with no menu open", || {
            beside.with(|beside| beside.presses) == 1
        });
    })
    .unwrap();
}

#[derive(Default)]
struct KeyedMenus(Menus);

impl Component for KeyedMenus {
    type Message = Menu;

    fn update(&mut self, told: Menu) {
        self.0.update(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Menu>> {
        let mut anchor = empty()
            .min_size(100.0, 40.0)
            .background(RED)
            .on_press(Menu::Open)
            .autofocus();
        if self.0.open {
            anchor = anchor
                .popover(Side::Bottom, empty().min_size(60.0, 30.0).background(GREEN))
                .on_popover_dismissed(Menu::Dismissed);
        }
        vec![layer(
            "menus",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::Exclusive,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            anchor,
        )]
    }
}

#[test]
fn a_menu_opened_from_the_keyboard_holds_it_and_escape_dismisses_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| KeyedMenus::default());
        let shows = |x, y, color: [u8; 3]| compositor.screenshot().pixel(x, y) == color;
        run_until("the view", || shows(50, 20, [0xFF, 0, 0]));
        compositor.tap("space");
        run_until("the menu", || shows(50, 55, [0, 0xFF, 0]));
        compositor.tap("Escape");
        run_until("told it was dismissed", || {
            app.with(|menus| menus.0.told == [Menu::Open, Menu::Dismissed])
        });
        run_until("the menu gone", || !shows(50, 55, [0, 0xFF, 0]));
    })
    .unwrap();
}

#[derive(Debug, Clone, PartialEq)]
enum Chose {
    Picked(usize),
    Closed,
    Shut,
}

#[derive(Default)]
struct Combo {
    chosen: usize,
    told: Vec<Chose>,
    windowed: bool,
}

impl Component for Combo {
    type Message = Chose;

    fn update(&mut self, told: Chose) {
        if let Chose::Picked(at) = told {
            self.chosen = at;
        }
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Chose>> {
        let choices = ["Left".to_owned(), "Right".to_owned()];
        let row = combo_row("Hand", &choices, self.chosen, Chose::Picked)
            .on_close(Chose::Closed)
            .autofocus()
            .min_size(300.0, 0.0)
            .background(WHITE);
        if self.windowed {
            let options = WindowOptions {
                title: "Combo".to_owned(),
                app_id: "org.example.Combo".to_owned(),
                size: (300, 200),
                ..WindowOptions::default()
            };
            let sheet = dialog("Settings", Chose::Shut, column![row])
                .width(280.0)
                .no_scrim()
                .shortcut("Escape", Chose::Shut);
            let content = overlay![empty().background(GREEN).expand(), sheet];
            return vec![window("combo", options, content)];
        }
        vec![layer(
            "combo",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::Exclusive,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            row,
        )]
    }
}

#[test]
fn a_combo_row_opens_its_menu_and_closes_it_as_a_choice_is_picked() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.move_pointer(500, 500);
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Combo::default());
        run_until("the row", || {
            compositor.screenshot().pixel(10, 10) == [0xFF, 0xFF, 0xFF]
        });
        let closed = compositor.screenshot();
        let open = || compositor.screenshot().pixel(237, 97) != closed.pixel(237, 97);
        let told = |count| app.with(|combo| combo.told.len() == count);
        compositor.click(250, 25);
        run_until("the menu", open);
        compositor.click(237, 97);
        run_until("told the choice pressed", || told(2));
        run_until("the menu gone", || !open());
        assert_eq!(app.with(|combo| combo.chosen), 1);

        compositor.click(250, 25);
        run_until("the menu again", open);
        compositor.click(400, 300);
        run_until("told it closed", || told(3));
        run_until("the menu gone again", || !open());

        compositor.tap("space");
        run_until("the menu by the keyboard", open);
        compositor.tap("Up");
        compositor.tap("Return");
        run_until("told the choice taken", || told(5));
        run_until("the menu gone once more", || !open());

        compositor.tap("space");
        run_until("the menu once more", open);
        compositor.tap("Escape");
        run_until("told it closed by Escape", || told(6));
        run_until("the menu gone at last", || !open());
        compositor.click(250, 25);
        run_until("the menu opened by a click after Escape", open);
        assert_eq!(
            app.with(|combo| combo.told.clone()),
            [
                Chose::Picked(1),
                Chose::Closed,
                Chose::Closed,
                Chose::Picked(0),
                Chose::Closed,
                Chose::Closed,
            ]
        );
    })
    .unwrap();
}

#[test]
fn a_combo_rows_menu_on_a_window_opens_again_by_a_click_after_escape() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Combo {
            windowed: true,
            ..Combo::default()
        });
        let mut shown = None;
        run_until("the window", || {
            shown = compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == "org.example.Combo");
            shown.is_some()
        });
        let shown = shown.unwrap();
        let (x, y) = (shown.x, shown.y);
        // The dialog's sheet at the window's foot, its row 165 down.
        run_until("the row", || {
            compositor.screenshot().pixel(x + 100, y + 165) == [0xFF, 0xFF, 0xFF]
        });
        let closed = compositor.screenshot();
        let open =
            || compositor.screenshot().pixel(x + 250, y + 234) != closed.pixel(x + 250, y + 234);
        let told = |count| app.with(|combo| combo.told.len() == count);
        compositor.click(x + 242, y + 165);
        run_until("the menu", open);
        compositor.tap("Escape");
        run_until("told it closed by Escape", || told(1));
        run_until("the menu gone", || !open());
        compositor.click(x + 242, y + 165);
        run_until("the menu opened by a click after Escape", open);
        compositor.tap("Escape");
        run_until("told it closed by Escape again", || told(2));
        run_until("the menu gone again", || !open());
        compositor.tap("Escape");
        run_until("told the dialog shut by Escape", || told(3));
        assert_eq!(
            app.with(|combo| combo.told.clone()),
            [Chose::Closed, Chose::Closed, Chose::Shut]
        );
    })
    .unwrap();
}

#[derive(Debug, Clone, PartialEq)]
enum Toasted {
    Show(&'static str),
    Gone,
}

#[derive(Default)]
struct Toasting {
    text: Option<&'static str>,
    gone: Vec<Instant>,
}

impl Component for Toasting {
    type Message = Toasted;

    fn update(&mut self, told: Toasted) {
        match told {
            Toasted::Show(text) => self.text = Some(text),
            Toasted::Gone => {
                self.text = None;
                self.gone.push(Instant::now());
            }
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Toasted>> {
        let mut shown = vec![empty().min_size(400.0, 200.0).background(RED)];
        shown.extend(self.text.map(|text| {
            meridian_toolkit::toast(text, Toasted::Gone)
                .timeout(TOAST_FOR)
                .into()
        }));
        vec![layer(
            "toast",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            overlay(shown),
        )]
    }
}

const TOAST_FOR: Duration = Duration::from_millis(600);

#[test]
fn a_toast_goes_once_it_has_shown_its_time_held_while_the_pointer_is_on_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Toasting::default());
        run_until("the layer", || {
            compositor.screenshot().pixel(10, 10) == [0xFF, 0, 0]
        });
        let gone = || app.with(|toasting| toasting.gone.len());
        let run_for = |time: Duration| {
            let until = Instant::now() + time;
            run_until("the time", || Instant::now() >= until);
        };

        compositor.move_pointer(10, 10);
        let shown = Instant::now();
        app.sender().send(Toasted::Show("Copied"));
        run_until("the toast gone", || gone() == 1);
        assert!(app.with(|toasting| toasting.gone[0]) >= shown + TOAST_FOR);

        app.sender().send(Toasted::Show("Copied"));
        run_for(TOAST_FOR / 2);
        app.sender().send(Toasted::Show("Moved"));
        let moved = Instant::now();
        run_until("the other text gone", || gone() == 2);
        assert!(app.with(|toasting| toasting.gone[1]) >= moved + TOAST_FOR);

        app.sender().send(Toasted::Show("Copied"));
        compositor.move_pointer(200, 156);
        run_for(TOAST_FOR * 2);
        assert_eq!(gone(), 2, "the toast went with the pointer on it");
        compositor.move_pointer(10, 10);
        let left = Instant::now();
        run_until("the toast gone after the pointer left", || gone() == 3);
        assert!(app.with(|toasting| toasting.gone[2]) >= left + TOAST_FOR);
    })
    .unwrap();
}

#[derive(Debug, Clone, PartialEq)]
enum Spun {
    Set(f64),
    Poked,
}

#[derive(Default)]
struct Spin {
    value: f64,
    told: Vec<f64>,
    poked: bool,
}

impl Component for Spin {
    type Message = Spun;

    fn update(&mut self, told: Spun) {
        match told {
            Spun::Set(value) => {
                self.value = value;
                self.told.push(value);
            }
            Spun::Poked => self.poked = true,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Spun>> {
        vec![layer(
            "spin",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::Exclusive,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            column![
                empty()
                    .min_size(20.0, 20.0)
                    .background(if self.poked { GREEN } else { RED }),
                meridian_toolkit::spin_row(
                    "Copies",
                    self.value,
                    meridian_toolkit::Steps::new(1.0, 10.0, 1.0),
                    Spun::Set,
                )
                .min_size(300.0, 0.0),
            ],
        )]
    }
}

#[test]
fn a_spin_row_keeps_what_is_typed_until_enter_or_leaving_reads_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Spin {
            value: 3.0,
            ..Spin::default()
        });
        let shows = |x, y, color: [u8; 3]| compositor.screenshot().pixel(x, y) == color;
        run_until("the row", || shows(10, 10, [0xFF, 0, 0]));
        let told = |values: &[f64]| app.with(|spin| spin.told == values);
        let clear = || {
            for _ in 0..3 {
                compositor.tap("BackSpace");
            }
        };
        compositor.tap("Tab");
        clear();
        compositor.type_text("7");
        // The view made again keeps what is typed.
        app.sender().send(Spun::Poked);
        run_until("the view made again", || shows(10, 10, [0, 0xFF, 0]));
        compositor.tap("Return");
        run_until("told what Enter read", || told(&[7.0]));

        clear();
        compositor.type_text("50");
        compositor.tap("Return");
        run_until("told it within its steps", || told(&[7.0, 10.0]));

        clear();
        compositor.type_text("4");
        compositor.tap("Tab");
        run_until("told what leaving read", || told(&[7.0, 10.0, 4.0]));
    })
    .unwrap();
}

#[derive(Debug, Clone, PartialEq)]
enum Focusing {
    Open,
    Typed(u8, String),
    Dismissed,
}

#[derive(Default)]
struct AskedFocus {
    open: bool,
    told: Vec<Focusing>,
}

impl Component for AskedFocus {
    type Message = Focusing;

    fn update(&mut self, told: Focusing) {
        match told {
            Focusing::Open => self.open = true,
            Focusing::Dismissed => self.open = false,
            Focusing::Typed(..) => {}
        }
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Focusing>> {
        let mut anchor = empty()
            .min_size(100.0, 40.0)
            .background(RED)
            .on_press(Focusing::Open)
            .autofocus();
        if self.open {
            let fields = column![
                entry("")
                    .autofocus()
                    .on_input(|text| Focusing::Typed(0, text))
                    .min_size(80.0, 20.0),
                entry("")
                    .focus_on_show()
                    .on_input(|text| Focusing::Typed(1, text))
                    .min_size(80.0, 20.0),
            ]
            .background(GREEN);
            anchor = anchor
                .popover(Side::Bottom, fields)
                .on_popover_dismissed(Focusing::Dismissed);
        }
        vec![layer(
            "asked",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::Exclusive,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            anchor,
        )]
    }
}

#[test]
fn a_view_asking_for_the_focus_in_a_popover_takes_it_as_it_opens() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| AskedFocus::default());
        let shows = |x, y, color: [u8; 3]| compositor.screenshot().pixel(x, y) == color;
        run_until("the view", || shows(50, 20, [0xFF, 0, 0]));
        compositor.tap("space");
        run_until("the popover", || {
            (0..60).any(|y| shows(15, 40 + y, [0, 0xFF, 0]))
        });
        compositor.tap("x");
        run_until("typed", || {
            app.with(|asked| {
                asked
                    .told
                    .iter()
                    .any(|told| matches!(told, Focusing::Typed(..)))
            })
        });
        let typed: Vec<_> = app.with(|asked| {
            asked
                .told
                .iter()
                .filter(|told| matches!(told, Focusing::Typed(..)))
                .cloned()
                .collect()
        });
        assert_eq!(typed, [Focusing::Typed(1, "x".to_owned())]);
    })
    .unwrap();
}

#[derive(Debug, Clone, PartialEq)]
enum Opened {
    Menu(u8),
    Dismissed,
    Middle(u8),
}

#[derive(Default)]
struct TwoMenus {
    open: Option<u8>,
    told: Vec<Opened>,
}

impl Component for TwoMenus {
    type Message = Opened;

    fn update(&mut self, told: Opened) {
        match told {
            Opened::Menu(which) => self.open = Some(which),
            Opened::Dismissed => self.open = None,
            Opened::Middle(_) => {}
        }
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Opened>> {
        let opening = |which: u8| {
            let view = empty()
                .min_size(100.0, 40.0)
                .background(RED)
                .on_secondary_press(move |_, _| Opened::Menu(which))
                .on_middle_press(Opened::Middle(which));
            if self.open == Some(which) {
                view.popover(Side::Bottom, empty().min_size(60.0, 30.0).background(GREEN))
                    .on_popover_dismissed(Opened::Dismissed)
            } else {
                view
            }
        };
        vec![layer(
            "menus",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            row![opening(1), opening(2)],
        )]
    }
}

#[test]
fn a_secondary_click_closing_a_menu_opens_the_one_under_it_and_a_click_only_closes() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| TwoMenus::default());
        let shows = |x, y, color: [u8; 3]| compositor.screenshot().pixel(x, y) == color;
        run_until("the views", || shows(150, 20, [0xFF, 0, 0]));
        compositor.middle_click(150, 20);
        run_until("told of the middle button", || {
            app.with(|menus| menus.told.contains(&Opened::Middle(2)))
        });
        compositor.right_click(50, 20);
        run_until("the first menu", || shows(50, 55, [0, 0xFF, 0]));
        compositor.right_click(150, 20);
        run_until("the second menu in its place", || {
            shows(150, 55, [0, 0xFF, 0])
        });
        compositor.click(50, 20);
        run_until("the menu gone", || !shows(150, 55, [0, 0xFF, 0]));
        app.with(|menus| {
            assert_eq!(
                menus.told,
                [
                    Opened::Middle(2),
                    Opened::Menu(1),
                    Opened::Dismissed,
                    Opened::Menu(2),
                    Opened::Dismissed,
                ]
            );
        });
    })
    .unwrap();
}

#[derive(Default)]
struct BarMenus {
    open: Option<u8>,
    told: Vec<Opened>,
}

impl Component for BarMenus {
    type Message = Opened;

    fn update(&mut self, told: Opened) {
        match told {
            Opened::Menu(which) => self.open = Some(which),
            Opened::Dismissed => self.open = None,
            Opened::Middle(_) => {}
        }
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Opened>> {
        let opening = |which: u8| {
            let view = empty()
                .min_size(100.0, 40.0)
                .background(RED)
                .on_press(Opened::Menu(which))
                .opens_menu()
                .tooltip("Menu");
            if self.open == Some(which) {
                view.popover(Side::Bottom, empty().min_size(60.0, 30.0).background(GREEN))
                    .on_popover_dismissed(Opened::Dismissed)
            } else {
                view
            }
        };
        let pressed = empty()
            .min_size(100.0, 40.0)
            .background(BLUE)
            .on_press(Opened::Middle(3));
        vec![layer(
            "menus",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            row![opening(1), opening(2), pressed],
        )]
    }
}

#[test]
fn a_click_closing_a_menu_opens_another_s_and_only_closes_on_its_own_or_elsewhere() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| BarMenus::default());
        let shows = |x, y, color: [u8; 3]| compositor.screenshot().pixel(x, y) == color;
        let told = || app.with(|menus| menus.told.clone());
        run_until("the views", || shows(250, 20, [0, 0, 0xFF]));
        compositor.click(50, 20);
        run_until("the first menu", || shows(50, 55, [0, 0xFF, 0]));
        compositor.click(150, 20);
        run_until("the second menu in its place", || {
            shows(150, 55, [0, 0xFF, 0])
        });
        compositor.click(150, 20);
        run_until("the second menu closed", || told().len() == 4);
        compositor.click(50, 20);
        run_until("the first menu again", || told().len() == 5);
        compositor.click(250, 20);
        run_until("the menu closed beside", || told().len() == 6);
        let closed = Instant::now();
        run_until("a while for what may follow", || {
            closed.elapsed() > Duration::from_millis(300)
        });
        assert_eq!(
            told(),
            [
                Opened::Menu(1),
                Opened::Dismissed,
                Opened::Menu(2),
                Opened::Dismissed,
                Opened::Menu(1),
                Opened::Dismissed,
            ]
        );
    })
    .unwrap();
}

#[test]
fn the_pointer_coming_onto_another_view_with_a_menu_open_goes_on_to_its_menu() {
    // With the menus' fade, for the first not to be seen fading.
    let session = Session::builder().animated(1.0).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| BarMenus::default());
        let shows = |x, y, color: [u8; 3]| compositor.screenshot().pixel(x, y) == color;
        let told = || app.with(|menus| menus.told.clone());
        run_until("the views", || shows(250, 20, [0, 0, 0xFF]));
        let bare = compositor.screenshot().pixel(50, 55);
        compositor.move_pointer(150, 20);
        compositor.move_pointer(50, 20);
        compositor.click(50, 20);
        run_until("the first menu", || shows(50, 55, [0, 0xFF, 0]));
        compositor.move_pointer(150, 20);
        let mut shot = compositor.screenshot();
        run_until("the second menu in its place", || {
            shot = compositor.screenshot();
            shot.pixel(150, 55) == [0, 0xFF, 0]
        });
        assert_eq!(
            shot.pixel(50, 55),
            bare,
            "the first menu still fading as the second shows"
        );
        compositor.move_pointer(250, 20);
        let moved = Instant::now();
        run_until("a while for what may follow", || {
            moved.elapsed() > Duration::from_millis(300)
        });
        assert_eq!(
            told(),
            [Opened::Menu(1), Opened::Dismissed, Opened::Menu(2)],
            "only a view that opens a menu takes the open one's place"
        );
    })
    .unwrap();
}

#[test]
fn a_click_closing_a_view_s_menu_puts_its_tooltip_away_until_the_pointer_comes_again() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| BarMenus::default());
        run_until("the views", || {
            compositor.screenshot().pixel(250, 20) == [0, 0, 0xFF]
        });
        let bare = compositor.screenshot();
        let under = || {
            let shot = compositor.screenshot();
            (40..60)
                .flat_map(|x| (46..70).map(move |y| (x, y)))
                .any(|(x, y)| shot.pixel(x, y) != bare.pixel(x, y))
        };
        // Opened by the click closing the other's.
        compositor.click(150, 20);
        run_until("the other menu", || {
            compositor.screenshot().pixel(150, 55) == [0, 0xFF, 0]
        });
        compositor.click(50, 20);
        run_until("the menu", under);
        let opened = Instant::now();
        run_until("long enough for a tooltip", || {
            opened.elapsed() > Duration::from_millis(800)
        });
        compositor.click(50, 20);
        run_until("the menu closed", || {
            app.with(|menus| menus.open.is_none()) && !under()
        });
        let closed = Instant::now();
        run_until("a while after", || {
            closed.elapsed() > Duration::from_millis(800)
        });
        assert!(!under(), "the tooltip came while the pointer stayed");
    })
    .unwrap();
}

#[derive(Default)]
struct Shadowed {
    told: Vec<Placed>,
}

impl Component for Shadowed {
    type Message = Placed;

    fn update(&mut self, placed: Placed) {
        self.told.push(placed);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Placed>> {
        let card = empty()
            .min_size(60.0, 30.0)
            .background(GREEN)
            .box_shadow(BoxShadow {
                offset: Point { x: 0.0, y: 4.0 },
                blur: 12.0,
                spread: 0.0,
                color: [0.0, 0.0, 0.0, 1.0],
                inset: false,
            });
        vec![layer(
            "shadowed",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty()
                .min_size(100.0, 40.0)
                .background(RED)
                .popover(Side::Bottom, card)
                .on_popover_placed(|placed| placed),
        )]
    }
}

#[test]
fn a_popover_s_card_goes_beside_its_view_and_its_shadow_around_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Shadowed::default());
        let pixel = |x, y| compositor.screenshot().pixel(x, y);
        run_until("the card under its view", || {
            pixel(50, 42) == [0, 0xFF, 0] && pixel(50, 68) == [0, 0xFF, 0]
        });
        let placed = Placed {
            x: 20.0,
            y: 40.0,
            width: 60.0,
            height: 30.0,
        };
        run_until("told where the card went", || {
            app.with(|shadowed| shadowed.told.last() == Some(&placed))
        });
        assert_eq!(pixel(50, 20), [0xFF, 0, 0], "the view uncovered");
        let shot = compositor.screenshot();
        let [r, g, b] = shot.pixel(50, 74);
        let [br, bg, bb] = shot.pixel(50, 120);
        assert!(
            u32::from(r) + u32::from(g) + u32::from(b)
                < u32::from(br) + u32::from(bg) + u32::from(bb),
            "no shadow under the card: {:?} over {:?}",
            [r, g, b],
            [br, bg, bb]
        );
    })
    .unwrap();
}

#[derive(Default)]
struct Crowded {
    told: Vec<Placed>,
}

impl Component for Crowded {
    type Message = Placed;

    fn update(&mut self, placed: Placed) {
        self.told.push(placed);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Placed>> {
        vec![layer(
            "crowded",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                margins: [300, 0, 0, 0],
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty()
                .min_size(100.0, 40.0)
                .background(RED)
                .popover(
                    Side::Bottom,
                    empty().min_size(60.0, 400.0).background(GREEN),
                )
                .on_popover_placed(|placed| placed),
        )]
    }
}

#[test]
fn a_popover_with_no_room_on_either_side_slides_onto_the_output() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Crowded::default());
        // 300 down a 640 tall output, a 400 tall card fits under its view
        // or over it only once slid up to end at the output's bottom.
        let placed = Placed {
            x: 20.0,
            y: -60.0,
            width: 60.0,
            height: 400.0,
        };
        run_until("the card slid onto the output", || {
            app.with(|crowded| crowded.told.last() == Some(&placed))
        });
        run_until("the card drawn at the output's bottom", || {
            compositor.screenshot().pixel(50, 630) == [0, 0xFF, 0]
        });
    })
    .unwrap();
}

#[derive(Default)]
struct Towering {
    placed: Option<Placed>,
    chosen: Option<usize>,
}

#[derive(Clone)]
enum Towered {
    Placed(Placed),
    Chose(usize),
}

impl Component for Towering {
    type Message = Towered;

    fn update(&mut self, told: Towered) {
        match told {
            Towered::Placed(placed) => self.placed = Some(placed),
            Towered::Chose(at) => self.chosen = Some(at),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Towered>> {
        let items = (0..40)
            .map(|at| meridian_toolkit::MenuItem::new(format!("Item {at}"), Towered::Chose(at)))
            .collect();
        vec![layer(
            "towering",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                margins: [300, 0, 0, 0],
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty()
                .min_size(100.0, 40.0)
                .background(RED)
                .popover(Side::Bottom, meridian_toolkit::menu([items]))
                .on_popover_placed(Towered::Placed),
        )]
    }
}

#[test]
fn a_menu_taller_than_the_output_is_cut_to_it_and_scrolls() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Towering::default());
        // Slid up to the output's top, 300 over its view, and cut at its
        // bottom, 640 down.
        run_until("the menu cut to the output", || {
            app.with(|towering| {
                towering.placed.is_some_and(|placed| {
                    (placed.y + 300.0).abs() < f32::EPSILON
                        && (placed.height - 640.0).abs() < f32::EPSILON
                })
            })
        });
        let placed = app.with(|towering| towering.placed).unwrap();
        let x = (placed.x + placed.width / 2.0) as i32;
        run_until("the card drawn down to the output's bottom", || {
            let shown = compositor.screenshot();
            shown.pixel(x, 635) != shown.pixel(600, 635)
        });
        compositor.move_pointer(x, 320);
        for _ in 0..60 {
            compositor.scroll(0.0, 1.0);
        }
        // A press stops the rows gliding, so they are let come to rest at
        // their end first, the last item just over the card's padding.
        let wheeled = Instant::now();
        run_until("the rows at rest", || {
            wheeled.elapsed() > Duration::from_secs(2)
        });
        compositor.click(x, 620);
        run_until("the last item pressed", || {
            app.with(|towering| towering.chosen) == Some(39)
        });
    })
    .unwrap();
}

struct Halved;

impl Component for Halved {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "halved",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty()
                .min_size(100.0, 40.0)
                .background(RED)
                .scale(0.5)
                .popover(Side::Bottom, empty().min_size(60.0, 30.0).background(GREEN)),
        )]
    }
}

#[test]
fn a_popover_goes_beside_its_view_as_that_is_drawn_scaled() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| Halved);
        let pixel = |x, y| compositor.screenshot().pixel(x, y);
        // Drawn from 25 to 75 across and 10 to 30 down.
        run_until("the card under the view as it is drawn", || {
            pixel(50, 20) == [0xFF, 0, 0] && pixel(50, 34) == [0, 0xFF, 0]
        });
    })
    .unwrap();
}

#[derive(Debug, Clone, PartialEq)]
enum Timed {
    Start,
    Stop,
    Rang,
}

struct Alarm {
    sender: Sender<Timed>,
    timer: Option<Timer>,
    rang: u32,
}

impl Component for Alarm {
    type Message = Timed;

    fn update(&mut self, timed: Timed) {
        match timed {
            Timed::Start => {
                self.timer = Some(self.sender.after(Duration::from_millis(50), Timed::Rang));
            }
            Timed::Stop => self.timer = None,
            Timed::Rang => self.rang += 1,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Timed>> {
        Vec::new()
    }
}

#[test]
fn a_timer_tells_its_message_later_unless_dropped_first() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |sender| Alarm {
            sender,
            timer: None,
            rang: 0,
        });
        app.sender().send(Timed::Start);
        run_until("rung", || app.with(|alarm| alarm.rang == 1));
        app.sender().send(Timed::Start);
        app.sender().send(Timed::Stop);
        let until = Instant::now() + Duration::from_millis(200);
        run_until("a while", || Instant::now() > until);
        assert_eq!(app.with(|alarm| alarm.rang), 1, "rung once dropped");
        // Dropping after it rang releases it without ringing again.
        app.sender().send(Timed::Start);
        run_until("rung again", || app.with(|alarm| alarm.rang == 2));
        app.sender().send(Timed::Stop);
        run_until("stopped", || app.with(|alarm| alarm.timer.is_none()));
    })
    .unwrap();
}

struct Moved {
    left: i32,
}

impl Component for Moved {
    type Message = i32;

    fn update(&mut self, left: i32) {
        self.left = left;
    }

    fn view(&self, _: &Context) -> Vec<Surface<i32>> {
        vec![layer(
            "moved",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                margins: [0, 0, 0, self.left],
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty().min_size(40.0, 40.0).background(RED),
        )]
    }
}

#[test]
fn a_surface_moved_by_its_margins_alone_goes_there() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Moved { left: 0 });
        let shows = |x, y| compositor.screenshot().pixel(x, y) == [0xFF, 0, 0];
        run_until("the square", || shows(20, 20));
        app.sender().send(100);
        run_until("the square moved", || shows(120, 20) && !shows(20, 20));
    })
    .unwrap();
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Locker {
    Told(Locking),
    Unlock,
}

struct Locked {
    lock: Option<SessionLock>,
    outputs: Vec<String>,
    told: Vec<Locking>,
}

impl Locked {
    fn new(display: &Display, sender: &Sender<Locker>) -> Self {
        Self {
            lock: Some(SessionLock::new(display, sender, Locker::Told)),
            outputs: display
                .outputs()
                .into_iter()
                .map(|output| output.name)
                .collect(),
            told: Vec::new(),
        }
    }
}

impl Component for Locked {
    type Message = Locker;

    fn update(&mut self, message: Locker) {
        match message {
            Locker::Told(locking) => self.told.push(locking),
            Locker::Unlock => {
                if let Some(lock) = self.lock.take() {
                    lock.unlock();
                }
            }
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Locker>> {
        let Some(lock) = &self.lock else {
            return Vec::new();
        };
        self.outputs
            .iter()
            .map(|output| lock_surface(lock, output, empty().background(GREEN)))
            .collect()
    }
}

#[test]
fn a_lock_covers_every_output_until_it_is_let_go_of_and_another_is_refused() {
    let session = Session::builder().outputs(2).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |sender| Locked::new(&display, &sender));
        run_until("the session locked", || {
            app.with(|locked| locked.told == [Locking::Locked])
        });
        let outputs = compositor.outputs();
        let middle = |output: &meridian_testing::OutputInfo| {
            compositor
                .screenshot_of(&output.name)
                .pixel(output.width / 2, output.height / 2)
        };
        run_until("every output covered", || {
            outputs.iter().all(|output| middle(output) == [0, 0xFF, 0])
        });
        let other = Display::from_socket(compositor.connect()).unwrap();
        let refused = Running::new(&other, |sender| Locked::new(&other, &sender));
        run_until("the other lock refused", || {
            refused.with(|locked| locked.told == [Locking::Finished])
        });
        app.sender().send(Locker::Unlock);
        run_until("the session unlocked", || {
            outputs.iter().all(|output| middle(output) != [0, 0xFF, 0])
        });
        assert_eq!(app.with(|locked| locked.told.clone()), [Locking::Locked]);
    })
    .unwrap();
}

#[test]
fn a_lock_let_go_of_as_it_comes_in_gives_the_session_back() {
    // It holds once it has faded in.
    let session = Session::builder().animated(1.0).start();
    let compositor = session.compositor();
    let output = compositor.outputs().remove(0);
    let middle = || {
        compositor
            .screenshot()
            .pixel(output.width / 2, output.height / 2)
    };
    let desktop = middle();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |sender| Locked::new(&display, &sender));
        run_until("the lock coming in", || {
            middle()[1] > desktop[1].saturating_add(30)
        });
        // Not reading its events meanwhile, the client has yet to hear
        // that the lock holds once the compositor said so.
        wait_until("the lock in", || middle() == [0, 0xFF, 0]);
        std::thread::sleep(Duration::from_millis(100));
        let lock = app.with(|locked| locked.lock.clone()).expect("a lock");
        lock.unlock();
        app.sender().send(Locker::Unlock);
        run_until("the session given back", || middle() == desktop);
    })
    .unwrap();
}

#[test]
fn a_lock_dropped_while_it_holds_leaves_the_session_locked() {
    let session = Session::start();
    let compositor = session.compositor();
    let output = compositor.outputs().remove(0);
    let middle = || {
        compositor
            .screenshot()
            .pixel(output.width / 2, output.height / 2)
    };
    let desktop = middle();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |sender| Locked::new(&display, &sender));
        run_until("the lock drawn", || middle() == [0, 0xFF, 0]);
        drop(app);
        drop(display);
    })
    .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_ne!(middle(), desktop, "the session unlocked");
}

fn write_png(path: &std::path::Path, width: u32, height: u32, pixel: impl Fn(u32) -> [u8; 4]) {
    let file = std::fs::File::create(path).expect("a file for the picture");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let pixels: Vec<u8> = (0..height)
        .flat_map(|_| (0..width).flat_map(&pixel))
        .collect();
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&pixels))
        .expect("the picture written");
}

struct Pictured {
    path: std::path::PathBuf,
}

impl Component for Pictured {
    type Message = std::path::PathBuf;

    fn update(&mut self, path: std::path::PathBuf) {
        self.path = path;
    }

    fn view(&self, _: &Context) -> Vec<Surface<std::path::PathBuf>> {
        vec![layer(
            "pictured",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            overlay![
                empty().min_size(100.0, 100.0).background(WHITE),
                picture(&self.path).radius(50.0),
            ],
        )]
    }
}

struct CopiedPicture {
    path: std::path::PathBuf,
    copied: Option<Result<Pixels, CopyError>>,
}

impl Component for CopiedPicture {
    type Message = Result<Pixels, CopyError>;

    fn update(&mut self, copied: Result<Pixels, CopyError>) {
        self.copied = Some(copied);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Result<Pixels, CopyError>>> {
        if self.copied.is_some() {
            return Vec::new();
        }
        vec![copy(
            "picture",
            (10, 10),
            1.0,
            picture(&self.path),
            |pixels| pixels,
        )]
    }
}

#[test]
fn a_picture_read_from_a_file_is_copied_once_it_is_drawn() {
    let folder = tempfile::tempdir().unwrap();
    let green = folder.path().join("green.png");
    write_png(&green, 10, 10, |_| [0, 0xFF, 0, 0xFF]);
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        // Read after the canvas is first drawn, the picture is drawn on
        // it again before it is copied, though it is never shown.
        let app = Running::new(&display, |_| CopiedPicture {
            path: green.clone(),
            copied: None,
        });
        run_until("copied", || app.with(|copied| copied.copied.is_some()));
        app.with(|copied| {
            let pixels = copied.copied.as_ref().unwrap().as_ref().unwrap();
            assert_eq!(rgba(pixels, 5, 5), [0, 0xFF, 0, 0xFF]);
        });
    })
    .unwrap();
}

#[test]
fn a_picture_read_from_a_file_covers_its_place_cut_round() {
    let folder = tempfile::tempdir().unwrap();
    let halves = folder.path().join("halves.png");
    // Red on the left, blue on the right: the middle square of it shows.
    write_png(&halves, 200, 100, |x| {
        if x < 100 {
            [0xFF, 0, 0, 0xFF]
        } else {
            [0, 0, 0xFF, 0xFF]
        }
    });
    let green = folder.path().join("green.png");
    write_png(&green, 10, 10, |_| [0, 0xFF, 0, 0xFF]);
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Pictured {
            path: halves.clone(),
        });
        let pixel = |x, y| compositor.screenshot().pixel(x, y);
        run_until("the picture", || {
            pixel(25, 50) == [0xFF, 0, 0] && pixel(75, 50) == [0, 0, 0xFF]
        });
        assert_eq!(pixel(3, 3), [0xFF; 3], "a corner cut off");
        assert_eq!(
            pixel(1, 50),
            [0xFF, 0, 0],
            "the circle reaching the left edge"
        );
        app.sender().send(green);
        run_until("the other picture", || pixel(50, 50) == [0, 0xFF, 0]);
        app.sender().send(folder.path().join("missing.png"));
        run_until("no picture", || pixel(50, 50) == [0xFF; 3]);
        app.sender().send(halves.clone());
        run_until("the first picture again", || pixel(25, 50) == [0xFF, 0, 0]);
    })
    .unwrap();
}

struct WholePictured {
    path: std::path::PathBuf,
}

impl Component for WholePictured {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "pictured",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            overlay![
                empty().min_size(100.0, 100.0).background(WHITE),
                fitted_picture(&self.path),
            ],
        )]
    }
}

#[test]
fn a_picture_fitted_shows_whole_in_the_middle_of_its_place() {
    let folder = tempfile::tempdir().unwrap();
    let halves = folder.path().join("halves.png");
    write_png(&halves, 200, 100, |x| {
        if x < 100 {
            [0xFF, 0, 0, 0xFF]
        } else {
            [0, 0, 0xFF, 0xFF]
        }
    });
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| WholePictured {
            path: halves.clone(),
        });
        let pixel = |x, y| compositor.screenshot().pixel(x, y);
        // Twice as wide as tall, it is 100 by 50 in a 100 square, both
        // halves showing, with room above and below.
        run_until("the picture", || {
            pixel(5, 50) == [0xFF, 0, 0] && pixel(95, 50) == [0, 0, 0xFF]
        });
        assert_eq!(pixel(50, 20), [0xFF; 3], "room above");
        assert_eq!(pixel(50, 80), [0xFF; 3], "room below");
        assert_eq!(pixel(50, 30), [0, 0, 0xFF], "its top 25 down");
    })
    .unwrap();
}

struct SizedPicture {
    path: std::path::PathBuf,
    side: f32,
}

impl Component for SizedPicture {
    type Message = f32;

    fn update(&mut self, side: f32) {
        self.side = side;
    }

    fn view(&self, _: &Context) -> Vec<Surface<f32>> {
        vec![layer(
            "pictured",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            overlay![
                empty().min_size(100.0, 100.0).background(WHITE),
                fitted_picture(&self.path)
                    .min_size(self.side, self.side)
                    .max_width(self.side)
                    .max_height(self.side)
                    .align(Align::Start, Align::Start),
            ],
        )]
    }
}

#[test]
fn a_drawing_shown_larger_than_its_size_is_drawn_as_large_as_it_shows() {
    let folder = tempfile::tempdir().unwrap();
    let halves = folder.path().join("halves.svg");
    std::fs::write(
        &halves,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10">
          <rect width="5" height="10" fill="#ff0000"/>
          <rect x="5" width="5" height="10" fill="#0000ff"/></svg>"##,
    )
    .unwrap();
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| SizedPicture {
            path: halves.clone(),
            side: 20.0,
        });
        let pixel = |x, y| compositor.screenshot().pixel(x, y);
        run_until("the drawing small", || {
            pixel(9, 10) == [0xFF, 0, 0] && pixel(10, 10) == [0, 0, 0xFF]
        });
        app.sender().send(100.0);
        // Stretched from what it was read at, the halves would blend over
        // the pixels about the middle.
        run_until("the drawing grown sharp", || {
            pixel(48, 50) == [0xFF, 0, 0] && pixel(51, 50) == [0, 0, 0xFF]
        });
    })
    .unwrap();
}

#[test]
fn a_picture_whose_file_changes_is_drawn_anew() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("shown.png");
    write_png(&path, 10, 10, |_| [0, 0xFF, 0, 0xFF]);
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| Pictured { path: path.clone() });
        let pixel = || compositor.screenshot().pixel(50, 50);
        run_until("the green picture", || pixel() == [0, 0xFF, 0]);
        let put = folder.path().join("put.png");
        write_png(&put, 10, 10, |_| [0xFF, 0, 0, 0xFF]);
        std::fs::rename(&put, &path).unwrap();
        run_until("the red picture put in its place", || {
            pixel() == [0xFF, 0, 0]
        });
        write_png(&path, 10, 10, |_| [0, 0, 0xFF, 0xFF]);
        run_until("the picture written over in blue", || {
            pixel() == [0, 0, 0xFF]
        });
    })
    .unwrap();
}

#[derive(Debug, Clone)]
enum Raising {
    Raise,
    Made(WlSurface),
}

struct Layered {
    raised: bool,
    made: Vec<WlSurface>,
}

impl Component for Layered {
    type Message = Raising;

    fn update(&mut self, raising: Raising) {
        match raising {
            Raising::Raise => self.raised = true,
            Raising::Made(surface) => self.made.push(surface),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Raising>> {
        let square = |key: &str, layer, color| {
            layer_of(
                key,
                LayerOptions {
                    layer,
                    anchor: Anchor::Top | Anchor::Left,
                    size: (100, 100),
                    namespace: "test".to_owned(),
                    ..LayerOptions::default()
                },
                empty().background(color),
            )
            .on_made(Raising::Made)
        };
        vec![
            square("red", Layer::Overlay, RED),
            square(
                "blue",
                if self.raised {
                    Layer::Overlay
                } else {
                    Layer::Top
                },
                BLUE,
            ),
        ]
    }
}

#[test]
fn a_layer_moved_to_another_goes_over_what_is_on_that_one_and_has_its_wayland_surface() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Layered {
            raised: false,
            made: Vec::new(),
        });
        let pixel = || compositor.screenshot().pixel(50, 50);
        run_until("red over blue", || pixel() == [0xFF, 0, 0]);
        let blue = app.wl_surface("blue").expect("blue's surface");
        assert!(app.wl_surface("green").is_none());
        app.sender().send(Raising::Raise);
        run_until("blue over red", || pixel() == [0, 0, 0xFF]);
        let made = app.with(|layered| layered.made.clone());
        assert_eq!(
            made.len(),
            2,
            "each told once, moved without being made again"
        );
        assert!(made.contains(&blue));
        let name = display.outputs()[0].name.clone();
        let output = display.output(&name).expect("the output");
        assert_eq!(display.output_name(&output), Some(name));
        assert!(display.seat().is_some());
    })
    .unwrap();
}

struct Imaged {
    image: Option<Image>,
}

impl Component for Imaged {
    type Message = Option<Image>;

    fn update(&mut self, image: Option<Image>) {
        self.image = image;
    }

    fn view(&self, _: &Context) -> Vec<Surface<Option<Image>>> {
        vec![layer(
            "imaged",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            overlay![
                empty().min_size(100.0, 100.0).background(WHITE),
                self.image.as_ref().map_or_else(empty, image),
            ],
        )]
    }
}

fn argb(width: u32, height: u32, pixel: impl Fn(u32) -> [u8; 4]) -> Vec<u8> {
    (0..height)
        .flat_map(|_| (0..width).map(&pixel))
        .flat_map(|[red, green, blue, alpha]| {
            u32::from_be_bytes([alpha, red, green, blue]).to_ne_bytes()
        })
        .collect()
}

#[test]
fn an_image_of_pixels_held_covers_its_place_until_let_go_of() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        // Red on the left, blue on the right, of a picture twice as
        // wide as its place: the middle of it shows.
        let halves = display
            .image_from_pixels(
                40,
                20,
                160,
                &argb(40, 20, |x| {
                    if x < 20 {
                        [0xFF, 0, 0, 0xFF]
                    } else {
                        [0, 0, 0xFF, 0xFF]
                    }
                }),
            )
            .expect("an image of pixels");
        assert_eq!(halves.size(), (40, 20));
        let app = Running::new(&display, |_| Imaged {
            image: Some(halves),
        });
        let pixel = |x, y| compositor.screenshot().pixel(x, y);
        run_until("the image", || {
            pixel(25, 50) == [0xFF, 0, 0] && pixel(75, 50) == [0, 0, 0xFF]
        });
        let green = display
            .image_from_pixels(2, 2, 8, &argb(2, 2, |_| [0, 0xFF, 0, 0xFF]))
            .expect("another image");
        app.sender().send(Some(green));
        run_until("the other image", || pixel(50, 50) == [0, 0xFF, 0]);
        app.sender().send(None);
        run_until("no image", || pixel(50, 50) == [0xFF; 3]);
    })
    .unwrap();
}

struct Outputted {
    picture: Option<Image>,
    copied: Vec<(&'static str, Result<Pixels, CopyError>)>,
}

#[derive(Clone)]
enum Picturing {
    Pictured(Image),
    Copied(&'static str, Result<Pixels, CopyError>),
}

impl Component for Outputted {
    type Message = Picturing;

    fn update(&mut self, message: Picturing) {
        match message {
            Picturing::Pictured(picture) => self.picture = Some(picture),
            Picturing::Copied(name, pixels) => self.copied.push((name, pixels)),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Picturing>> {
        let mut surfaces = vec![layer(
            "halves",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            row![
                empty().min_size(50.0, 50.0).background(RED),
                empty().min_size(50.0, 50.0).background(BLUE),
            ],
        )];
        let Some(picture) = &self.picture else {
            return surfaces;
        };
        let copying = |name: &'static str| !self.copied.iter().any(|(copied, _)| *copied == name);
        if copying("doubled") {
            surfaces.push(copy(
                "doubled",
                (10, 10),
                2.0,
                image_part(picture, (45.0, 20.0, 10.0, 10.0), 0),
                |pixels| Picturing::Copied("doubled", pixels),
            ));
        }
        if copying("blocks") {
            surfaces.push(copy(
                "blocks",
                (16, 16),
                1.0,
                image_part(picture, (42.0, 20.0, 16.0, 16.0), 16),
                |pixels| Picturing::Copied("blocks", pixels),
            ));
        }
        surfaces
    }
}

fn rgba(pixels: &Pixels, x: u32, y: u32) -> [u8; 4] {
    let at = (y * pixels.stride + x * 4) as usize;
    let [alpha, red, green, blue] =
        u32::from_ne_bytes(std::array::from_fn(|byte| pixels.bytes[at + byte])).to_be_bytes();
    [red, green, blue, alpha]
}

#[test]
fn an_output_pictured_is_drawn_in_parts_and_blocks_and_copied_into_pixels() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Outputted {
            picture: None,
            copied: Vec::new(),
        });
        let pixel = |x, y| compositor.screenshot().pixel(x, y);
        run_until("the halves", || {
            pixel(25, 25) == [0xFF, 0, 0] && pixel(75, 25) == [0, 0, 0xFF]
        });
        let output = display.outputs()[0].clone();
        let sender = app.sender();
        display.picture_output(&output.name, false, move |picture| {
            sender.send(Picturing::Pictured(
                picture.expect("a picture of the output"),
            ));
        });
        run_until("both copied", || app.with(|shown| shown.copied.len() == 2));
        app.with(|shown| {
            let picture = shown.picture.as_ref().unwrap();
            assert_eq!(
                picture.size(),
                (output.width.unsigned_abs(), output.height.unsigned_abs())
            );
            for (name, copied) in &shown.copied {
                let pixels = copied.as_ref().unwrap();
                if *name == "doubled" {
                    assert_eq!((pixels.width, pixels.height), (20, 20));
                    // Filtered across the line between them.
                    assert_eq!(rgba(pixels, 0, 0), [0xFF, 0, 0, 0xFF]);
                    assert_eq!(rgba(pixels, 8, 19), [0xFF, 0, 0, 0xFF]);
                    assert_eq!(rgba(pixels, 11, 0), [0, 0, 0xFF, 0xFF]);
                    assert_eq!(rgba(pixels, 19, 19), [0, 0, 0xFF, 0xFF]);
                } else {
                    assert_eq!((pixels.width, pixels.height), (16, 16));
                    for (x, y) in [(0, 0), (15, 0), (8, 8), (15, 15)] {
                        let [red, green, blue, alpha] = rgba(pixels, x, y);
                        assert!(
                            red.abs_diff(0x80) <= 2
                                && green == 0
                                && blue.abs_diff(0x80) <= 2
                                && alpha == 0xFF,
                            "{x},{y}: {:?}",
                            [red, green, blue, alpha]
                        );
                    }
                }
            }
        });
    })
    .unwrap();
}

#[test]
fn a_picture_read_ahead_shows_from_its_first_frame_for_as_long_as_it_is_kept() {
    let folder = tempfile::tempdir().unwrap();
    let red = folder.path().join("red.png");
    write_png(&red, 64, 64, |_| [0xFF, 0, 0, 0xFF]);
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let told = Rc::new(Cell::new(None));
        let ready = Rc::clone(&told);
        let _kept = display.read_picture(&red, move |read| ready.set(Some(read)));
        run_until("the picture read", || told.get().is_some());
        assert_eq!(told.get(), Some(true));
        assert_eq!(display.picture_size(&red), Some((64, 64)));
        let missing = Rc::new(Cell::new(None));
        let unread = Rc::clone(&missing);
        let _gone = display.read_picture(&folder.path().join("missing.png"), move |read| {
            unread.set(Some(read));
        });
        run_until("the missing picture tried", || missing.get().is_some());
        assert_eq!(missing.get(), Some(false));
        assert_eq!(
            display.picture_size(&folder.path().join("missing.png")),
            None
        );
        let app = Running::new(&display, |_| Pictured { path: red.clone() });
        let mut shot = None;
        run_until("the surface", || {
            shot = compositor
                .try_screenshot()
                .filter(|shot| shot.pixel(3, 3) == [0xFF; 3]);
            shot.is_some()
        });
        assert_eq!(shot.unwrap().pixel(50, 50), [0xFF, 0, 0]);
        // Shown no more, it is still read while it is held.
        let green = folder.path().join("green.png");
        write_png(&green, 8, 8, |_| [0, 0xFF, 0, 0xFF]);
        app.sender().send(green);
        run_until("the other picture", || {
            compositor.screenshot().pixel(50, 50) == [0, 0xFF, 0]
        });
        app.sender().send(red.clone());
        let mut seen = [0; 3];
        run_until("green gone", || {
            seen = compositor.screenshot().pixel(50, 50);
            seen != [0, 0xFF, 0]
        });
        assert_eq!(seen, [0xFF, 0, 0]);
    })
    .unwrap();
}

#[test]
fn a_picture_is_read_within_the_limit_and_from_files_alone() {
    let folder = tempfile::tempdir().unwrap();
    let wide = folder.path().join("wide.png");
    write_png(&wide, 200, 100, |_| [0xFF, 0, 0, 0xFF]);
    let pipe = folder.path().join("pipe.png");
    rustix::fs::mkfifoat(
        rustix::fs::CWD,
        &pipe,
        rustix::fs::Mode::from_raw_mode(0o600),
    )
    .unwrap();
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        display.limit_pictures(32);
        let mut kept = Vec::new();
        for (path, read) in [(&wide, true), (&pipe, false)] {
            let told = Rc::new(Cell::new(None));
            let ready = Rc::clone(&told);
            kept.push(display.read_picture(path, move |read| ready.set(Some(read))));
            run_until("the picture tried", || told.get().is_some());
            assert_eq!(told.get(), Some(read), "{}", path.display());
        }
        assert_eq!(display.picture_size(&wide), Some((32, 16)));
    })
    .unwrap();
}

/// Many file pictures requested together drain through the bounded decode
/// queue, evict oldest unshown entries past the LRU cap, and drop warm entries
/// when their backing file changes on disk.
#[test]
fn file_pictures_drain_bounded_queue_and_stay_warm_in_lru_after_drop() {
    let folder = tempfile::tempdir().unwrap();
    let paths: Vec<std::path::PathBuf> = (0..65)
        .map(|i| {
            let path = folder.path().join(format!("tile-{i}.png"));
            write_png(&path, 16, 16, |_| [0x40, 0x80, 0xC0, 0xFF]);
            path
        })
        .collect();
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let done = Rc::new(Cell::new(0_usize));
        let mut kept = Vec::new();
        for path in &paths {
            let bump = Rc::clone(&done);
            kept.push(display.read_picture(path, move |ok| {
                assert!(ok);
                bump.set(bump.get() + 1);
            }));
        }
        run_until("all queued pictures decoded", || done.get() == paths.len());
        drop(kept);

        assert_eq!(
            display.picture_size(&paths[0]),
            None,
            "oldest unshown picture past MAX_CACHED_PICTURES (64) must be evicted"
        );
        for path in &paths[1..] {
            assert_eq!(
                display.picture_size(path),
                Some((16, 16)),
                "recent unshown picture {} should remain warm in LRU cache",
                path.display()
            );
        }

        let updated = &paths[64];
        write_png(updated, 32, 16, |_| [0xC0, 0x40, 0x80, 0xFF]);
        run_until("changed unshown picture evicted from LRU", || {
            display.picture_size(updated).is_none()
        });
        let reloaded = Rc::new(Cell::new(false));
        let mark = Rc::clone(&reloaded);
        let _keep = display.read_picture(updated, move |ok| {
            assert!(ok);
            mark.set(true);
        });
        run_until("updated picture reloaded", || reloaded.get());
        assert_eq!(display.picture_size(updated), Some((32, 16)));
    })
    .unwrap();
}

struct Dark;

impl Component for Dark {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "dark",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty().min_size(40.0, 40.0).background(paint::CARD),
        )]
    }

    fn choices(&self, session: style::Choices) -> style::Choices {
        style::Choices {
            scheme: Scheme::Dark,
            ..session
        }
    }
}

#[test]
fn a_component_keeping_a_look_of_its_own_is_drawn_in_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| Dark);
        let dark = Style::new(style::Choices {
            scheme: Scheme::Dark,
            ..style::Choices::default()
        })
        .card
        .background;
        let expected = dark.map(|channel| (channel * 255.0).round() as u8);
        run_until("the dark card", || {
            let seen = compositor.screenshot().pixel(20, 20);
            seen.iter()
                .zip(&expected)
                .all(|(&seen, &expected)| seen.abs_diff(expected) <= 1)
        });
    })
    .unwrap();
}

#[derive(Default)]
struct Choices {
    picked: Vec<usize>,
}

impl Component for Choices {
    type Message = usize;

    fn update(&mut self, picked: usize) {
        self.picked.push(picked);
    }

    fn view(&self, _: &Context) -> Vec<Surface<usize>> {
        let choices = (0..3).map(|index| {
            empty()
                .min_size(50.0, 30.0)
                .background([0.0, 0.0, 1.0, 1.0])
                .margin(meridian_toolkit::Insets::all(3.0))
                .on_press(index)
        });
        let card = row![row(choices).margin(meridian_toolkit::Insets::all(4.0))]
            .background(GREEN)
            .box_shadow(BoxShadow {
                offset: Point { x: 0.0, y: 2.0 },
                blur: 6.0,
                spread: 0.0,
                color: [0.0, 0.0, 0.0, 0.25],
                inset: false,
            });
        vec![layer(
            "choices",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Bottom | Anchor::Left,
                margins: [0, 0, 20, 200],
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty()
                .min_size(80.0, 40.0)
                .background(RED)
                .popover(Side::Top, card),
        )]
    }
}

#[test]
fn a_choice_on_a_shadowed_card_is_pressed_where_it_is_drawn() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Choices::default());
        let height = compositor.outputs()[0].height;
        // The view's middle; the card centered over it, its choices 56
        // apart, the first 56 left of the middle.
        let (x, y) = (240, height - 40);
        let blue = |x, y| compositor.screenshot().pixel(x, y) == [0, 0, 0xFF];
        run_until("the choices", || {
            blue(x - 56, y - 40) && blue(x + 56, y - 40)
        });
        compositor.click(x - 56, y - 40);
        run_until("the first picked", || {
            !app.with(|choices| choices.picked.is_empty())
        });
        compositor.fake(Fake::Touchscreen(true));
        compositor.tap_touch(x - 56, y - 40);
        run_until("the first tapped", || {
            app.with(|choices| choices.picked.len() == 2)
        });
        assert_eq!(app.with(|choices| choices.picked.clone()), [0, 0]);
    })
    .unwrap();
}

#[test]
fn a_display_runs_until_the_compositor_is_gone() {
    let session = Session::start();
    let stream = session.compositor().connect();
    let (connected, heard_connected) = std::sync::mpsc::channel();
    let (ran, heard_ran) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut running = meridian_loop::Loop::new().unwrap();
        let display = Display::from_socket(stream).unwrap();
        connected.send(()).unwrap();
        display.run(&mut running);
        ran.send(()).unwrap();
    });
    heard_connected
        .recv_timeout(Duration::from_secs(10))
        .expect("connected");
    drop(session);
    heard_ran
        .recv_timeout(Duration::from_secs(10))
        .expect("run returned once the compositor was gone");
}

#[derive(Default)]
struct Keyed {
    told: Vec<String>,
}

impl Component for Keyed {
    type Message = String;

    fn update(&mut self, told: String) {
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<String>> {
        let button = |name: &str| {
            empty()
                .min_size(60.0, 40.0)
                .background(GREEN)
                .radius(8.0)
                .margin(meridian_toolkit::Insets::all(10.0))
                .on_press(name.to_owned())
        };
        vec![layer(
            "keyed",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::Exclusive,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            row![button("first"), button("second")].on_key(|keystroke| {
                (keystroke.pressed && !keystroke.text.is_empty())
                    .then(|| format!("typed {}", keystroke.text))
            }),
        )]
    }
}

#[derive(Default)]
struct Thrown {
    dragged: f32,
    pressed: bool,
}

#[derive(Clone)]
enum Throw {
    Dragged(f32),
    Pressed,
}

impl Component for Thrown {
    type Message = Throw;

    fn update(&mut self, throw: Throw) {
        match throw {
            Throw::Dragged(dx) => self.dragged = dx,
            Throw::Pressed => self.pressed = true,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Throw>> {
        let button = empty()
            .min_size(60.0, 40.0)
            .background(GREEN)
            .on_press(Throw::Pressed);
        vec![layer(
            "thrown",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            overlay![button.margin(meridian_toolkit::Insets::all(20.0))]
                .background(RED)
                .on_drag(|drag| Throw::Dragged(drag.dx)),
        )]
    }
}

#[test]
fn a_press_moving_off_a_button_drags_what_it_is_on() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Thrown::default());
        run_until("the button", || {
            compositor.screenshot().pixel(50, 40) == [0, 0xFF, 0]
        });
        compositor.drag((50, 40), (150, 40));
        run_until("the card dragged", || {
            app.with(|thrown| thrown.dragged > 50.0)
        });
        assert!(!app.with(|thrown| thrown.pressed), "the button pressed");
    })
    .unwrap();
}

#[derive(Default)]
struct Answering {
    answering: bool,
    typed: String,
}

#[derive(Clone)]
enum Answer {
    Asked,
    Typed(String),
}

impl Component for Answering {
    type Message = Answer;

    fn update(&mut self, answer: Answer) {
        match answer {
            Answer::Asked => self.answering = true,
            Answer::Typed(typed) => self.typed = typed,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Answer>> {
        let mut parts = vec![
            empty()
                .min_size(100.0, 40.0)
                .background(GREEN)
                .on_press(Answer::Asked),
        ];
        if self.answering {
            parts.push(
                entry(&self.typed)
                    .focus_on_show()
                    .on_input(Answer::Typed)
                    .into(),
            );
        }
        vec![layer(
            "answering",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::OnDemand,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            column(parts),
        )]
    }
}

#[test]
fn a_field_coming_onto_a_surface_shown_takes_the_focus_it_asks_for() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Answering::default());
        run_until("the button", || {
            compositor.screenshot().pixel(50, 20) == [0, 0xFF, 0]
        });
        compositor.click(50, 20);
        run_until("the field", || app.with(|answering| answering.answering));
        compositor.settle();
        compositor.type_text("hi");
        run_until("typed into it", || {
            app.with(|answering| answering.typed == "hi")
        });
    })
    .unwrap();
}

#[test]
fn tab_moves_the_focus_shown_round_the_buttons_and_return_presses_one() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Keyed::default());
        // Just outside the second button's top edge, where its focus ring sits.
        let (x, y) = (110, 9);
        run_until("the buttons", || {
            compositor.screenshot().pixel(x, y + 12) == [0, 0xFF, 0]
        });
        let before = compositor.screenshot().pixel(x, y);
        compositor.tap("Tab");
        compositor.tap("Tab");
        run_until("the focus ring on the second", || {
            compositor.screenshot().pixel(x, y) != before
        });
        compositor.tap("Return");
        compositor.tap("a");
        run_until("the second pressed, then a typed", || {
            app.with(|keyed| keyed.told.len() == 2)
        });
        assert_eq!(app.with(|keyed| keyed.told.clone()), ["second", "typed a"]);
    })
    .unwrap();
}

#[test]
fn caps_lock_turned_on_and_off_is_told() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let told = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let telling = std::rc::Rc::clone(&told);
        display.on_caps_lock(move |on| telling.borrow_mut().push(on));
        let _app = Running::new(&display, |_| Keyed::default());
        run_until("the buttons", || {
            compositor.screenshot().pixel(40, 30) == [0, 0xFF, 0]
        });
        assert!(!display.caps_lock());
        compositor.tap("Caps_Lock");
        run_until("Caps Lock on", || *told.borrow() == [true]);
        assert!(display.caps_lock());
        compositor.tap("Caps_Lock");
        run_until("Caps Lock off", || *told.borrow() == [true, false]);
        assert!(!display.caps_lock());
    })
    .unwrap();
}

#[test]
fn a_key_held_is_pressed_again_until_it_is_let_go_of() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Keyed::default());
        run_until("the buttons", || {
            compositor.screenshot().pixel(40, 30) == [0, 0xFF, 0]
        });
        compositor.key("b", KeyAction::Press);
        run_until("b pressed again", || {
            app.with(|keyed| keyed.told.len() >= 3)
        });
        compositor.key("b", KeyAction::Release);
        let held = Instant::now();
        run_until("a moment after", || {
            held.elapsed() > Duration::from_millis(300)
        });
        let told = app.with(|keyed| keyed.told.clone());
        run_until("a moment more", || {
            held.elapsed() > Duration::from_millis(600)
        });
        assert_eq!(app.with(|keyed| keyed.told.clone()), told, "it went on");
        assert!(told.iter().all(|told| told == "typed b"), "{told:?}");
    })
    .unwrap();
}

#[derive(Default)]
struct Typed {
    name: String,
    password: Secret,
    code: String,
    submitted: Vec<String>,
}

#[derive(Debug, Clone)]
enum Typing {
    Name(String),
    Password(Secret),
    Code(String),
    Submitted,
}

impl Component for Typed {
    type Message = Typing;

    fn update(&mut self, typing: Typing) {
        match typing {
            Typing::Name(name) => self.name = name,
            Typing::Password(password) => self.password = password,
            Typing::Code(code) => self.code = code,
            Typing::Submitted => self.submitted.push(self.name.clone()),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Typing>> {
        let field = |view: meridian_toolkit::View<Typing>| {
            view.min_size(200.0, 30.0)
                .background(WHITE)
                .margin(meridian_toolkit::Insets::all(10.0))
        };
        vec![layer(
            "typed",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::Exclusive,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            column![
                field(
                    entry(&self.name)
                        .autofocus()
                        .on_input(Typing::Name)
                        .on_submit(Typing::Submitted)
                        .into(),
                ),
                field(
                    password_entry(&self.password)
                        .on_password_input(Typing::Password)
                        .into()
                ),
                field(entry(&self.code).numeric().on_input(Typing::Code).into()),
            ]
            .background(BLUE),
        )]
    }
}

#[test]
fn keys_type_into_the_field_with_the_focus_and_enter_submits_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Typed::default());
        run_until("the fields", || {
            compositor.screenshot().pixel(100, 25) == [0xFF, 0xFF, 0xFF]
        });
        let empty = compositor.screenshot();
        compositor.type_text("hello");
        compositor.tap("BackSpace");
        compositor.tap("Return");
        run_until("hell submitted", || {
            app.with(|typed| typed.submitted == ["hell"])
        });
        let shot = compositor.screenshot();
        assert!(
            (10..110).any(|x| shot.pixel(x, 25) != empty.pixel(x, 25)),
            "the text drawn"
        );
        compositor.tap("Tab");
        compositor.type_text("sesame");
        run_until("the secret typed", || {
            app.with(|typed| typed.password.as_str() == "sesame")
        });
        assert_eq!(app.with(|typed| typed.name.clone()), "hell");
    })
    .unwrap();
}

#[test]
fn an_input_method_is_told_of_the_field_with_the_focus_and_composes_in_it() {
    let session = Session::start();
    let compositor = session.compositor();
    let method = InputMethod::new(compositor);
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Typed::default());
        let told = |purpose, surrounding: Option<(&str, u32, u32)>| {
            method.field().is_some_and(|field| {
                field.purpose == Some(purpose)
                    && field.surrounding
                        == surrounding.map(|(text, caret, anchor)| (text.to_owned(), caret, anchor))
            })
        };
        run_until("the name told", || {
            told(ContentPurpose::Normal, Some(("", 0, 0)))
        });
        method.type_text("hello");
        run_until("typed", || app.with(|typed| typed.name == "hello"));
        run_until("the text told", || {
            told(ContentPurpose::Normal, Some(("hello", 5, 5)))
        });
        method.compose("wo");
        method.delete(1, 0);
        run_until(
            "what was composed gone, a byte before the caret taken",
            || app.with(|typed| typed.name == "hell"),
        );
        compositor.tap("Tab");
        run_until("the secret told, and none of its text", || {
            told(ContentPurpose::Password, None)
        });
        method.type_text("sesame");
        run_until("the secret typed", || {
            app.with(|typed| typed.password.as_str() == "sesame")
        });
        assert_eq!(app.with(|typed| typed.name.clone()), "hell");
        compositor.tap("Tab");
        run_until("digits asked for", || {
            told(ContentPurpose::Digits, Some(("", 0, 0)))
        });
    })
    .unwrap();
}

#[test]
fn a_finger_on_the_field_with_the_focus_brings_the_keys_up() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    let _keys = Keys::open(compositor, 200, 0x30_A040);
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| Typed::default());
        run_until("the fields", || {
            compositor.screenshot().pixel(100, 25) == [0xFF, 0xFF, 0xFF]
        });
        let start = Instant::now();
        run_until("a while", || start.elapsed() > Duration::from_millis(200));
        assert!(
            !compositor.on_screen_keyboard(None),
            "not up for a field that took the focus by itself"
        );
        compositor.click(100, 25);
        let start = Instant::now();
        run_until("a while", || start.elapsed() > Duration::from_millis(200));
        assert!(
            !compositor.on_screen_keyboard(None),
            "not up for a field clicked"
        );
        compositor.tap_touch(100, 25);
        run_until("the keys up", || compositor.on_screen_keyboard(None));
    })
    .unwrap();
}

#[test]
fn the_clipboard_is_pasted_into_fields_and_copied_out_of_all_but_secrets() {
    let session = Session::start();
    let compositor = session.compositor();
    let copier = Copier::new(compositor);
    let paster = Paster::new(compositor);
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Typed::default());
        run_until("the fields", || {
            compositor.screenshot().pixel(100, 25) == [0xFF, 0xFF, 0xFF]
        });
        copier.copy("pasted\n");
        run_until("the copy offered", || paster.pasted() == ["pasted\n"]);
        compositor.chord(&["Control_L", "v"]);
        run_until("pasted, but for the line break", || {
            app.with(|typed| typed.name == "pasted")
        });
        compositor.chord(&["Control_L", "a"]);
        compositor.chord(&["Control_L", "c"]);
        run_until("copied", || paster.pasted() == ["pasted\n", "pasted"]);

        compositor.tap("Tab");
        compositor.type_text("pw");
        run_until("the secret typed", || {
            app.with(|typed| typed.password.as_str() == "pw")
        });
        compositor.chord(&["Control_L", "a"]);
        compositor.chord(&["Control_L", "c"]);
        compositor.chord(&["Control_L", "x"]);
        compositor.chord(&["Shift_L", "Tab"]);
        compositor.chord(&["Control_L", "a"]);
        compositor.chord(&["Control_L", "x"]);
        run_until("cut", || app.with(|typed| typed.name.is_empty()));
        run_until("the cut copied", || paster.pasted().len() == 3);
        assert_eq!(
            paster.pasted(),
            ["pasted\n", "pasted", "pasted"],
            "no secret"
        );
        assert_eq!(app.with(|typed| typed.password.clone()).as_str(), "pw");
    })
    .unwrap();
}

#[test]
fn a_continuous_paste_does_not_freeze_the_app_loop() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    struct StopOnDrop(Arc<AtomicBool>);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    let session = Session::start();
    let compositor = session.compositor();
    let copier = Copier::new(compositor);
    let stop = Arc::new(AtomicBool::new(false));
    let _stop = StopOnDrop(Arc::clone(&stop));
    let chunk = "a".repeat(4096);
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Typed::default());
        run_until("the fields", || {
            compositor.screenshot().pixel(100, 25) == [0xFF, 0xFF, 0xFF]
        });
        copier.copy_streaming(&chunk, Arc::clone(&stop));
        run_until("the text offered", || display.has_clipboard_text());
        compositor.chord(&["Control_L", "v"]);
        wait_until("the streaming paste began", || {
            crate::looping::step();
            !copier.read().is_empty()
        });

        // While the writer keeps feeding bytes without pause, the app loop
        // must still turn and handle input promptly.
        compositor.type_text("hi");
        wait_until("input handled during continuous paste", || {
            crate::looping::step();
            app.with(|typed| typed.name == "hi")
        });

        stop.store(true, Ordering::Relaxed);
        run_until("the pasted text arrived after writer closed", || {
            app.with(|typed| typed.name.contains("aaaa"))
        });
    })
    .unwrap();
}

struct Cutting {
    display: Display,
}

impl Component for Cutting {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.display
            .copy_files(vec!["file:///tmp/cut%20%D0%9A".to_owned()], true);
    }

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "cutting",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (100, 40),
                keyboard: KeyboardInteractivity::Exclusive,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty().background(GREEN).on_press(()),
        )]
    }
}

#[test]
fn files_put_on_the_clipboard_are_told_lost_as_another_program_copies() {
    let session = Session::start();
    let compositor = session.compositor();
    let copier = Copier::new(compositor);
    let paster = Paster::new(compositor);
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let lost = Rc::new(Cell::new(0));
        let counting = Rc::clone(&lost);
        display.on_clipboard_files_lost(move || counting.set(counting.get() + 1));
        let _app = Running::new(&display, |_| Cutting {
            display: display.clone(),
        });
        run_until("the square", || {
            compositor.screenshot().pixel(50, 20) == [0, 0xFF, 0]
        });
        compositor.click(50, 20);
        run_until("the file offered", || paster.pasted().len() == 1);
        assert_eq!(paster.pasted(), ["/tmp/cut К"], "as text, by its path");
        assert_eq!(lost.get(), 0, "still on it");
        copier.copy("other");
        run_until("told lost", || lost.get() == 1);
    })
    .unwrap();
}

/// A green square holding the keyboard, so that it hears the clipboard.
struct Focused;

impl Component for Focused {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "focused",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (100, 40),
                keyboard: KeyboardInteractivity::Exclusive,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty().background(GREEN),
        )]
    }
}

#[test]
fn a_picture_copied_is_read_as_png_where_it_is_offered_as_one() {
    let session = Session::start();
    let compositor = session.compositor();
    let copier = Copier::new(compositor);
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| Focused);
        run_until("the square", || {
            compositor.screenshot().pixel(50, 20) == [0, 0xFF, 0]
        });
        copier.copy_as("pixels", &["image/jpeg", "image/png"]);
        run_until("the picture offered", || display.has_clipboard_image());
        let read = Rc::new(Cell::new(None));
        let reading = Rc::clone(&read);
        display.read_clipboard_image(move |image| reading.set(Some(image)));
        run_until("the picture read", || {
            let image = read.take();
            let done = image.is_some();
            read.set(image);
            done
        });
        assert_eq!(
            read.take().flatten(),
            Some(ClipboardImage {
                mime: "image/png".to_owned(),
                bytes: b"pixels".to_vec(),
            })
        );
    })
    .unwrap();
}

struct StopStreamOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for StopStreamOnDrop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

#[test]
fn overlapping_clipboard_read_completes_superseded_callback_with_none() {
    use std::cell::RefCell;

    let session = Session::start();
    let compositor = session.compositor();
    let copier = Copier::new(compositor);
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).expect("session display");
        let _app = Running::new(&display, |_| Focused);
        run_until("the square", || {
            compositor.screenshot().pixel(50, 20) == [0, 0xFF, 0]
        });
        copier.copy_unended("hanging");
        run_until("the text offered", || display.has_clipboard_text());

        let first = Rc::new(RefCell::new(None));
        let first_done = Rc::clone(&first);
        display.read_clipboard_text(move |text| *first_done.borrow_mut() = Some(text));
        run_until("the first read began", || {
            copier.read().iter().any(|text| text == "hanging")
        });

        copier.copy("second-value");
        compositor.settle();
        display.roundtrip();
        assert!(
            first.borrow().is_none(),
            "first read must still be pending before the second read supersedes it"
        );

        let second = Rc::new(RefCell::new(None));
        let second_done = Rc::clone(&second);
        display.read_clipboard_text(move |text| *second_done.borrow_mut() = Some(text));
        assert_eq!(
            first.borrow_mut().take(),
            Some(None),
            "superseded clipboard read must invoke its callback with None"
        );

        run_until("the second read completed", || second.borrow().is_some());
        assert_eq!(
            second.borrow_mut().take().flatten().as_deref(),
            Some("second-value")
        );
    })
    .expect("thread loop");
}

#[test]
fn oversized_streaming_clipboard_read_aborts_with_none() {
    use std::{
        cell::RefCell,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    let session = Session::start();
    let compositor = session.compositor();
    let copier = Copier::new(compositor);
    let stop = Arc::new(AtomicBool::new(false));
    let _stop = StopStreamOnDrop(Arc::clone(&stop));
    let chunk = "a".repeat(64 * 1024);
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).expect("session display");
        let _app = Running::new(&display, |_| Focused);
        run_until("the square", || {
            compositor.screenshot().pixel(50, 20) == [0, 0xFF, 0]
        });
        copier.copy_streaming(&chunk, Arc::clone(&stop));
        run_until("the text offered", || display.has_clipboard_text());

        let result = Rc::new(RefCell::new(None));
        let done = Rc::clone(&result);
        display.read_clipboard_text(move |text| *done.borrow_mut() = Some(text));

        let deadline = Instant::now() + Duration::from_secs(2);
        while result.borrow().is_none() && Instant::now() < deadline {
            crate::looping::turn();
        }
        stop.store(true, Ordering::Relaxed);
        assert_eq!(
            result.borrow_mut().take(),
            Some(None),
            "oversized clipboard stream must abort and invoke callback with None"
        );
    })
    .expect("thread loop");
}

#[test]
fn a_press_puts_the_caret_where_it_lands_and_the_pointer_selects() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Typed::default());
        run_until("the fields", || {
            compositor.screenshot().pixel(100, 25) == [0xFF, 0xFF, 0xFF]
        });
        compositor.type_text("one two");
        run_until("typed", || app.with(|typed| typed.name == "one two"));
        // Before the field's text, then dragged past its end.
        compositor.drag((10, 25), (150, 25));
        compositor.type_text("x");
        run_until("all of it typed over", || {
            app.with(|typed| typed.name == "x")
        });
    })
    .unwrap();
}

struct Over;

impl Component for Over {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "over",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (100, 40),
                namespace: "over".to_owned(),
                passive: true,
                ..LayerOptions::default()
            },
            empty().background(GREEN).on_press(()),
        )]
    }
}

#[test]
fn a_passive_layer_lets_presses_through_to_what_is_under_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let counter = Running::new(&display, |_| Counter { presses: 0 });
        run_until("the counter shown", || {
            compositor.screenshot().pixel(3, 3) == [0xFF, 0, 0]
        });
        let _over = Running::new(&display, |_| Over);
        run_until("the square over it", || {
            compositor.screenshot().pixel(3, 3) == [0, 0xFF, 0]
        });
        compositor.click(50, 20);
        run_until("the counter pressed", || {
            counter.with(|counter| counter.presses) == 1
        });
    })
    .unwrap();
}

#[derive(Default)]
struct Halves {
    presses: u32,
}

impl Component for Halves {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.presses += 1;
    }

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "halves",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (100, 40),
                namespace: "halves".to_owned(),
                passive: true,
                ..LayerOptions::default()
            },
            row![
                empty().min_size(50.0, 40.0).background(GREEN).on_press(()),
                empty()
                    .min_size(50.0, 40.0)
                    .background(GREEN)
                    .input_region()
                    .on_press(()),
            ],
        )]
    }
}

#[test]
fn a_passive_layer_takes_the_pointer_over_its_solid_views_alone() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let counter = Running::new(&display, |_| Counter { presses: 0 });
        run_until("the counter shown", || {
            compositor.screenshot().pixel(3, 3) == [0xFF, 0, 0]
        });
        let halves = Running::new(&display, |_| Halves::default());
        run_until("the squares over it", || {
            compositor.screenshot().pixel(3, 3) == [0, 0xFF, 0]
        });
        compositor.click(75, 20);
        run_until("the solid square pressed", || {
            halves.with(|halves| halves.presses) == 1
        });
        compositor.click(25, 20);
        run_until("the counter pressed", || {
            counter.with(|counter| counter.presses) == 1
        });
        assert_eq!(halves.with(|halves| halves.presses), 1);
    })
    .unwrap();
}

#[derive(Debug, Clone, PartialEq)]
enum Button {
    First,
    Secondary(f32, f32),
}

#[derive(Default)]
struct Buttons {
    told: Vec<Button>,
}

impl Component for Buttons {
    type Message = Button;

    fn update(&mut self, button: Button) {
        self.told.push(button);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Button>> {
        vec![layer(
            "buttons",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (100, 40),
                namespace: "buttons".to_owned(),
                ..LayerOptions::default()
            },
            row![
                empty()
                    .min_size(50.0, 40.0)
                    .background(GREEN)
                    .on_press(Button::First),
                empty()
                    .min_size(50.0, 40.0)
                    .background(GREEN)
                    .on_secondary_press(Button::Secondary),
            ],
        )]
    }
}

#[test]
fn the_secondary_button_tells_where_it_went_down() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let buttons = Running::new(&display, |_| Buttons::default());
        run_until("the squares", || {
            compositor.screenshot().pixel(3, 3) == [0, 0xFF, 0]
        });
        compositor.right_click(25, 20);
        compositor.click(75, 20);
        compositor.right_click(70, 10);
        run_until("pressed with the secondary button", || {
            buttons.with(|buttons| buttons.told.len()) == 1
        });
        compositor.click(25, 20);
        run_until("pressed", || {
            buttons.with(|buttons| buttons.told.len()) == 2
        });
        assert_eq!(
            buttons.with(|buttons| buttons.told.clone()),
            [Button::Secondary(70.0, 10.0), Button::First]
        );
    })
    .unwrap();
}

#[derive(Debug, Clone)]
enum Unfold {
    Shown,
    Again,
}

#[derive(Default)]
struct Unfolding {
    shown: u32,
    again: u32,
}

impl Component for Unfolding {
    type Message = Unfold;

    fn update(&mut self, message: Unfold) {
        match message {
            Unfold::Shown => self.shown += 1,
            Unfold::Again => self.again += 1,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Unfold>> {
        let width = if self.shown > 0 { 100.0 } else { 50.0 };
        vec![
            layer(
                ("unfolding", self.again > 1),
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: Anchor::Top | Anchor::Left,
                    size: (100, 40),
                    namespace: "unfolding".to_owned(),
                    ..LayerOptions::default()
                },
                overlay![
                    empty()
                        .min_size(width, 40.0)
                        .background(GREEN)
                        .align(Align::Start, Align::Fill)
                ]
                .background(RED),
            )
            .on_shown(Unfold::Shown),
        ]
    }
}

#[test]
fn a_surface_tells_once_that_it_was_first_drawn() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Unfolding::default());
        run_until("drawn, then as wide", || {
            compositor.screenshot().pixel(75, 20) == [0, 0xFF, 0]
        });
        app.sender().send(Unfold::Again);
        run_until("described again", || {
            app.with(|unfolding| unfolding.again) == 1
        });
        compositor.settle();
        assert_eq!(app.with(|unfolding| unfolding.shown), 1);
        // Another surface in its place tells it too.
        app.sender().send(Unfold::Again);
        run_until("the other one drawn", || {
            app.with(|unfolding| unfolding.shown) == 2
        });
    })
    .unwrap();
}

struct Coming {
    up: bool,
    fades_in: bool,
    gone: u32,
}

#[derive(Debug, Clone)]
enum Comes {
    Up(bool),
    Gone,
}

impl Component for Coming {
    type Message = Comes;

    fn update(&mut self, message: Comes) {
        match message {
            Comes::Up(up) => self.up = up,
            Comes::Gone => self.gone += 1,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Comes>> {
        if !self.up {
            return Vec::new();
        }
        let shown = layer(
            "coming",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (100, 100),
                keyboard: KeyboardInteractivity::Exclusive,
                namespace: "coming".to_owned(),
                ..LayerOptions::default()
            },
            empty().background(RED),
        )
        .on_gone(Comes::Gone);
        vec![if self.fades_in {
            shown.fading(Spring::SWIFT)
        } else {
            shown.fading_out(Spring::SWIFT)
        }]
    }
}

#[test]
fn a_fading_surface_fades_in_and_once_taken_away_lets_go_and_fades_out() {
    let session = Session::builder().animated(0.25).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        // Red has no green, which the screen under it has.
        let green = || compositor.screenshot().pixel(50, 50)[1];
        let bare = green();
        let between = |seen: &[u8]| {
            seen.iter()
                .any(|&green| green > 0x10 && green < bare.saturating_sub(0x10))
        };
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Coming {
            up: true,
            fades_in: true,
            gone: 0,
        });
        let mut seen = Vec::new();
        run_until("faded in", || {
            seen.push(green());
            seen.last() == Some(&0)
        });
        assert!(between(&seen), "in at once from {bare}: {seen:?}");
        let layer = || {
            compositor
                .layers()
                .into_iter()
                .find(|layer| layer.namespace == "coming")
        };
        assert_eq!(
            layer().map(|layer| layer.keyboard).as_deref(),
            Some("exclusive")
        );
        app.sender().send(Comes::Up(false));
        run_until("the keyboard let go of", || {
            layer().is_some_and(|layer| layer.keyboard == "none")
        });
        assert_eq!(app.with(|coming| coming.gone), 0, "told gone while fading");
        seen.clear();
        run_until("faded out and gone", || {
            seen.push(green());
            layer().is_none()
        });
        assert!(between(&seen), "gone at once to {bare}: {seen:?}");
        run_until("told it is gone", || app.with(|coming| coming.gone) == 1);
    })
    .unwrap();
}

struct Kept {
    up: bool,
    gone: u32,
}

impl Component for Kept {
    type Message = Comes;

    fn update(&mut self, message: Comes) {
        match message {
            Comes::Up(up) => self.up = up,
            Comes::Gone => self.gone += 1,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Comes>> {
        vec![
            layer(
                "kept",
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: Anchor::Top | Anchor::Left,
                    size: (100, 100),
                    keyboard: KeyboardInteractivity::Exclusive,
                    namespace: "kept".to_owned(),
                    ..LayerOptions::default()
                },
                empty().background(RED),
            )
            .fading(Spring::SWIFT)
            .hidden(!self.up)
            .on_gone(Comes::Gone),
        ]
    }
}

#[test]
fn a_hidden_surface_is_kept_showing_nothing_and_fades_each_time_it_shows_and_hides() {
    let session = Session::builder().animated(0.25).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let green = || compositor.screenshot().pixel(50, 50)[1];
        let bare = green();
        let between = |seen: &[u8]| {
            seen.iter()
                .any(|&green| green > 0x10 && green < bare.saturating_sub(0x10))
        };
        let layer = || {
            compositor
                .layers()
                .into_iter()
                .find(|layer| layer.namespace == "kept")
        };
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Kept { up: false, gone: 0 });
        run_until("made", || layer().is_some());
        compositor.settle();
        assert_eq!(green(), bare, "shown while hidden");
        assert_eq!(layer().map(|layer| layer.keyboard).as_deref(), Some("none"));
        for time in 1..=2 {
            app.sender().send(Comes::Up(true));
            let mut seen = Vec::new();
            run_until("faded in", || {
                seen.push(green());
                seen.last() == Some(&0)
            });
            assert!(between(&seen), "in at once from {bare}: {seen:?}");
            assert_eq!(
                layer().map(|layer| layer.keyboard).as_deref(),
                Some("exclusive")
            );
            app.sender().send(Comes::Up(false));
            seen.clear();
            run_until("faded out", || {
                seen.push(green());
                seen.last() == Some(&bare)
            });
            assert!(between(&seen), "gone at once to {bare}: {seen:?}");
            run_until("told it is gone", || app.with(|kept| kept.gone) == time);
            assert_eq!(layer().map(|layer| layer.keyboard).as_deref(), Some("none"));
        }
    })
    .unwrap();
}

fn brought_back_as_it_fades(fades_in: bool) -> (Vec<u8>, u8, u32) {
    let session = Session::builder().animated(0.25).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let green = || compositor.screenshot().pixel(50, 50)[1];
        let bare = green();
        let display = Display::from_socket(compositor.connect()).expect("connected");
        let app = Running::new(&display, |_| Coming {
            up: true,
            fades_in,
            gone: 0,
        });
        run_until("shown", || green() == 0);
        app.sender().send(Comes::Up(false));
        run_until("fading", || green() > 0x10);
        app.sender().send(Comes::Up(true));
        let mut seen = Vec::new();
        run_until("back", || {
            seen.push(green());
            seen.last() == Some(&0)
        });
        compositor.settle();
        let layers = compositor
            .layers()
            .into_iter()
            .filter(|layer| layer.namespace == "coming")
            .count();
        assert_eq!(layers, 1, "one square");
        (seen, bare, app.with(|coming| coming.gone))
    })
    .expect("run on its own loop")
}

#[test]
fn a_surface_fading_in_comes_back_from_where_its_fade_out_got_to() {
    let (seen, bare, gone) = brought_back_as_it_fades(true);
    assert!(
        seen.iter().all(|&green| green < bare.saturating_sub(0x10)),
        "gone again from {bare}: {seen:?}"
    );
    assert!(seen.len() > 1, "back at once: {seen:?}");
    assert_eq!(gone, 0);
}

#[test]
fn a_surface_there_at_once_is_there_at_once_again_in_place_of_its_fading_self() {
    let (seen, _, gone) = brought_back_as_it_fades(false);
    assert!(seen.len() <= 2, "faded back: {seen:?}");
    assert_eq!(gone, 1, "the fading one told gone");
}

#[test]
fn a_surface_fading_out_only_is_there_at_once_and_fades_as_it_goes() {
    let session = Session::builder().animated(0.25).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let green = || compositor.screenshot().pixel(50, 50)[1];
        let bare = green();
        let between = |seen: &[u8]| {
            seen.iter()
                .any(|&green| green > 0x10 && green < bare.saturating_sub(0x10))
        };
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Coming {
            up: true,
            fades_in: false,
            gone: 0,
        });
        let mut seen = Vec::new();
        run_until("shown", || {
            seen.push(green());
            seen.last() == Some(&0)
        });
        assert!(!between(&seen), "faded in from {bare}: {seen:?}");
        let layer = || {
            compositor
                .layers()
                .into_iter()
                .find(|layer| layer.namespace == "coming")
        };
        app.sender().send(Comes::Up(false));
        seen.clear();
        run_until("faded out and gone", || {
            seen.push(green());
            layer().is_none()
        });
        assert!(between(&seen), "gone at once to {bare}: {seen:?}");
    })
    .unwrap();
}

#[derive(Debug, Clone)]
enum Onward {
    First(String),
    Second(String),
    Entered,
}

#[derive(Default)]
struct Fields {
    sender: Option<Sender<Onward>>,
    first: String,
    second: String,
    entered: u32,
    opens: bool,
}

impl Component for Fields {
    type Message = Onward;

    fn update(&mut self, onward: Onward) {
        match onward {
            Onward::First(text) => self.first = text,
            Onward::Second(text) => self.second = text,
            Onward::Entered => {
                self.entered += 1;
                if let Some(sender) = &self.sender {
                    sender.focus("second");
                }
            }
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Onward>> {
        vec![layer(
            "fields",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::Exclusive,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            column(
                [entry(&self.first)
                    .autofocus()
                    .on_input(Onward::First)
                    .on_submit(Onward::Entered)
                    .min_size(200.0, 30.0)]
                .into_iter()
                .chain((!self.opens || self.entered > 0).then(|| {
                    entry(&self.second)
                        .focus_on_show()
                        .on_input(Onward::Second)
                        .min_size(200.0, 30.0)
                        .key("second")
                })),
            )
            .background(WHITE)
            .foreground([0.0, 0.0, 0.0, 1.0]),
        )]
    }
}

#[test]
fn keys_after_one_that_moves_the_focus_go_where_it_went() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |sender| Fields {
            sender: Some(sender),
            ..Fields::default()
        });
        run_until("the fields", || {
            compositor.screenshot().pixel(100, 25) == [0xFF, 0xFF, 0xFF]
        });
        compositor.settle();
        // Sent at once, before the component hears the first.
        compositor.type_text("ab");
        compositor.tap("Return");
        compositor.type_text("cd");
        run_until("both typed", || app.with(|fields| fields.second == "cd"));
        assert_eq!(app.with(|fields| fields.first.clone()), "ab");
    })
    .unwrap();
}

#[test]
fn keys_typed_after_the_focus_moved_go_there_before_it_is_shown_moved() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |sender| Fields {
            sender: Some(sender),
            ..Fields::default()
        });
        run_until("the fields", || {
            compositor.screenshot().pixel(100, 25) == [0xFF, 0xFF, 0xFF]
        });
        compositor.settle();
        // Away, surfaces draw once a second: what Enter changed is not
        // drawn by when the next keys come.
        compositor.fake(Fake::Away(true));
        compositor.type_text("ab");
        compositor.tap("Return");
        run_until("Enter heard", || app.with(|fields| fields.entered == 1));
        compositor.type_text("cd");
        run_until("both typed", || app.with(|fields| fields.second == "cd"));
        assert_eq!(app.with(|fields| fields.first.clone()), "ab");
        compositor.fake(Fake::Away(false));
    })
    .unwrap();
}

#[test]
fn keys_typed_into_a_field_not_drawn_yet_wait_for_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Fields {
            opens: true,
            ..Fields::default()
        });
        run_until("the field", || {
            compositor.screenshot().pixel(100, 15) == [0xFF, 0xFF, 0xFF]
        });
        compositor.settle();
        // Away, the field Enter opens is not drawn by when the next
        // keys come.
        compositor.fake(Fake::Away(true));
        compositor.type_text("ab");
        compositor.tap("Return");
        run_until("Enter heard", || app.with(|fields| fields.entered == 1));
        compositor.type_text("cd");
        run_until("both typed", || app.with(|fields| fields.second == "cd"));
        assert_eq!(app.with(|fields| fields.first.clone()), "ab");
        compositor.fake(Fake::Away(false));
    })
    .unwrap();
}

#[derive(Default)]
struct Carriers {
    told: Vec<String>,
}

impl Component for Carriers {
    type Message = String;

    fn update(&mut self, told: String) {
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<String>> {
        let at = |key: &str, left: i32, view| {
            layer(
                key.to_owned(),
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: Anchor::Top | Anchor::Left,
                    size: (100, 100),
                    margins: [0, 0, 0, left],
                    namespace: "test".to_owned(),
                    ..LayerOptions::default()
                },
                view,
            )
        };
        vec![
            at(
                "from",
                0,
                empty()
                    .background(RED)
                    .draggable("org.example.App", |lifting| {
                        // Held by the point a fifth as far in as where the
                        // view was taken.
                        let (x, y) = lifting.from;
                        empty()
                            .min_size(20.0, 20.0)
                            .background(if lifting.taken { GREEN } else { WHITE })
                            .drag_hotspot(x / 5.0, y / 5.0)
                    })
                    .discard_on_cancel()
                    .on_drag(|drag| format!("{:?} {} {}", drag.phase, drag.dx, drag.dy)),
            ),
            at(
                "onto",
                200,
                empty()
                    .background(BLUE)
                    .on_drop(|carry| {
                        let own = matches!(carry.carried, DragData::Text(Some(text)) if text == "org.example.App");
                        Some(format!("{:?} {} {} {own}", carry.phase, carry.x, carry.y))
                    }),
            ),
            at("refusing", 400, empty().background(YELLOW).on_drop(|_| None)),
        ]
    }
}

#[derive(Default)]
struct InternalCarriers {
    told: Vec<String>,
}

fn test_layer<M: 'static>(key: &str, left: i32, view: meridian_toolkit::View<M>) -> Surface<M> {
    layer(
        key.to_owned(),
        LayerOptions {
            layer: Layer::Overlay,
            anchor: Anchor::Top | Anchor::Left,
            size: (100, 100),
            margins: [0, 0, 0, left],
            namespace: "test".to_owned(),
            ..LayerOptions::default()
        },
        view,
    )
}

impl Component for InternalCarriers {
    type Message = String;

    fn update(&mut self, told: String) {
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<String>> {
        vec![
            test_layer(
                "from",
                0,
                empty()
                    .background(RED)
                    .draggable_internal("place:home", |_| {
                        empty().min_size(20.0, 20.0).background(WHITE)
                    }),
            ),
            test_layer(
                "onto",
                200,
                empty()
                    .background(BLUE)
                    .on_drop(|carry| Some(format!("{:?} {:?}", carry.phase, carry.carried))),
            ),
        ]
    }
}

#[derive(Default)]
struct AnyTaker {
    told: Vec<String>,
}

impl Component for AnyTaker {
    type Message = String;

    fn update(&mut self, told: String) {
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<String>> {
        vec![test_layer(
            "elsewhere",
            400,
            empty()
                .background(YELLOW)
                .on_drop(|carry| Some(format!("{:?}", carry.phase))),
        )]
    }
}

#[test]
fn text_carried_internally_goes_to_the_program_s_own_views_alone() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let elsewhere = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| InternalCarriers::default());
        let other = Running::new(&elsewhere, |_| AnyTaker::default());
        let told = || app.with(|carriers| carriers.told.clone());
        let taken = || other.with(|taker| taker.told.clone());
        run_until("shown", || {
            let shot = compositor.screenshot();
            shot.pixel(50, 50) == [0xFF, 0, 0]
                && shot.pixel(450, 50) == [0xFF, 0xFF, 0]
                && shot.pixel(250, 50) == [0, 0, 0xFF]
        });

        compositor.press(50, 50);
        compositor.move_pointer(70, 50);
        run_until("its icon shown", || {
            compositor.screenshot().pixel(70, 50) == [0xFF; 3]
        });
        compositor.move_pointer(450, 50);
        run_until("its icon over the other program's view", || {
            compositor.screenshot().pixel(450, 50) == [0xFF; 3]
        });
        let over = std::time::Instant::now();
        run_until("a while there", || {
            over.elapsed() > std::time::Duration::from_millis(300)
        });
        compositor.move_pointer(240, 60);
        run_until("over its own view on another surface", || {
            !told().is_empty()
        });
        compositor.release();
        run_until("dropped there", || told().len() >= 2);
        assert_eq!(
            told().last().map(String::as_str),
            Some("Dropped(Internal(\"place:home\")) Internal(\"place:home\")")
        );
        assert_eq!(taken(), Vec::<String>::new(), "the other program");
    })
    .unwrap();
}

struct Detaching {
    sender: Sender<String>,
    detaches: bool,
    window: bool,
    told: Vec<String>,
}

impl Detaching {
    fn new(sender: Sender<String>, detaches: bool) -> Self {
        Self {
            sender,
            detaches,
            window: false,
            told: Vec::new(),
        }
    }
}

impl Component for Detaching {
    type Message = String;

    fn update(&mut self, told: String) {
        if told == "detached" {
            self.window = true;
            self.sender.carry_window("off");
        }
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<String>> {
        let dragged = empty()
            .background(RED)
            .draggable_internal("held", |_| empty().min_size(20.0, 20.0).background(WHITE))
            .on_drag(|drag| format!("{:?}", drag.phase));
        let dragged = if self.detaches {
            dragged.detaches("detached".to_owned())
        } else {
            dragged
        };
        let mut surfaces = vec![layer(
            "from",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::Exclusive,
                size: (100, 100),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            dragged,
        )];
        if self.window {
            let options = WindowOptions {
                title: "Off".to_owned(),
                app_id: "org.example.Off".to_owned(),
                size: (200, 150),
                ..WindowOptions::default()
            };
            surfaces.push(window("off", options, empty().background(GREEN)));
        }
        surfaces
    }
}

#[test]
fn escape_cancels_a_drag_which_then_went_nowhere() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |sender| Detaching::new(sender, false));
        let told = || app.with(|detaching| detaching.told.clone());
        run_until("shown", || {
            compositor.screenshot().pixel(50, 50) == [0xFF, 0, 0]
        });
        compositor.press(50, 50);
        compositor.move_pointer(70, 50);
        compositor.move_pointer(300, 200);
        run_until("its icon off the layer", || {
            compositor.screenshot().pixel(300, 200) == [0xFF; 3]
        });
        compositor.tap("Escape");
        run_until("told it went nowhere", || {
            told().last().map(String::as_str) == Some("Refused")
        });
        compositor.release();
        assert!(
            !told()
                .iter()
                .any(|told| told == "Ended" || told == "detached"),
            "{:?}",
            told()
        );
    })
    .unwrap();
}

#[test]
fn a_drag_carried_off_the_program_takes_a_window_along_where_it_is_let_go_of() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |sender| Detaching::new(sender, true));
        let told = || app.with(|detaching| detaching.told.clone());
        run_until("shown", || {
            compositor.screenshot().pixel(50, 50) == [0xFF, 0, 0]
        });
        compositor.press(50, 50);
        compositor.move_pointer(70, 50);
        compositor.move_pointer(300, 200);
        let mut off = None;
        run_until("the window detached", || {
            off = compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == "org.example.Off");
            off.is_some()
        });
        let off = off.unwrap();
        assert_eq!(told().iter().filter(|told| *told == "detached").count(), 1);
        // Held where the drag took the view.
        for (x, y) in [(400, 260), (500, 300)] {
            compositor.move_pointer(x, y);
            run_until("the window following", || {
                let at = compositor.window(off.id);
                (at.x, at.y) == (x - 50, y - 50)
            });
        }
        compositor.release();
        run_until("ended", || {
            told().last().map(String::as_str) == Some("Ended")
        });
        let at = compositor.window(off.id);
        assert_eq!((at.x, at.y), (450, 250), "where it was let go of");
        assert_eq!(told().iter().filter(|told| *told == "detached").count(), 1);
    })
    .unwrap();
}

#[test]
fn a_view_carries_its_text_under_its_icon_to_a_view_taking_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Carriers::default());
        let told = || app.with(|carriers| carriers.told.clone());
        run_until("shown", || {
            compositor.screenshot().pixel(450, 50) == [0xFF, 0xFF, 0]
        });

        compositor.press(50, 50);
        compositor.move_pointer(70, 50);
        run_until("taken up", || told() == ["Began 20 0"]);
        compositor.move_pointer(150, 150);
        run_until("its icon under the pointer, over nothing taking it", || {
            let shot = compositor.screenshot();
            shot.pixel(141, 141) == [0xFF; 3]
                && shot.pixel(158, 158) == [0xFF; 3]
                && shot.pixel(138, 150) != [0xFF; 3]
        });
        compositor.move_pointer(230, 40);
        run_until("over the view taking it", || told().len() == 2);
        run_until("its icon saying it is taken", || {
            compositor.screenshot().pixel(230, 40) == [0, 0xFF, 0]
        });
        compositor.move_pointer(240, 60);
        run_until("on over it", || told().len() == 3);
        compositor.release();
        run_until("dropped there, then ended", || told().len() == 5);
        assert_eq!(
            told()[1..],
            [
                "Over 30 40 true",
                "Over 40 60 true",
                "Dropped(Text(\"org.example.App\")) 40 60 true",
                "Ended 20 0",
            ]
        );
        run_until("its icon gone", || {
            compositor.screenshot().pixel(240, 60) == [0, 0, 0xFF]
        });

        compositor.press(25, 50);
        compositor.move_pointer(25, 80);
        run_until("taken up again", || told().len() == 6);
        compositor.move_pointer(230, 50);
        run_until("over the view taking it again", || told().len() == 7);
        compositor.move_pointer(450, 50);
        run_until("off it", || told().len() == 8);
        run_until("its icon saying nothing takes it", || {
            compositor.screenshot().pixel(450, 50) == [0xFF; 3]
        });
        assert_eq!(
            compositor.screenshot().pixel(463, 50),
            [0xFF; 3],
            "held a quarter of the way across"
        );
        compositor.release();
        run_until("ended where nothing took it", || told().len() == 9);
        assert_eq!(
            told()[5..],
            [
                "Began 0 30",
                "Over 30 50 true",
                "Left 30 50 true",
                "Ended 0 30"
            ]
        );
    })
    .unwrap();
}

#[derive(Default)]
struct FileCarriers {
    told: Vec<String>,
}

impl Component for FileCarriers {
    type Message = String;

    fn update(&mut self, told: String) {
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<String>> {
        let at = |key: &str, left: i32, view| {
            layer(
                key.to_owned(),
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: Anchor::Top | Anchor::Left,
                    size: (100, 100),
                    margins: [0, 0, 0, left],
                    namespace: "test".to_owned(),
                    ..LayerOptions::default()
                },
                view,
            )
        };
        let files = vec!["file:///a".to_owned(), "file:///b%20c".to_owned()];
        vec![
            at(
                "from",
                0,
                empty()
                    .background(RED)
                    .draggable_files(files, |_| empty().min_size(20.0, 20.0).background(WHITE)),
            ),
            at(
                "onto",
                200,
                empty()
                    .background(BLUE)
                    .on_drop(|carry| Some(format!("{:?} {:?}", carry.carried, carry.phase))),
            ),
            at(
                "asking",
                400,
                empty()
                    .background(YELLOW)
                    .drop_action(DropAction::Ask)
                    .on_drop(|carry| Some(format!("{:?} {:?}", carry.phase, carry.action))),
            ),
        ]
    }
}

#[test]
fn a_view_carries_files_to_a_view_taking_them() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| FileCarriers::default());
        let told = || app.with(|carriers| carriers.told.clone());
        run_until("shown", || {
            compositor.screenshot().pixel(250, 50) == [0, 0, 0xFF]
        });
        compositor.press(50, 50);
        compositor.move_pointer(70, 50);
        compositor.move_pointer(230, 40);
        run_until("over the view taking them", || !told().is_empty());
        compositor.release();
        run_until("dropped there", || {
            told().last().is_some_and(|last| last.contains("Dropped"))
        });
        assert_eq!(told()[0], "Files Over");
        assert_eq!(
            told().last().unwrap(),
            "Files Dropped(Files([\"file:///a\", \"file:///b%20c\"]))"
        );
    })
    .unwrap();
}

#[test]
fn files_dropped_on_a_view_that_asks_are_dropped_to_be_asked_about() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| FileCarriers::default());
        let told = || app.with(|carriers| carriers.told.clone());
        run_until("shown", || {
            compositor.screenshot().pixel(450, 50) == [0xFF, 0xFF, 0]
        });
        compositor.press(50, 50);
        compositor.move_pointer(70, 50);
        compositor.move_pointer(430, 40);
        run_until("over the view asking", || !told().is_empty());
        compositor.release();
        run_until("dropped there", || {
            told().last().is_some_and(|last| last.contains("Dropped"))
        });
        assert!(told().last().unwrap().ends_with(" Ask"), "{:?}", told());
    })
    .unwrap();
}

struct Keeper;

impl Component for Keeper {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "keeper",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (200, 200),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            empty()
                .background(RED)
                .draggable("org.example.App", |lifting| {
                    empty().min_size(20.0, 20.0).background(if lifting.taken {
                        GREEN
                    } else {
                        WHITE
                    })
                })
                .on_drop(|_| Some(())),
        )]
    }
}

#[test]
fn a_drag_begun_over_a_view_taking_it_is_taken_from_its_first_picture() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| Keeper);
        run_until("shown", || {
            compositor.screenshot().pixel(100, 100) == [0xFF, 0, 0]
        });
        compositor.press(50, 50);
        compositor.move_pointer(100, 100);
        let mut taken = false;
        run_until("its icon saying it is taken", || {
            let pixel = compositor.screenshot().pixel(100, 100);
            assert_ne!(pixel, [0xFF; 3], "its icon said nothing took it");
            taken = pixel == [0, 0xFF, 0];
            taken
        });
        compositor.release();
    })
    .unwrap();
}

struct Zooming {
    up: bool,
}

impl Component for Zooming {
    type Message = bool;

    fn update(&mut self, up: bool) {
        self.up = up;
    }

    fn view(&self, _: &Context) -> Vec<Surface<bool>> {
        if !self.up {
            return Vec::new();
        }
        vec![
            layer(
                "zooming",
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: Anchor::Top | Anchor::Left,
                    size: (100, 100),
                    margins: [100, 0, 0, 100],
                    namespace: "zooming".to_owned(),
                    ..LayerOptions::default()
                },
                empty().background(RED),
            )
            .zooming(Spring::SMOOTH, 0.5),
        ]
    }
}

#[test]
fn a_zooming_surface_comes_from_its_zoom_and_goes_back_to_it() {
    let session = Session::builder().animated(0.25).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        // Red has no green, which the screen under it has. By the
        // square's edge, only the whole square is drawn.
        let green = || {
            let shot = compositor.screenshot();
            (shot.pixel(150, 150)[1], shot.pixel(105, 150)[1])
        };
        let (bare, _) = green();
        let smaller = |seen: &[(u8, u8)]| {
            seen.iter()
                .any(|&(middle, edge)| middle < bare.saturating_sub(0x10) && edge == bare)
        };
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Zooming { up: true });
        let mut seen = Vec::new();
        run_until("zoomed in", || {
            seen.push(green());
            seen.last() == Some(&(0, 0))
        });
        assert!(smaller(&seen), "never smaller coming: {seen:?}");
        app.sender().send(false);
        seen.clear();
        let layer = || {
            compositor
                .layers()
                .into_iter()
                .any(|layer| layer.namespace == "zooming")
        };
        run_until("zoomed out and gone", || {
            seen.push(green());
            !layer()
        });
        assert!(smaller(&seen), "never smaller going: {seen:?}");
    })
    .unwrap();
}

struct Paging {
    page: usize,
    turned: Vec<usize>,
}

impl Component for Paging {
    type Message = usize;

    fn update(&mut self, page: usize) {
        self.page = page;
        self.turned.push(page);
    }

    fn view(&self, _: &Context) -> Vec<Surface<usize>> {
        vec![layer(
            "paging",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (200, 100),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            carousel(
                Axis::Across,
                [RED, GREEN, BLUE].map(|color| empty().background(color)),
            )
            .page(self.page)
            .on_page_changed(|page| page),
        )]
    }
}

#[test]
fn pages_show_the_one_asked_for_and_turn_under_a_finger() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Paging {
            page: 1,
            turned: Vec::new(),
        });
        let shows = |color: [u8; 3]| {
            let shot = compositor.screenshot();
            shot.pixel(5, 50) == color && shot.pixel(195, 50) == color
        };
        run_until("the page asked for, at once", || shows([0, 0xFF, 0]));
        app.sender().send(2);
        run_until("turned to the next", || shows([0, 0, 0xFF]));
        compositor.touch_drag(&[((40, 50), (160, 50))], false);
        run_until("turned back by a finger", || shows([0, 0xFF, 0]));
        assert_eq!(app.with(|paging| paging.turned.clone()), [2, 1]);
    })
    .unwrap();
}

const AS_OPENER: &str = "MERIDIAN_TOOLKIT_OPENER";

#[test]
fn opener() {
    let Some(uri) = std::env::var_os(AS_OPENER) else {
        return;
    };
    crate::looping::on_loop(|| {
        let display = Display::connect().expect("a display");
        let opened = display.open_uri(&uri.to_string_lossy());
        crate::looping::block_on(opened).expect("the link opened");
    })
    .unwrap();
}

#[test]
fn a_link_opens_in_its_app_handed_a_token_from_the_compositor() {
    let session = Session::start();
    let told = session.directory().join("token");
    let applications = session.directory().join("data/applications");
    std::fs::create_dir_all(&applications).unwrap();
    std::fs::write(
        applications.join("org.example.Opener.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=Opener\n\
             Exec=sh -c 'printenv XDG_ACTIVATION_TOKEN > {}' %u\n\
             MimeType=x-scheme-handler/x-meridian-test;\n",
            told.display()
        ),
    )
    .unwrap();
    let mut opener = session.command(std::env::current_exe().expect("the test binary"));
    opener.env(AS_OPENER, "x-meridian-test:link").args([
        "--exact",
        "app::opener",
        "--nocapture",
        "--test-threads",
        "1",
    ]);
    let mut opening = session.client(opener);
    assert!(opening.wait().success(), "{:?}", opening.heard());
    wait_until("the app started", || {
        std::fs::read_to_string(&told).is_ok_and(|token| !token.trim().is_empty())
    });
}

const AS_ASYNC_OPENER: &str = "MERIDIAN_TOOLKIT_ASYNC_OPENER";

#[test]
fn async_opener() {
    struct Ping {
        clicked: bool,
    }
    impl Component for Ping {
        type Message = bool;
        fn update(&mut self, clicked: bool) {
            self.clicked = clicked;
        }
        fn view(&self, _: &Context) -> Vec<Surface<bool>> {
            let color = if self.clicked { GREEN } else { RED };
            let body = empty().background(color).on_press(true);
            vec![layer(
                "async-opener",
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: Anchor::Top | Anchor::Left,
                    size: (200, 200),
                    namespace: "test".to_owned(),
                    ..LayerOptions::default()
                },
                body,
            )]
        }
    }
    let Some(uri) = std::env::var_os(AS_ASYNC_OPENER) else {
        return;
    };
    crate::looping::on_loop(|| {
        let display = Display::connect().expect("a display");
        let _app = Running::new(&display, |_| Ping { clicked: false });
        let opened = display.open_uri(&uri.to_string_lossy());
        let done = std::rc::Rc::new(std::cell::Cell::new(false));
        let finished = std::rc::Rc::clone(&done);
        meridian_loop::spawn(async move {
            opened.await.expect("the link opened");
            finished.set(true);
        });
        run_until("link finished", || done.get());
    })
    .unwrap();
}

#[test]
fn open_uri_finds_the_opener_off_the_ui_thread() {
    use std::io::Write as _;

    struct PipeCleanup(std::path::PathBuf, bool);
    impl Drop for PipeCleanup {
        fn drop(&mut self) {
            if !self.1 {
                let _ = rustix::fs::open(
                    &self.0,
                    rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::NONBLOCK,
                    rustix::fs::Mode::empty(),
                );
            }
        }
    }

    let session = Session::start();
    let told = session.directory().join("opened");
    let applications = session.directory().join("data/applications");
    std::fs::create_dir_all(&applications).unwrap();
    let pipe = applications.join("blocked.desktop");
    let status = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .expect("mkfifo runs");
    assert!(status.success(), "mkfifo failed");
    let mut cleanup = PipeCleanup(pipe.clone(), false);

    let mut command = session.command(std::env::current_exe().expect("the test binary"));
    command.env(AS_ASYNC_OPENER, "x-meridian-test:link").args([
        "--exact",
        "app::async_opener",
        "--nocapture",
        "--test-threads",
        "1",
    ]);
    let mut client = session.client(command);
    let compositor = session.compositor();
    wait_until("red layer shown while pipe blocks", || {
        compositor.screenshot().pixel(100, 100) == [0xFF, 0, 0]
    });
    compositor.click(100, 100);
    wait_until("app answers click while pipe blocks", || {
        compositor.screenshot().pixel(100, 100) == [0, 0xFF, 0]
    });

    let mut writer = std::fs::OpenOptions::new()
        .write(true)
        .open(&pipe)
        .expect("pipe opens for writing");
    writer
        .write_all(
            format!(
                "[Desktop Entry]\nType=Application\nName=PipedOpener\n\
                 Exec=sh -c 'echo ok > {}' %u\n\
                 MimeType=x-scheme-handler/x-meridian-test;\n",
                told.display()
            )
            .as_bytes(),
        )
        .expect("write desktop entry");
    drop(writer);
    cleanup.1 = true;

    assert!(client.wait().success(), "{:?}", client.heard());
    wait_until("the app started", || {
        std::fs::read_to_string(&told).is_ok_and(|text| text.trim() == "ok")
    });
}

#[derive(Clone)]
enum Asked {
    Close,
    State(WindowState),
}

struct Windowed {
    open: bool,
    states: Vec<WindowState>,
}

impl Component for Windowed {
    type Message = Asked;

    fn update(&mut self, asked: Asked) {
        match asked {
            Asked::Close => self.open = false,
            Asked::State(state) => self.states.push(state),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Asked>> {
        if !self.open {
            return Vec::new();
        }
        let title_bar = overlay![
            empty().background(RED).window_handle(),
            empty()
                .min_size(40.0, 40.0)
                .background(BLUE)
                .on_press_window(WindowControl::Maximize)
                .align(Align::End, Align::Start),
        ]
        .min_size(0.0, 40.0);
        let options = WindowOptions {
            title: "Kit".to_owned(),
            app_id: "org.example.Kit".to_owned(),
            size: (400, 300),
            min_size: (200, 0),
            ..WindowOptions::default()
        };
        vec![
            window(
                "main",
                options,
                column![title_bar, empty().background(GREEN).min_size(0.0, 60.0)],
            )
            .on_close(Asked::Close)
            .on_window_state(Asked::State),
        ]
    }
}

#[test]
fn a_window_moves_by_its_title_bar_grows_by_its_button_and_closes_when_asked() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Windowed {
            open: true,
            states: Vec::new(),
        });
        let mut id = None;
        run_until("the window", || {
            id = compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == "org.example.Kit")
                .map(|window| window.id);
            id.is_some()
        });
        let id = id.unwrap();
        let shown = compositor.window(id);
        assert_eq!(
            (shown.title.as_str(), shown.width, shown.height),
            ("Kit", 400, 300)
        );
        compositor.move_window(id, 100, 100);
        run_until("drawn", || {
            let at = compositor.window(id);
            at.x == 100 && compositor.screenshot().pixel(150, 110) == [0xFF, 0, 0]
        });
        run_until("told it is active", || {
            app.with(|windowed| windowed.states.last().is_some_and(|state| state.active))
        });

        compositor.press(150, 110);
        display.roundtrip();
        run_until("pressed", || true);
        compositor.move_pointer(170, 115);
        display.roundtrip();
        run_until("dragging", || true);
        compositor.move_pointer(250, 160);
        compositor.release();
        run_until("moved by its title bar", || {
            let at = compositor.window(id);
            (at.x, at.y) == (200, 150)
        });

        let at = compositor.window(id);
        compositor.click(at.x + 380, at.y + 20);
        run_until("as large as it goes", || {
            compositor.window(id).maximized
                && app.with(|windowed| windowed.states.last().is_some_and(|state| state.maximized))
        });
        compositor.click(compositor.window(id).x + 50, compositor.window(id).y + 20);
        compositor.click(compositor.window(id).x + 50, compositor.window(id).y + 20);
        run_until("back by a double click", || {
            !compositor.window(id).maximized
        });

        compositor.close(id);
        run_until("closed when asked", || {
            compositor.windows().iter().all(|window| window.id != id)
        });
        assert!(!app.with(|windowed| windowed.open));
    })
    .unwrap();
}

#[derive(Default)]
struct Backdrop {
    presses: usize,
}

impl Component for Backdrop {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.presses += 1;
    }

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        let options = WindowOptions {
            title: "Backdrop".to_owned(),
            app_id: "org.example.Backdrop".to_owned(),
            size: (400, 300),
            ..WindowOptions::default()
        };
        let lines = (0..30).map(|at| label(format!("Line {at}")));
        vec![window(
            "main",
            options,
            column![
                empty().min_size(0.0, 40.0).background(BLUE).on_press(()),
                entry("Some text").min_size(0.0, 40.0),
                scroll(Axis::Down, column(lines)).min_size(0.0, 100.0),
            ],
        )]
    }
}

#[test]
fn a_window_moves_by_what_takes_no_presses_and_not_by_controls_or_text() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Backdrop::default());
        let mut id = None;
        run_until("the window", || {
            id = compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == "org.example.Backdrop")
                .map(|window| window.id);
            id.is_some()
        });
        let id = id.unwrap();
        compositor.move_window(id, 100, 100);
        run_until("drawn there", || {
            compositor.window(id).x == 100
                && compositor.screenshot().pixel(150, 110) == [0, 0, 0xFF]
        });
        // Dragged by 60 across and 40 down from a point in the window.
        let drag = |x: i32, y: i32| {
            let at = compositor.window(id);
            compositor.press(at.x + x, at.y + y);
            display.roundtrip();
            run_until("pressed", || true);
            compositor.move_pointer(at.x + x + 20, at.y + y + 10);
            display.roundtrip();
            run_until("dragging", || true);
            compositor.move_pointer(at.x + x + 60, at.y + y + 40);
            compositor.release();
            display.roundtrip();
            compositor.settle();
            run_until("let go", || true);
        };
        let place = || {
            let at = compositor.window(id);
            (at.x, at.y)
        };

        drag(200, 250);
        run_until("moved by its empty room", || place() == (160, 140));
        drag(200, 160);
        run_until("moved by its list", || place() == (220, 180));
        drag(200, 20);
        drag(200, 60);
        assert_eq!(place(), (220, 180), "a control or text moved it");
        assert_eq!(app.with(|backdrop| backdrop.presses), 0);

        compositor.click(place().0 + 200, place().1 + 250);
        compositor.click(place().0 + 200, place().1 + 250);
        compositor.settle();
        assert!(
            !compositor.window(id).maximized,
            "a double click maximized it"
        );
    })
    .unwrap();
}

struct Rounded;

impl Component for Rounded {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        let options = WindowOptions {
            title: "Round".to_owned(),
            size: (300, 200),
            corners: 40,
            ..WindowOptions::default()
        };
        vec![window(
            "main",
            options,
            overlay![empty().background(RED), empty().background(GREEN)],
        )]
    }
}

#[test]
fn a_window_is_as_round_as_it_says() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| Rounded);
        let mut id = None;
        run_until("the window", || {
            id = compositor
                .windows()
                .into_iter()
                .find(|window| window.title == "Round")
                .map(|window| window.id);
            id.is_some()
        });
        let id = id.unwrap();
        compositor.move_window(id, 100, 100);
        run_until("drawn", || {
            compositor.screenshot().pixel(200, 200) == [0, 0xFF, 0]
        });
        let shot = compositor.screenshot();
        // Inside a corner rounded at Meridian's 15, outside one at 40.
        assert_ne!(shot.pixel(105, 105), [0, 0xFF, 0]);
        assert_eq!(shot.pixel(160, 102), [0, 0xFF, 0]);
        // The green and the red under it are cut as one: along the
        // corner's edge, green fades into what is behind the window, no
        // red between.
        let behind = shot.pixel(60, 60)[0];
        for x in 100..140 {
            for y in 100..140 {
                let [red, ..] = shot.pixel(x, y);
                assert!(red <= behind.saturating_add(2), "red at {x}, {y}: {red}");
            }
        }
        // Halfway down, past where a continuous corner of 40 bends into
        // the sides.
        assert_eq!(shot.pixel(100, 200), [0, 0xFF, 0]);
        assert_eq!(shot.pixel(399, 200), [0, 0xFF, 0]);
    })
    .unwrap();
}

#[derive(Default)]
struct Plateless {
    told: Vec<f32>,
}

impl Component for Plateless {
    type Message = f32;

    fn update(&mut self, light: f32) {
        self.told.push(light);
    }

    fn view(&self, _: &Context) -> Vec<Surface<f32>> {
        vec![
            layer(
                "plateless",
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: Anchor::Top | Anchor::Left,
                    namespace: "test".to_owned(),
                    ..LayerOptions::default()
                },
                empty().min_size(100.0, 40.0),
            )
            .on_behind(|light| light),
        ]
    }
}

#[test]
fn a_layer_is_told_how_light_what_is_behind_it_is() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Plateless::default());
        run_until("told what is behind", || {
            app.with(|plateless| !plateless.told.is_empty())
        });
        let light = app.with(|plateless| plateless.told[0]);
        assert!((0.0..=1.0).contains(&light), "{light}");
    })
    .unwrap();
}

#[derive(Default)]
struct Tinted {
    told: Vec<Option<[f32; 4]>>,
}

impl Component for Tinted {
    type Message = Option<[f32; 4]>;

    fn update(&mut self, tint: Option<[f32; 4]>) {
        self.told.push(tint);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Self::Message>> {
        vec![
            layer(
                "tinted",
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: Anchor::Top | Anchor::Left,
                    namespace: "test".to_owned(),
                    ..LayerOptions::default()
                },
                empty().min_size(100.0, 40.0),
            )
            .on_tint(20, |tint| tint),
        ]
    }
}

#[test]
fn a_layer_is_told_the_colour_of_the_window_below_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Tinted::default());
        run_until("told no window is below", || {
            app.with(|tinted| tinted.told.last() == Some(&None))
        });
        let _window = meridian_testing::Window::open(compositor, "below");
        let below = compositor.wait_window("below");
        compositor.move_window(below.id, 0, 50);
        run_until("told the window's colour", || {
            app.with(|tinted| matches!(tinted.told.last(), Some(Some(_))))
        });
        let tint = app.with(|tinted| tinted.told.last().copied().flatten().unwrap());
        let shown = compositor
            .screenshot()
            .pixel(below.width / 2, 50 + below.height / 2);
        for (told, shown) in tint.iter().zip(shown) {
            assert!(
                (told * 255.0 - f32::from(shown)).abs() <= 1.0,
                "{tint:?} told, {shown:?} shown"
            );
        }
        assert!((tint[3] - 1.0).abs() < f32::EPSILON);
    })
    .unwrap();
}

struct Sample {
    app_id: &'static str,
}

impl Component for Sample {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        let options = WindowOptions {
            title: "Sample".to_owned(),
            app_id: self.app_id.to_owned(),
            size: (240, 160),
            ..WindowOptions::default()
        };
        let content = column![
            label("Drawn the same").font(Font::HEADING),
            row![
                icon("window-close-symbolic", 16.0),
                empty().background(BLUE).radius(8.0).min_size(80.0, 60.0),
            ]
            .spacing(12.0),
        ]
        .spacing(12.0)
        .margin(meridian_toolkit::Insets::all(24.0))
        .background(WHITE);
        vec![window("main", options, content)]
    }
}

fn assert_drawn_alike(
    compositor: &Compositor,
    plain: WindowId,
    boxed: WindowId,
    (width, height): (i32, i32),
) {
    let inset = 16;
    let (width, height) = (width - 2 * inset, height - 2 * inset);
    let differing = |shot: &meridian_testing::Image| {
        let plain_at = compositor.window(plain);
        let boxed_at = compositor.window(boxed);
        (inset..inset + height)
            .flat_map(|y| (inset..inset + width).map(move |x| (x, y)))
            .map(|(x, y)| {
                let a = shot.pixel(plain_at.x + x, plain_at.y + y);
                let b = shot.pixel(boxed_at.x + x, boxed_at.y + y);
                ((x, y), a, b)
            })
            .filter(|(_, a, b)| a.iter().zip(b).any(|(a, b)| a.abs_diff(*b) > 2))
            .collect::<Vec<_>>()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut left = differing(&compositor.screenshot());
    while !left.is_empty() && Instant::now() < deadline {
        crate::looping::turn();
        left = differing(&compositor.screenshot());
    }
    assert!(
        left.is_empty(),
        "{} pixels differ, as (x, y), drawn by Meridian, drawn by the app: {:?}",
        left.len(),
        &left[..left.len().min(12)]
    );
}

#[test]
fn a_sandboxed_app_draws_its_window_itself_as_meridian_draws_it() {
    let session = Session::start();
    let compositor = session.compositor();
    let directory = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::new(compositor.connect(), &directory.path().join("boxed.sock"));
    crate::looping::on_loop(|| {
        let plain = Display::from_socket(compositor.connect()).unwrap();
        let boxed = Display::from_socket(sandbox.connect()).unwrap();
        let _plain = Running::new(&plain, |_| Sample {
            app_id: "org.example.Plain",
        });
        let _boxed = Running::new(&boxed, |_| Sample {
            app_id: "org.example.Boxed",
        });
        let find = |app_id: &str| {
            compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == app_id)
                .map(|window| window.id)
        };
        let mut ids = None;
        run_until("both windows", || {
            ids = find("org.example.Plain").zip(find("org.example.Boxed"));
            ids.is_some()
        });
        let (plain_id, boxed_id) = ids.unwrap();
        compositor.move_window(plain_id, 40, 60);
        compositor.move_window(boxed_id, 340, 60);
        run_until("both drawn", || {
            let shot = compositor.screenshot();
            let drawn = |id| {
                let at = compositor.window(id);
                shot.pixel(at.x + 90, at.y + 90) == [0, 0, 0xFF]
            };
            drawn(plain_id) && drawn(boxed_id)
        });
        assert_drawn_alike(compositor, plain_id, boxed_id, (240, 160));
    })
    .unwrap();
}

#[test]
fn a_sandboxed_app_resized_draws_each_size_as_meridian_draws_it() {
    let session = Session::start();
    let compositor = session.compositor();
    let directory = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::new(compositor.connect(), &directory.path().join("boxed.sock"));
    crate::looping::on_loop(|| {
        let plain = Display::from_socket(compositor.connect()).unwrap();
        let boxed = Display::from_socket(sandbox.connect()).unwrap();
        let _plain = Running::new(&plain, |_| Sample {
            app_id: "org.example.Plain",
        });
        let _boxed = Running::new(&boxed, |_| Sample {
            app_id: "org.example.Boxed",
        });
        let find = |app_id: &str| {
            compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == app_id)
                .map(|window| window.id)
        };
        let mut ids = None;
        run_until("both windows", || {
            ids = find("org.example.Plain").zip(find("org.example.Boxed"));
            ids.is_some()
        });
        let (plain_id, boxed_id) = ids.unwrap();
        compositor.move_window(plain_id, 40, 60);
        compositor.move_window(boxed_id, 440, 60);
        run_until("both drawn", || {
            let shot = compositor.screenshot();
            let drawn = |id| {
                let at = compositor.window(id);
                shot.pixel(at.x + 90, at.y + 90) == [0, 0, 0xFF]
            };
            drawn(plain_id) && drawn(boxed_id)
        });
        // Smaller, then larger than at first, then smaller again: each
        // size is drawn into buffers that held another.
        for size in [(200, 140), (360, 240), (220, 150)] {
            compositor.resize_window(plain_id, size.0, size.1);
            compositor.resize_window(boxed_id, size.0, size.1);
            run_until("both resized", || {
                let sized = |id| {
                    let at = compositor.window(id);
                    (at.width, at.height) == size
                };
                sized(plain_id) && sized(boxed_id)
            });
            assert_drawn_alike(compositor, plain_id, boxed_id, size);
        }
    })
    .unwrap();
}

struct GlassPane;

impl Component for GlassPane {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        let options = WindowOptions {
            title: "Glass".to_owned(),
            app_id: "org.example.Glass".to_owned(),
            size: (240, 160),
            ..WindowOptions::default()
        };
        let content = empty().glass(Glass {
            frost: 4,
            contrast: meridian_toolkit::canvas::Contrast::Light,
            opacity: 1.0,
            fade: 0.0,
        });
        vec![window("main", options, content)]
    }
}

#[derive(Default)]
struct Spinning {
    told: bool,
}

impl Component for Spinning {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.told = true;
    }

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        let options = WindowOptions {
            title: "Spinning".to_owned(),
            app_id: "org.example.Spinning".to_owned(),
            size: (240, 160),
            ..WindowOptions::default()
        };
        let content = row![
            empty()
                .min_size(100.0, 100.0)
                .background(if self.told { BLUE } else { RED }),
            spinner(),
        ]
        .background(WHITE);
        vec![window("main", options, content)]
    }
}

#[test]
fn a_window_drawing_itself_shows_what_changes_while_a_spinner_turns() {
    let session = Session::start();
    let compositor = session.compositor();
    let directory = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::new(compositor.connect(), &directory.path().join("boxed.sock"));
    crate::looping::on_loop(|| {
        let boxed = Display::from_socket(sandbox.connect()).unwrap();
        let app = Running::new(&boxed, |_| Spinning::default());
        let mut id = None;
        run_until("the window", || {
            id = compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == sandbox::APP_ID)
                .map(|window| window.id);
            id.is_some()
        });
        let id = id.unwrap();
        let block = || {
            let at = compositor.window(id);
            compositor.screenshot().pixel(at.x + 50, at.y + 50)
        };
        run_until("red", || block() == [0xFF, 0, 0]);
        // The spinner draws a frame of its own each refresh, and what
        // the block was told is drawn in one of them.
        app.sender().send(());
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut pixel = block();
        while pixel != [0, 0, 0xFF] && Instant::now() < deadline {
            crate::looping::turn();
            pixel = block();
        }
        assert_eq!(pixel, [0, 0, 0xFF], "blue while the spinner turns");
    })
    .unwrap();
}

#[test]
fn a_sandboxed_app_veils_the_blur_meridian_draws_behind_its_glass() {
    let session = Session::start();
    let compositor = session.compositor();
    let directory = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::new(compositor.connect(), &directory.path().join("boxed.sock"));
    crate::looping::on_loop(|| {
        let boxed = Display::from_socket(sandbox.connect()).unwrap();
        let _app = Running::new(&boxed, |_| GlassPane);
        let mut id = None;
        run_until("the window", || {
            id = compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == sandbox::APP_ID)
                .map(|window| window.id);
            id.is_some()
        });
        let id = id.unwrap();
        compositor.move_window(id, 300, 200);
        // The session's backdrop is #d0d0d0: veiled white at 0.6 it
        // comes out at 236; the opaque base where nothing blurs is the
        // card's fill, near white, and glass with no veil 208.
        let veiled = |pixel: [u8; 3]| pixel.iter().all(|&channel| (228..=244).contains(&channel));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut pixel = [0; 3];
        while !veiled(pixel) && Instant::now() < deadline {
            crate::looping::turn();
            let at = compositor.window(id);
            pixel = compositor.screenshot().pixel(at.x + 120, at.y + 80);
        }
        assert!(veiled(pixel), "{pixel:?}");
    })
    .unwrap();
}

struct GlassOverHalves;

impl Component for GlassOverHalves {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        let options = WindowOptions {
            title: "Halves".to_owned(),
            app_id: "org.example.Halves".to_owned(),
            size: (240, 160),
            ..WindowOptions::default()
        };
        let pane = empty()
            .min_size(120.0, 60.0)
            .max_width(120.0)
            .max_height(60.0)
            .align(Align::Center, Align::Center)
            .glass(Glass {
                frost: 3,
                contrast: meridian_toolkit::canvas::Contrast::None,
                opacity: 1.0,
                fade: 0.0,
            });
        let content = overlay![
            row![
                empty().background(RED).expand(),
                empty().background(BLUE).expand(),
            ],
            pane,
        ];
        vec![window("main", options, content)]
    }
}

#[test]
fn glass_blurs_what_the_window_draws_under_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| GlassOverHalves);
        let mut id = None;
        run_until("the window", || {
            id = compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == "org.example.Halves")
                .map(|window| window.id);
            id.is_some()
        });
        let id = id.unwrap();
        compositor.move_window(id, 300, 200);
        // Either side of where the halves meet, under the glass, both
        // colors show; outside it each half stays as it is.
        let mixed = |[red, _, blue]: [u8; 3]| red > 0x30 && blue > 0x30;
        let mut shown = None;
        run_until("the halves blurred together", || {
            let at = compositor.window(id);
            let shot = compositor.screenshot();
            let pixels = [
                shot.pixel(at.x + 116, at.y + 80),
                shot.pixel(at.x + 124, at.y + 80),
                shot.pixel(at.x + 116, at.y + 20),
                shot.pixel(at.x + 124, at.y + 20),
            ];
            shown = Some(pixels);
            mixed(pixels[0]) && mixed(pixels[1])
        });
        let [.., left, right] = shown.unwrap();
        assert_eq!((left, right), ([0xFF, 0, 0], [0, 0, 0xFF]));
    })
    .unwrap();
}

#[test]
fn a_window_pictured_alone_shows_what_it_draws_under_its_glass_blurred() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| GlassOverHalves);
        let mut id = None;
        run_until("the window", || {
            id = compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == "org.example.Halves")
                .map(|window| window.id);
            id.is_some()
        });
        let id = id.unwrap();
        let mixed = |[red, _, blue]: [u8; 3]| red > 0x30 && blue > 0x30;
        run_until("the halves blurred together on screen", || {
            let at = compositor.window(id);
            mixed(compositor.screenshot().pixel(at.x + 116, at.y + 80))
        });
        let (alone, [left, top, ..]) = compositor.screenshot_alone(id);
        let pixels = [
            alone.pixel(left + 116, top + 80),
            alone.pixel(left + 124, top + 80),
            alone.pixel(left + 116, top + 20),
            alone.pixel(left + 124, top + 20),
        ];
        assert!(
            mixed(pixels[0]) && mixed(pixels[1]),
            "not blurred under the glass: {pixels:?}"
        );
        assert_eq!((pixels[2], pixels[3]), ([0xFF, 0, 0], [0, 0, 0xFF]));
    })
    .unwrap();
}

#[test]
fn glass_blurs_what_a_window_drawing_itself_draws_under_it() {
    let session = Session::start();
    let compositor = session.compositor();
    let directory = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::new(compositor.connect(), &directory.path().join("boxed.sock"));
    crate::looping::on_loop(|| {
        let boxed = Display::from_socket(sandbox.connect()).unwrap();
        let _app = Running::new(&boxed, |_| GlassOverHalves);
        let mut id = None;
        run_until("the window", || {
            id = compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == sandbox::APP_ID)
                .map(|window| window.id);
            id.is_some()
        });
        let id = id.unwrap();
        compositor.move_window(id, 300, 200);
        let mixed = |[red, _, blue]: [u8; 3]| red > 0x30 && blue > 0x30;
        run_until("the halves blurred together", || {
            let at = compositor.window(id);
            let shot = compositor.screenshot();
            mixed(shot.pixel(at.x + 116, at.y + 80)) && mixed(shot.pixel(at.x + 124, at.y + 80))
        });
        let at = compositor.window(id);
        let shot = compositor.screenshot();
        assert_eq!(
            (
                shot.pixel(at.x + 116, at.y + 20),
                shot.pixel(at.x + 124, at.y + 20)
            ),
            ([0xFF, 0, 0], [0, 0, 0xFF])
        );
    })
    .unwrap();
}

#[derive(Default)]
struct Reaching {
    shown: bool,
}

impl Component for Reaching {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.shown = true;
    }

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        let options = WindowOptions {
            title: "Reaching".to_owned(),
            app_id: "org.example.Reaching".to_owned(),
            size: (240, 160),
            ..WindowOptions::default()
        };
        let pane = empty()
            .glass(Glass {
                frost: 4,
                contrast: meridian_toolkit::canvas::Contrast::Dark,
                opacity: 1.0,
                fade: 0.0,
            })
            .min_size(100.0, 80.0)
            .align(Align::Start, Align::Start)
            .offset(-40.0, -20.0);
        let mut layers: Vec<meridian_toolkit::View<()>> = vec![empty().background(WHITE)];
        layers.extend(self.shown.then_some(pane));
        let content = overlay(layers);
        vec![window("main", options, content)]
    }
}

fn assert_glass_kept_within(compositor: &Compositor, display: &Display, app_id: &str) {
    let app = Running::new(display, |_| Reaching::default());
    let mut id = None;
    run_until("the window", || {
        id = compositor
            .windows()
            .into_iter()
            .find(|window| window.app_id == app_id)
            .map(|window| window.id);
        id.is_some()
    });
    let id = id.expect("the window");
    compositor.move_window(id, 300, 200);
    run_until("the window drawn", || {
        let at = compositor.window(id);
        compositor.screenshot().pixel(at.x + 120, at.y + 80) == [0xFF; 3]
    });
    compositor.settle();
    // Beside its left side where the pane reaches, and in its top left
    // corner outside the round.
    let outside = [(-3, 30), (-10, 50), (0, 0), (2, 1), (239, 0), (0, 159)];
    let around = || -> Vec<[u8; 3]> {
        let at = compositor.window(id);
        let shot = compositor.screenshot();
        outside
            .iter()
            .map(|&(x, y)| shot.pixel(at.x + x, at.y + y))
            .collect()
    };
    let before = around();
    let framed = compositor.window(id);
    app.sender().send(());
    run_until("the pane", || {
        let at = compositor.window(id);
        let pixel = compositor.screenshot().pixel(at.x + 20, at.y + 20);
        pixel.iter().all(|&channel| channel < 0xA0)
    });
    // A window drawing itself frames itself once it has glass, which the
    // compositor asks of it as it sees the glass; its shadow then is its
    // own, a level or two from Meridian's.
    let alike = |now: &[[u8; 3]]| {
        now.iter()
            .zip(&before)
            .all(|(now, was)| now.iter().zip(was).all(|(a, b)| a.abs_diff(*b) <= 2))
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut now = around();
    while !alike(&now) && Instant::now() < deadline {
        crate::looping::turn();
        now = around();
    }
    assert!(
        alike(&now) && compositor.window(id) == framed,
        "outside the window at {outside:?} from its corner: {now:?}, before {before:?}"
    );
}

#[test]
fn glass_reaching_past_a_window_is_cut_to_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        assert_glass_kept_within(compositor, &display, "org.example.Reaching");
    })
    .unwrap();
}

#[test]
fn glass_reaching_past_a_window_drawing_itself_is_cut_to_it() {
    let session = Session::start();
    let compositor = session.compositor();
    let directory = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::new(compositor.connect(), &directory.path().join("boxed.sock"));
    crate::looping::on_loop(|| {
        let boxed = Display::from_socket(sandbox.connect()).unwrap();
        assert_glass_kept_within(compositor, &boxed, sandbox::APP_ID);
    })
    .unwrap();
}

struct Stepping {
    app_id: &'static str,
    step: u16,
}

impl Component for Stepping {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.step += 1;
    }

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        let options = WindowOptions {
            title: "Stepping".to_owned(),
            app_id: self.app_id.to_owned(),
            size: (240, 160),
            ..WindowOptions::default()
        };
        let content = row![
            empty().min_size(f32::from(self.step % 4) * 30.0, 10.0),
            empty().background(BLUE).min_size(40.0, 40.0),
        ]
        .margin(meridian_toolkit::Insets::all(24.0))
        .background(WHITE);
        vec![window("main", options, content)]
    }
}

#[test]
fn a_sandboxed_app_drawing_again_shows_each_change_as_meridian_draws_it() {
    let session = Session::start();
    let compositor = session.compositor();
    let directory = tempfile::tempdir().unwrap();
    let sandbox = Sandbox::new(compositor.connect(), &directory.path().join("boxed.sock"));
    crate::looping::on_loop(|| {
        let plain = Display::from_socket(compositor.connect()).unwrap();
        let boxed = Display::from_socket(sandbox.connect()).unwrap();
        let plain_app = Running::new(&plain, |_| Stepping {
            app_id: "org.example.Plain",
            step: 0,
        });
        let boxed_app = Running::new(&boxed, |_| Stepping {
            app_id: "org.example.Boxed",
            step: 0,
        });
        let find = |app_id: &str| {
            compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == app_id)
                .map(|window| window.id)
        };
        let mut ids = None;
        run_until("both windows", || {
            ids = find("org.example.Plain").zip(find("org.example.Boxed"));
            ids.is_some()
        });
        let (plain_id, boxed_id) = ids.unwrap();
        compositor.move_window(plain_id, 40, 60);
        compositor.move_window(boxed_id, 340, 60);
        // Past the buffers the app keeps, so each is drawn into again
        // while a few draws behind.
        for step in 0..7 {
            let x = 24 + (step % 4) * 30 + 20;
            run_until("both stepped", || {
                let shot = compositor.screenshot();
                let stepped = |id| {
                    let at = compositor.window(id);
                    shot.pixel(at.x + x, at.y + 44) == [0, 0, 0xFF]
                };
                stepped(plain_id) && stepped(boxed_id)
            });
            assert_drawn_alike(compositor, plain_id, boxed_id, (240, 160));
            plain_app.sender().send(());
            boxed_app.sender().send(());
        }
    })
    .unwrap();
}

#[derive(Debug, Clone, PartialEq)]
enum Asking {
    ShowForm,
    Typed(u8, String),
    Jump,
}

struct Commanded {
    sender: Sender<Asking>,
    form: bool,
    typed: Vec<(u8, String)>,
}

impl Component for Commanded {
    type Message = Asking;

    fn update(&mut self, asked: Asking) {
        match asked {
            Asking::ShowForm => {
                self.form = true;
                self.sender.focus("second");
            }
            Asking::Typed(field, text) => self.typed.push((field, text)),
            Asking::Jump => self.sender.reveal(("row", 15)),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Asking>> {
        let field = |at: u8| {
            entry("")
                .on_input(move |text| Asking::Typed(at, text))
                .min_size(80.0, 20.0)
        };
        let content: meridian_toolkit::View<Asking> = if self.form {
            column![field(0).autofocus(), field(1).key("second")].into()
        } else {
            let rows = (0..20).map(|at| {
                empty()
                    .min_size(100.0, 20.0)
                    .background(if at == 15 { GREEN } else { RED })
                    .key(("row", at))
            });
            scroll(Axis::Down, column(rows))
                .min_size(100.0, 40.0)
                .into()
        };
        vec![layer(
            "commanded",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                keyboard: KeyboardInteractivity::Exclusive,
                size: (100, 40),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            content,
        )]
    }
}

#[test]
fn a_view_shown_by_an_update_takes_the_focus_that_update_asked_for() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |sender| Commanded {
            sender,
            form: false,
            typed: Vec::new(),
        });
        run_until("the rows", || {
            compositor.screenshot().pixel(50, 10) == [0xFF, 0, 0]
        });
        app.sender().send(Asking::ShowForm);
        run_until("the form", || app.with(|commanded| commanded.form));
        compositor.tap("x");
        run_until("typed", || {
            app.with(|commanded| !commanded.typed.is_empty())
        });
        assert_eq!(
            app.with(|commanded| commanded.typed.clone()),
            [(1, "x".to_owned())]
        );
    })
    .unwrap();
}

#[test]
fn a_view_asked_into_sight_is_scrolled_to() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |sender| Commanded {
            sender,
            form: false,
            typed: Vec::new(),
        });
        run_until("the rows", || {
            compositor.screenshot().pixel(50, 10) == [0xFF, 0, 0]
        });
        app.sender().send(Asking::Jump);
        // Under the top's fade, which a list scrolled down shows.
        run_until("the sixteenth row at the top", || {
            compositor.screenshot().pixel(50, 18) == [0, 0xFF, 0]
        });
    })
    .unwrap();
}

#[test]
fn a_sender_mapped_for_a_part_tells_the_parent_its_messages() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |sender| Commanded {
            sender,
            form: false,
            typed: Vec::new(),
        });
        let part: Sender<String> = app.sender().map(|text| Asking::Typed(7, text));
        part.send("from the part".to_owned());
        run_until("told", || app.with(|commanded| !commanded.typed.is_empty()));
        assert_eq!(
            app.with(|commanded| commanded.typed.clone()),
            [(7, "from the part".to_owned())]
        );
    })
    .unwrap();
}

#[derive(Clone, Debug)]
enum Followed {
    Clock(bool),
    Follow(Option<u8>),
    Stream(Option<u8>),
    Tick,
    Heard(u8),
}

#[derive(Default)]
struct Following {
    clock: bool,
    ticks: u32,
    follow: Option<u8>,
    streamed: Option<u8>,
    heard: Vec<u8>,
}

thread_local! {
    static STARTED: Cell<u32> = const { Cell::new(0) };
    static STOPPED: Cell<u32> = const { Cell::new(0) };
}

struct FollowedGuard(#[expect(dead_code, reason = "held as the work runs")] Sender<Followed>);

impl Drop for FollowedGuard {
    fn drop(&mut self) {
        STOPPED.set(STOPPED.get() + 1);
    }
}

fn follow(number: u8, sender: Sender<Followed>) -> FollowedGuard {
    STARTED.set(STARTED.get() + 1);
    sender.send(Followed::Heard(number));
    FollowedGuard(sender)
}

impl Component for Following {
    type Message = Followed;

    fn update(&mut self, message: Followed) {
        match message {
            Followed::Clock(on) => self.clock = on,
            Followed::Follow(number) => self.follow = number,
            Followed::Stream(number) => self.streamed = number,
            Followed::Tick => self.ticks += 1,
            Followed::Heard(number) => self.heard.push(number),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Followed>> {
        Vec::new()
    }

    fn subscriptions(&self, _: &Context) -> Vec<Subscription<Followed>> {
        let mut listed = Vec::new();
        if self.clock {
            listed.push(subscription::every(Duration::from_millis(5)).map(|_| Followed::Tick));
        }
        if let Some(number) = self.follow {
            listed.push(Subscription::new(number, follow));
        }
        if let Some(number) = self.streamed {
            listed.push(
                subscription::stream(number, |number| {
                    futures_util::stream::iter([number, number + 1])
                })
                .map(Followed::Heard),
            );
        }
        listed
    }
}

#[test]
fn a_clock_listed_ticks_until_it_is_no_longer_listed() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Following::default());
        app.sender().send(Followed::Clock(true));
        run_until("ticks", || app.with(|following| following.ticks >= 3));
        app.sender().send(Followed::Clock(false));
        run_until("stopped", || app.with(|following| !following.clock));
        let ticks = app.with(|following| following.ticks);
        let until = Instant::now() + Duration::from_millis(50);
        while Instant::now() < until {
            crate::looping::turn();
        }
        assert_eq!(app.with(|following| following.ticks), ticks);
    })
    .unwrap();
}

#[test]
fn work_still_listed_keeps_running_and_other_data_starts_it_anew() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Following::default());
        let sender = app.sender();
        sender.send(Followed::Follow(Some(1)));
        run_until("followed", || app.with(|following| following.heard == [1]));
        sender.send(Followed::Clock(true));
        run_until("ticks", || app.with(|following| following.ticks >= 2));
        assert_eq!((STARTED.get(), STOPPED.get()), (1, 0));
        sender.send(Followed::Follow(Some(2)));
        run_until("followed anew", || {
            app.with(|following| following.heard == [1, 2])
        });
        assert_eq!((STARTED.get(), STOPPED.get()), (2, 1));
        sender.send(Followed::Follow(None));
        run_until("let go", || STOPPED.get() == 2);
        assert_eq!(STARTED.get(), 2);
    })
    .unwrap();
}

#[test]
fn a_stream_listed_tells_its_items_through_the_part_it_is_mapped_for() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Following::default());
        app.sender().send(Followed::Stream(Some(4)));
        run_until("told", || app.with(|following| following.heard == [4, 5]));
    })
    .unwrap();
}

#[derive(Clone, Default, PartialEq, serde::Serialize, serde::Deserialize, settings::Keys)]
#[serde(default, rename_all = "kebab-case")]
struct Reading {
    font_size: u32,
}

impl Group for Reading {
    const NAME: &'static str = "reading";
}

struct Reader {
    settings: Settings,
    font_size: u32,
}

impl Component for Reader {
    type Message = Reading;

    fn update(&mut self, reading: Reading) {
        self.font_size = reading.font_size;
    }

    fn view(&self, _: &Context) -> Vec<Surface<Reading>> {
        Vec::new()
    }

    fn subscriptions(&self, _: &Context) -> Vec<Subscription<Reading>> {
        vec![self.settings.followed::<Reading>()]
    }
}

#[test]
fn an_app_s_preferences_are_kept_and_followed_as_anything_writes_them() {
    let session = Session::start();
    let compositor = session.compositor();
    let folder = tempfile::tempdir().unwrap();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let settings = Settings::in_folder(folder.path());
        let app = Running::new(&display, |_| Reader {
            settings: settings.clone(),
            font_size: 0,
        });
        run_until("started", || app.with(|reader| reader.font_size == 0));
        settings.change::<Reading>(|reading| reading.font_size = 14);
        run_until("told the change", || {
            app.with(|reader| reader.font_size == 14)
        });
        assert_eq!(settings.get::<Reading>().font_size, 14);
        std::fs::write(
            folder.path().join("config/reading.toml"),
            "font-size = 20\n",
        )
        .unwrap();
        run_until("told the file written by hand", || {
            app.with(|reader| reader.font_size == 20)
        });
    })
    .unwrap();
}

struct ClockReader {
    settings: Settings,
    panel: meridian_config::groups::Panel,
    subscribed: Cell<bool>,
}

impl Component for ClockReader {
    type Message = meridian_config::groups::Panel;

    fn update(&mut self, panel: meridian_config::groups::Panel) {
        self.panel = panel;
    }

    fn view(&self, _: &Context) -> Vec<Surface<Self::Message>> {
        Vec::new()
    }

    fn subscriptions(&self, _: &Context) -> Vec<Subscription<Self::Message>> {
        self.subscribed.set(true);
        vec![self.settings.followed()]
    }
}

#[test]
fn the_desktop_s_settings_are_read_and_followed_through_the_portal() {
    use std::collections::HashMap;

    use meridian_testing::{Reply, value};
    use zbus::zvariant::OwnedValue;

    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const SETTINGS_XML: &str = r#"<node><interface name="org.freedesktop.portal.Settings">
      <method name="ReadAll">
        <arg type="as" direction="in"/><arg type="a{sa{sv}}" direction="out"/>
      </method>
      <signal name="SettingChanged">
        <arg type="s"/><arg type="s"/><arg type="v"/>
      </signal>
    </interface></node>"#;
    let session = Session::start();
    let portal = meridian_testing::Service::builder("org.freedesktop.portal.Desktop")
        .object(PORTAL_PATH, SETTINGS_XML, |_| {
            let panel: HashMap<&str, OwnedValue> = HashMap::from([
                ("clock-seconds", value(true)),
                ("world-clocks", value(vec![value("Europe/Kyiv")])),
                ("height", value(4000u32)),
            ]);
            Ok(Reply::with((HashMap::from([(
                "org.meridian.panel",
                panel,
            )]),)))
        })
        .start(session.session_bus().address());
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let bus = zbus::block_on(async {
            zbus::connection::Builder::address(session.session_bus().address())?
                .build()
                .await
        })
        .unwrap();
        let settings = Settings::portal(&bus, &bus);
        run_until("portal settings loaded", || {
            settings
                .get::<meridian_config::groups::Panel>()
                .clock_seconds
        });
        let panel = settings.get::<meridian_config::groups::Panel>();
        assert!(panel.clock_seconds);
        assert_eq!(panel.world_clocks, ["Europe/Kyiv"]);
        // Past its limit, as a file's would be: left on its default.
        let defaults = meridian_config::groups::Panel::default();
        assert_eq!(panel.height, defaults.height);
        assert_eq!(panel.clock_date, defaults.clock_date);

        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| ClockReader {
            settings: settings.clone(),
            panel: defaults.clone(),
            subscribed: Cell::new(false),
        });
        run_until("following", || app.with(|reader| reader.subscribed.get()));
        portal.emit(
            PORTAL_PATH,
            "org.freedesktop.portal.Settings",
            "SettingChanged",
            &("org.meridian.panel", "clock-seconds", value(false)),
        );
        run_until("told the change", || {
            app.with(|reader| !reader.panel.clock_seconds && reader.panel.world_clocks.len() == 1)
        });
        settings.change::<meridian_config::groups::Panel>(|panel| panel.clock_seconds = true);
        assert!(
            !settings
                .get::<meridian_config::groups::Panel>()
                .clock_seconds
        );
    })
    .unwrap();
}

#[test]
fn changes_the_portal_says_before_answering_a_read_do_not_stall_it() {
    use std::{
        collections::HashMap,
        sync::{Arc, OnceLock, mpsc},
    };

    use meridian_testing::{Reply, value};
    use zbus::zvariant::OwnedValue;

    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const SETTINGS: &str = "org.freedesktop.portal.Settings";
    const SETTINGS_XML: &str = r#"<node><interface name="org.freedesktop.portal.Settings">
      <method name="ReadAll">
        <arg type="as" direction="in"/><arg type="a{sa{sv}}" direction="out"/>
      </method>
      <signal name="SettingChanged">
        <arg type="s"/><arg type="s"/><arg type="v"/>
      </signal>
    </interface></node>"#;
    let session = Session::start();
    let saying = Arc::new(OnceLock::<zbus::blocking::Connection>::new());
    let said = Arc::clone(&saying);
    let portal = meridian_testing::Service::builder("org.freedesktop.portal.Desktop")
        .object(PORTAL_PATH, SETTINGS_XML, move |_| {
            let connection = said.get().expect("the portal's connection");
            // More than a stream left unread holds, the last what it answers.
            for said in 0..100 {
                let change = ("org.meridian.panel", "clock-seconds", value(said % 2 == 1));
                connection
                    .emit_signal(
                        None::<&str>,
                        PORTAL_PATH,
                        SETTINGS,
                        "SettingChanged",
                        &change,
                    )
                    .expect("the change is said");
            }
            let panel: HashMap<&str, OwnedValue> = HashMap::from([("clock-seconds", value(true))]);
            Ok(Reply::with((HashMap::from([(
                "org.meridian.panel",
                panel,
            )]),)))
        })
        .start(session.session_bus().address());
    saying
        .set(portal.connection().clone())
        .expect("the connection is set once");
    let address = session.session_bus().address().to_owned();
    let (told, heard) = mpsc::channel();
    std::thread::spawn(move || {
        crate::looping::on_loop(|| {
            let bus = zbus::block_on(async {
                zbus::connection::Builder::address(address.as_str())?
                    .build()
                    .await
            })
            .unwrap();
            let settings = Settings::portal(&bus, &bus);
            run_until("portal read finished", || {
                settings
                    .get::<meridian_config::groups::Panel>()
                    .clock_seconds
            });
            let _ = told.send(
                settings
                    .get::<meridian_config::groups::Panel>()
                    .clock_seconds,
            );
        })
        .unwrap();
    });
    let clock_seconds = heard
        .recv_timeout(meridian_testing::PATIENCE)
        .expect("the read ends");
    assert!(
        clock_seconds,
        "the settings are not where the portal holds them"
    );
}

#[test]
fn portal_settings_do_not_block_ui_thread_while_portal_is_slow() {
    use std::collections::HashMap;

    use meridian_testing::{Reply, value};
    use zbus::zvariant::OwnedValue;

    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const SETTINGS_XML: &str = r#"<node><interface name="org.freedesktop.portal.Settings">
      <method name="ReadAll">
        <arg type="as" direction="in"/><arg type="a{sa{sv}}" direction="out"/>
      </method>
      <signal name="SettingChanged">
        <arg type="s"/><arg type="s"/><arg type="v"/>
      </signal>
    </interface></node>"#;

    let directory = tempfile::tempdir().expect("bus dir");
    let bus = meridian_testing::Bus::start(directory.path());
    let _portal = meridian_testing::Service::builder("org.freedesktop.portal.Desktop")
        .object(PORTAL_PATH, SETTINGS_XML, |_| {
            std::thread::sleep(Duration::from_millis(600));
            let panel: HashMap<&str, OwnedValue> = HashMap::from([("clock-seconds", value(true))]);
            Ok(Reply::with((HashMap::from([(
                "org.meridian.panel",
                panel,
            )]),)))
        })
        .start(bus.address());
    crate::looping::on_loop(|| {
        let connection = zbus::block_on(async {
            zbus::connection::Builder::address(bus.address())?
                .build()
                .await
        })
        .expect("bus connection");
        let started = Instant::now();
        let settings = Settings::portal(&connection, &connection);
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "Settings::portal must not block the UI thread while portal ReadAll is pending (took {:?})",
            started.elapsed()
        );
        run_until("slow portal settings arrive asynchronously", || {
            settings
                .get::<meridian_config::groups::Panel>()
                .clock_seconds
        });
    })
    .expect("thread loop");
}

struct Grown {
    tall: bool,
}

impl Component for Grown {
    type Message = bool;

    fn update(&mut self, tall: bool) {
        self.tall = tall;
    }

    fn view(&self, _: &Context) -> Vec<Surface<bool>> {
        let options = WindowOptions {
            title: "Grown".to_owned(),
            app_id: "org.example.Grown".to_owned(),
            ..WindowOptions::default()
        };
        let height = if self.tall { 240.0 } else { 80.0 };
        vec![window(
            "main",
            options,
            empty().background(WHITE).min_size(200.0, height),
        )]
    }
}

#[test]
fn a_window_sized_by_its_view_follows_it_until_sized_by_hand() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Grown { tall: false });
        let grown = |compositor: &Compositor| {
            compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == "org.example.Grown")
        };
        run_until("the window", || grown(compositor).is_some());
        let shown = grown(compositor).unwrap();
        let height = |compositor: &Compositor| compositor.window(shown.id).height;
        run_until("the window as tall as its view", || {
            height(compositor) == 80
        });
        app.sender().send(true);
        run_until("the window grown with its view", || {
            height(compositor) == 240
        });
        compositor.resize_window(shown.id, 300, 400);
        run_until("the window sized by hand", || height(compositor) == 400);
        app.sender().send(false);
        compositor.settle();
        crate::looping::turn();
        compositor.settle();
        assert_eq!(height(compositor), 400, "kept as it was sized");
    })
    .unwrap();
}

struct LivePixels {
    sink: meridian_toolkit::FrameSink,
}

impl Component for LivePixels {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![layer(
            "live-pixels",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                size: (64, 64),
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            meridian_toolkit::frame_sink_exact(&self.sink).min_size(64.0, 64.0),
        )]
    }
}

#[test]
fn frame_sink_update_pixels_damaged_renders_subsequent_partial_updates_on_compositor() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let sink = display.frame_sink();
        let _app = Running::new(&display, |_| LivePixels { sink: sink.clone() });

        // Frame 1: solid red (ARGB8888 little-endian BGRA bytes: [0, 0, 255, 255]).
        let mut frame = [0x00_u8, 0x00, 0xFF, 0xFF].repeat(64 * 64);
        assert!(sink.update_pixels_damaged(64, 64, 64 * 4, &frame, &[]));
        run_until("frame 1 red shown", || {
            let shot = compositor.screenshot();
            shot.pixel(10, 10) == [0xFF, 0, 0] && shot.pixel(48, 48) == [0xFF, 0, 0]
        });

        // Frame 2: green in [32..64, 32..64] via partial damage rect only.
        for y in 32..64 {
            for x in 32..64 {
                let off = (y * 64 + x) * 4;
                frame[off..off + 4].copy_from_slice(&[0x00, 0xFF, 0x00, 0xFF]);
            }
        }
        assert!(sink.update_pixels_damaged(
            64,
            64,
            64 * 4,
            &frame,
            &[meridian_toolkit::DamageRect {
                x: 32,
                y: 32,
                width: 32,
                height: 32,
            }],
        ));
        run_until("frame 2 partial green damage shown", || {
            let shot = compositor.screenshot();
            shot.pixel(10, 10) == [0xFF, 0, 0] && shot.pixel(48, 48) == [0, 0xFF, 0]
        });

        // Invalid zero-dimension upload fails cleanly without disconnecting.
        assert!(!sink.update_pixels_damaged(0, 64, 0, &[], &[]));
    })
    .unwrap();
}

#[test]
fn image_from_dmabuf_runs_release_callback_when_import_fails() {
    use std::{
        os::fd::AsFd,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).expect("display");
        let file = tempfile::tempfile().expect("temp file");
        let plane = meridian_toolkit::DmabufPlane {
            fd: file.as_fd(),
            offset: 0,
            stride: 256,
        };
        let dmabuf = meridian_toolkit::Dmabuf {
            width: u32::MAX,
            height: 64,
            fourcc: 0x3432_5241,
            modifier: 0,
            planes: &[plane],
            encoding: meridian_toolkit::ColorEncoding::default(),
        };

        let fired = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&fired);
        let image = display.image_from_dmabuf(dmabuf, move || {
            flag.store(true, Ordering::SeqCst);
        });
        assert!(image.is_none());
        assert!(
            fired.load(Ordering::SeqCst),
            "image_from_dmabuf must run released callback on import failure"
        );

        let sink = display.frame_sink();
        let fired_sink = Arc::new(AtomicBool::new(false));
        let flag_sink = Arc::clone(&fired_sink);
        assert!(!sink.update_dmabuf(dmabuf, move || {
            flag_sink.store(true, Ordering::SeqCst);
        }));
        assert!(
            fired_sink.load(Ordering::SeqCst),
            "update_dmabuf must run released callback on import failure"
        );
    })
    .expect("loop");
}

#[derive(Default)]
struct TouchLongPressApp {
    picked: usize,
    dropped: Vec<String>,
}

#[derive(Clone, Debug)]
enum TouchLongPressMsg {
    Pick,
    Drop(String),
}

impl Component for TouchLongPressApp {
    type Message = TouchLongPressMsg;

    fn update(&mut self, msg: Self::Message) {
        match msg {
            TouchLongPressMsg::Pick => self.picked += 1,
            TouchLongPressMsg::Drop(text) => self.dropped.push(text),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Self::Message>> {
        let source = empty()
            .min_size(200.0, 200.0)
            .background(RED)
            .context_menu(|| {
                empty()
                    .min_size(120.0, 60.0)
                    .background(YELLOW)
                    .on_press(TouchLongPressMsg::Pick)
            })
            .draggable("carried", |_| {
                empty().min_size(24.0, 24.0).background(WHITE)
            });
        let target = empty()
            .min_size(200.0, 200.0)
            .background(GREEN)
            .on_drop(|carry| match carry.phase {
                meridian_toolkit::DropPhase::Dropped(data) => {
                    Some(TouchLongPressMsg::Drop(format!("{data:?}")))
                }
                _ => Some(TouchLongPressMsg::Drop(String::new())),
            });
        vec![window(
            "touch-long-press",
            WindowOptions {
                size: (400, 200),
                ..WindowOptions::default()
            },
            row([source, target]),
        )]
    }
}

fn find_yellow(
    compositor: &meridian_testing::Compositor,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> Option<(i32, i32)> {
    let shot = compositor.screenshot();
    for y in (top..top + height).step_by(4) {
        for x in (left..left + width).step_by(4) {
            if shot.pixel(x, y) == [0xFF, 0xFF, 0] {
                return Some((x + 12, y + 12));
            }
        }
    }
    None
}

#[test]
fn touch_long_press_menu_tears_down_on_drag_and_promotes_on_lift() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| TouchLongPressApp::default());
        run_until("window shown", || !compositor.windows().is_empty());
        let id = compositor.windows()[0].id;
        compositor.move_window(id, 40, 40);
        compositor.settle();
        let win = compositor.window(id);
        let menu_spot = || find_yellow(compositor, win.x, win.y, 400, 300);

        // 1. Long-press on source opens passive menu; dragging away tears it
        // down and completes the drag onto target.
        let sx = f64::from(win.x + 80);
        let sy = f64::from(win.y + 80);
        compositor.touch(TouchAction::Down {
            finger: 0,
            x: sx,
            y: sy,
        });
        run_until("passive touch menu shown", || menu_spot().is_some());
        for step in 1..=6 {
            let x = sx + 220.0 * f64::from(step) / 6.0;
            compositor.touch(TouchAction::Move {
                finger: 0,
                x,
                y: sy,
            });
            crate::looping::turn();
        }
        run_until("passive menu dismissed when drag begins", || {
            menu_spot().is_none()
        });
        run_until("touch drag entered target", || {
            compositor.touch(TouchAction::Move {
                finger: 0,
                x: sx + 220.0,
                y: sy,
            });
            crate::looping::turn();
            app.with(|a| !a.dropped.is_empty())
        });
        compositor.touch(TouchAction::Up { finger: 0 });
        run_until("touch drag dropped on target", || {
            app.with(|a| a.dropped.iter().any(|s| s.contains("carried")))
        });

        // 2. Long-press and touch cancel tears down the passive menu.
        compositor.touch(TouchAction::Down {
            finger: 2,
            x: sx,
            y: sy,
        });
        run_until("passive touch menu shown before cancel", || {
            menu_spot().is_some()
        });
        compositor.touch(TouchAction::Cancel { finger: 2 });
        run_until("passive menu dismissed on touch cancel", || {
            menu_spot().is_none()
        });

        // 3. Long-press again and lift without dragging: menu promotes to
        // interactive and accepts a tap.
        compositor.touch(TouchAction::Down {
            finger: 1,
            x: sx,
            y: sy,
        });
        run_until("second passive touch menu shown", || menu_spot().is_some());
        compositor.touch(TouchAction::Up { finger: 1 });
        compositor.settle();
        run_until("promoted menu stays visible", || menu_spot().is_some());
        let (mx, my) = menu_spot().unwrap();
        compositor.tap_touch(mx, my);
        run_until("promoted menu item picked", || app.with(|a| a.picked == 1));
    })
    .unwrap();
}

#[derive(Default)]
struct FocusLossMenuApp {
    sibling_clicks: usize,
}

#[derive(Clone, Debug)]
enum FocusLossMenuMsg {
    Picked,
    SiblingClicked,
}

impl Component for FocusLossMenuApp {
    type Message = FocusLossMenuMsg;

    fn update(&mut self, msg: Self::Message) {
        if matches!(msg, FocusLossMenuMsg::SiblingClicked) {
            self.sibling_clicks += 1;
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Self::Message>> {
        let primary = empty()
            .min_size(200.0, 200.0)
            .background(RED)
            .context_menu(|| {
                empty()
                    .min_size(120.0, 60.0)
                    .background(YELLOW)
                    .on_press(FocusLossMenuMsg::Picked)
            });
        let sibling = empty()
            .min_size(200.0, 200.0)
            .background(BLUE)
            .on_press(FocusLossMenuMsg::SiblingClicked);
        vec![
            window(
                "touch-menu-primary",
                WindowOptions {
                    title: "touch-menu-primary".to_owned(),
                    size: (200, 200),
                    ..WindowOptions::default()
                },
                primary,
            ),
            window(
                "touch-menu-sibling",
                WindowOptions {
                    title: "touch-menu-sibling".to_owned(),
                    size: (200, 200),
                    ..WindowOptions::default()
                },
                sibling,
            ),
        ]
    }
}

struct ExternalFocusApp;

impl Component for ExternalFocusApp {
    type Message = ();
    fn update(&mut self, (): ()) {}
    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![window(
            "external-focus",
            WindowOptions {
                title: "external-focus".to_owned(),
                size: (200, 200),
                ..WindowOptions::default()
            },
            empty().min_size(200.0, 200.0).background(GREEN),
        )]
    }
}

#[test]
fn promoted_touch_menu_dismisses_on_focus_loss_and_retired_menu_unblocks_sibling() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    crate::looping::on_loop(|| {
        let app_display = Display::from_socket(compositor.connect()).unwrap();
        let ext_display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&app_display, |_| FocusLossMenuApp::default());
        let _ext = Running::new(&ext_display, |_| ExternalFocusApp);
        run_until("all three windows shown", || {
            compositor.windows().len() == 3
        });
        let wins = compositor.windows();
        let primary_id = wins
            .iter()
            .find(|w| w.title == "touch-menu-primary")
            .unwrap()
            .id;
        let sibling_id = wins
            .iter()
            .find(|w| w.title == "touch-menu-sibling")
            .unwrap()
            .id;
        let ext_id = wins
            .iter()
            .find(|w| w.title == "external-focus")
            .unwrap()
            .id;
        compositor.move_window(primary_id, 40, 40);
        compositor.move_window(sibling_id, 280, 40);
        compositor.move_window(ext_id, 520, 40);
        compositor.settle();
        let primary = compositor.window(primary_id);
        let sibling = compositor.window(sibling_id);
        let ext = compositor.window(ext_id);
        let menu_spot = || find_yellow(compositor, primary.x, primary.y, 260, 280);

        // 1. Promote a touch context menu, then focus an external window:
        // Input::Focused(false) must dismiss the ungrabbed menu.
        compositor.touch(TouchAction::Down {
            finger: 0,
            x: f64::from(primary.x + 80),
            y: f64::from(primary.y + 80),
        });
        run_until("touch menu opened", || menu_spot().is_some());
        compositor.touch(TouchAction::Up { finger: 0 });
        compositor.settle();
        assert!(menu_spot().is_some());
        compositor.click(ext.x + 80, ext.y + 80);
        run_until("ungrabbed menu dismissed on focus loss", || {
            menu_spot().is_none()
        });

        // 2. Promote again, dismiss by picking it on primary, and immediately
        // click the sibling window: retired menu must not stay in heard.menus
        // and swallow the sibling click.
        compositor.touch(TouchAction::Down {
            finger: 1,
            x: f64::from(primary.x + 80),
            y: f64::from(primary.y + 80),
        });
        run_until("second touch menu opened", || menu_spot().is_some());
        compositor.touch(TouchAction::Up { finger: 1 });
        compositor.settle();
        let (mx, my) = menu_spot().expect("promoted menu visible");
        compositor.tap_touch(mx, my);
        run_until("picked menu closed", || menu_spot().is_none());
        compositor.click(sibling.x + 80, sibling.y + 80);
        run_until("sibling click received after menu retired", || {
            app.with(|a| a.sibling_clicks == 1)
        });
    })
    .unwrap();
}

#[derive(Default)]
struct DropAskTarget {
    menu_at: Option<(f32, f32)>,
    chosen: usize,
    clicked: usize,
}

#[derive(Clone, Debug)]
enum DropAskMsg {
    Clicked,
    Dropped(f32, f32),
    Choose,
    Dismiss,
}

impl Component for DropAskTarget {
    type Message = DropAskMsg;

    fn update(&mut self, msg: Self::Message) {
        match msg {
            DropAskMsg::Clicked => self.clicked += 1,
            DropAskMsg::Dropped(x, y) => self.menu_at = Some((x, y)),
            DropAskMsg::Choose => {
                self.chosen += 1;
                self.menu_at = None;
            }
            DropAskMsg::Dismiss => self.menu_at = None,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Self::Message>> {
        let body = empty()
            .min_size(200.0, 200.0)
            .background(BLUE)
            .on_press(DropAskMsg::Clicked)
            .on_drop(|carry| match carry.phase {
                meridian_toolkit::DropPhase::Dropped(_) => {
                    Some(DropAskMsg::Dropped(carry.x, carry.y))
                }
                _ => Some(DropAskMsg::Clicked),
            });
        let ask = self.menu_at.map(|(x, y)| {
            meridian_toolkit::menu_at(
                (x, y),
                true,
                empty()
                    .min_size(120.0, 60.0)
                    .background(YELLOW)
                    .on_press(DropAskMsg::Choose),
                DropAskMsg::Dismiss,
            )
        });
        vec![window(
            "drop-ask-target",
            WindowOptions {
                title: "drop-ask-target".to_owned(),
                size: (200, 200),
                ..WindowOptions::default()
            },
            meridian_toolkit::overlay![body, ..ask],
        )]
    }
}

struct DropAskSource;

impl Component for DropAskSource {
    type Message = ();
    fn update(&mut self, (): ()) {}
    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        vec![window(
            "drop-ask-source",
            WindowOptions {
                title: "drop-ask-source".to_owned(),
                size: (200, 200),
                ..WindowOptions::default()
            },
            row([empty()
                .min_size(200.0, 200.0)
                .background(RED)
                .draggable("external", |_| {
                    empty().min_size(24.0, 24.0).background(WHITE)
                })]),
        )]
    }
}

#[test]
fn external_drop_menu_opens_without_stale_grab_and_accepts_clicks() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let source_display = Display::from_socket(compositor.connect()).unwrap();
        let target_display = Display::from_socket(compositor.connect()).unwrap();
        let _source = Running::new(&source_display, |_| DropAskSource);
        let target = Running::new(&target_display, |_| DropAskTarget::default());
        run_until("both windows shown", || compositor.windows().len() == 2);
        let wins = compositor.windows();
        let src_id = wins
            .iter()
            .find(|w| w.title == "drop-ask-source")
            .unwrap()
            .id;
        let dst_id = wins
            .iter()
            .find(|w| w.title == "drop-ask-target")
            .unwrap()
            .id;
        compositor.move_window(src_id, 40, 40);
        compositor.move_window(dst_id, 300, 40);
        compositor.settle();
        let src = compositor.window(src_id);
        let dst = compositor.window(dst_id);

        // Give target an earlier press serial that will be stale by drop time.
        compositor.click(dst.x + 80, dst.y + 80);
        run_until("target clicked first", || target.with(|t| t.clicked > 0));

        // Drag from external source onto target and drop to open Ask menu.
        let clicked_before = target.with(|t| t.clicked);
        compositor.press(src.x + 80, src.y + 80);
        compositor.move_pointer(src.x + 110, src.y + 80);
        compositor.move_pointer(dst.x + 80, dst.y + 80);
        run_until("drag over target", || {
            target.with(|t| t.clicked) > clicked_before
        });
        compositor.release();
        run_until("drop delivered to target", || {
            target.with(|t| t.menu_at.is_some())
        });
        let menu_spot = || find_yellow(compositor, dst.x, dst.y, 280, 280);
        run_until("external drop Ask menu stays open", || {
            menu_spot().is_some()
        });
        let (mx, my) = menu_spot().unwrap();
        compositor.click(mx, my);
        run_until("external drop Ask menu item chosen", || {
            target.with(|t| t.chosen == 1)
        });
    })
    .unwrap();
}

struct TaggedWindow {
    title: &'static str,
    tag: Option<&'static str>,
    size: (u32, u32),
    sized: Option<(f32, f32)>,
}

impl Component for TaggedWindow {
    type Message = (f32, f32);

    fn update(&mut self, size: (f32, f32)) {
        self.sized = Some(size);
    }

    fn view(&self, _: &Context) -> Vec<Surface<(f32, f32)>> {
        let mut options = WindowOptions {
            title: self.title.to_owned(),
            app_id: "org.example.Tagged".to_owned(),
            size: self.size,
            ..WindowOptions::default()
        };
        if let Some(tag) = self.tag {
            options = options.tag(tag);
        }
        vec![window(
            self.title,
            options,
            empty()
                .expand()
                .background(BLUE)
                .on_sized(|width, height| (width, height)),
        )]
    }
}

fn open_tagged(
    display: &Display,
    compositor: &Compositor,
    title: &'static str,
    tag: Option<&'static str>,
    size: (u32, u32),
) -> (Running<TaggedWindow>, WindowId) {
    let app = Running::new(display, |_| TaggedWindow {
        title,
        tag,
        size,
        sized: None,
    });
    let mut id = None;
    run_until("tagged window shown", || {
        id = compositor
            .windows()
            .into_iter()
            .find(|win| win.title == title)
            .map(|win| win.id);
        id.is_some() && app.with(|win| win.sized.is_some())
    });
    (app, id.expect("opened window id"))
}

fn resize_and_close(
    display: &Display,
    compositor: &Compositor,
    title: &'static str,
    tag: Option<&'static str>,
    initial: (u32, u32),
    resized: (i32, i32),
) -> (i32, i32) {
    let (app, id) = open_tagged(display, compositor, title, tag, initial);
    let opened = compositor.window(id);
    compositor.resize_window(id, resized.0, resized.1);
    run_until("window resized", || {
        let win = compositor.window(id);
        (win.width, win.height) == resized
    });
    drop(app);
    run_until("window closed", || compositor.windows().is_empty());
    (opened.width, opened.height)
}

#[test]
fn tagged_windows_keep_separate_remembered_sizes_from_untagged_windows() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).expect("session display");

        resize_and_close(&display, compositor, "main", None, (300, 200), (520, 380));
        let inspector_initial = resize_and_close(
            &display,
            compositor,
            "inspector",
            Some("inspector"),
            (260, 180),
            (410, 290),
        );
        assert_ne!(
            inspector_initial,
            (520, 380),
            "tagged window must not inherit the untagged window's remembered size"
        );

        let (_main, main_id) = open_tagged(&display, compositor, "main-reopened", None, (300, 200));
        let main_info = compositor.window(main_id);
        assert_eq!(
            (main_info.width, main_info.height),
            (520, 380),
            "untagged window must reopen at its own remembered size"
        );

        let (_inspector, inspector_id) = open_tagged(
            &display,
            compositor,
            "inspector-reopened",
            Some("inspector"),
            (260, 180),
        );
        let inspector_info = compositor.window(inspector_id);
        assert_eq!(
            (inspector_info.width, inspector_info.height),
            (410, 290),
            "tagged window must reopen at its tag's remembered size"
        );

        let (_empty_tag, empty_tag_id) =
            open_tagged(&display, compositor, "empty-tag", Some(""), (260, 180));
        let empty_info = compositor.window(empty_tag_id);
        assert_eq!(
            (empty_info.width, empty_info.height),
            (520, 380),
            "empty tag must be ignored and use the untagged remembered size"
        );
    })
    .expect("thread loop");
}
