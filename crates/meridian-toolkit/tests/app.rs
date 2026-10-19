use meridian_testing::{Fake, Session, wait_until};
use meridian_toolkit::{
    Anchor, App, Component, Display, Layer, LayerOptions, Surface, label, layer, row,
};

const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const YELLOW: [f32; 4] = [1.0, 1.0, 0.0, 1.0];
const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

fn run_until(what: &str, mut done: impl FnMut() -> bool) {
    let context = glib::MainContext::ref_thread_default();
    wait_until(what, || {
        while context.iteration(false) {}
        done()
    });
}

struct Counter {
    presses: u32,
}

impl Component for Counter {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.presses += 1;
    }

    fn view(&self) -> Vec<Surface<()>> {
        vec![layer(
            "counter",
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Left,
                namespace: "test".to_owned(),
                ..LayerOptions::default()
            },
            row([
                label("Press")
                    .least(100.0, 40.0)
                    .fill(RED)
                    .hovered_fill(YELLOW)
                    .pressed_fill(BLUE)
                    .on_press(()),
                label(format!("{} presses", self.presses))
                    .least(100.0, 40.0)
                    .fill(if self.presses > 0 { GREEN } else { WHITE }),
            ]),
        )]
    }
}

#[test]
fn a_view_pressed_tells_its_component() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let display = Display::from_socket(compositor.connect()).unwrap();
            let app = App::new(&display, Counter { presses: 0 });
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
