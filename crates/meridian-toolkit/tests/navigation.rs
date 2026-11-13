use meridian_testing::{Session, wait_until};
use meridian_toolkit::{
    Anchor, App, Component, Context, Display, KeyboardInteractivity, Layer, LayerOptions, Surface,
    Widget, empty, layer, navigation, split_view, view_switcher,
};

const COLORS: [[f32; 4]; 3] = [
    [1.0, 0.0, 0.0, 1.0],
    [0.0, 1.0, 0.0, 1.0],
    [0.0, 0.0, 1.0, 1.0],
];

fn run_until(what: &str, mut done: impl FnMut() -> bool) {
    let context = glib::MainContext::ref_thread_default();
    wait_until(what, || {
        while context.iteration(false) {}
        done()
    });
}

fn options() -> LayerOptions {
    LayerOptions {
        layer: Layer::Overlay,
        anchor: Anchor::Top | Anchor::Left,
        keyboard: KeyboardInteractivity::Exclusive,
        size: (400, 300),
        namespace: "test".to_owned(),
        ..LayerOptions::default()
    }
}

struct Stacked {
    depth: usize,
}

impl Component for Stacked {
    type Message = usize;

    fn update(&mut self, left: usize) {
        self.depth = left;
    }

    fn view(&self, _: &Context) -> Vec<Surface<usize>> {
        let stacked = COLORS[..self.depth]
            .iter()
            .map(|&color| empty().fill(color).expand(true, true));
        vec![layer("stack", options(), navigation(stacked, |left| left))]
    }
}

#[test]
fn a_pushed_page_is_taken_back_by_its_button_and_by_escape() {
    let session = Session::start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let display = Display::from_socket(compositor.connect()).unwrap();
            let app = App::new(&display, |_| Stacked { depth: 3 });
            let shows = |color: [u8; 3]| compositor.screenshot().pixel(200, 200) == color;
            run_until("the third page", || shows([0, 0, 0xFF]));
            // The back button, at the top left.
            compositor.press(25, 25);
            compositor.release();
            run_until("back on the second", || {
                app.with(|stacked| stacked.depth) == 2 && shows([0, 0xFF, 0])
            });
            compositor.tap("Escape");
            run_until("back on the first", || {
                app.with(|stacked| stacked.depth) == 1 && shows([0xFF, 0, 0])
            });
        })
        .unwrap();
}

struct Split {
    width: f32,
    open: bool,
}

impl Component for Split {
    type Message = ();

    fn update(&mut self, (): ()) {
        self.open = false;
    }

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        let list = empty().fill(COLORS[0]).expand(true, true);
        let open = self
            .open
            .then(|| empty().fill(COLORS[2]).expand(true, true));
        vec![layer(
            "split",
            LayerOptions {
                size: (self.width as u32, 300),
                ..options()
            },
            split_view(self.width, list, open, ()),
        )]
    }
}

#[test]
fn a_split_view_shows_both_when_wide_and_what_is_open_over_the_list_when_narrow() {
    let session = Session::builder().size(1000, 400).start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let display = Display::from_socket(compositor.connect()).unwrap();
            let wide = App::new(&display, |_| Split {
                width: 900.0,
                open: true,
            });
            let pixel = |x, y| compositor.screenshot().pixel(x, y);
            run_until("the list beside what is open", || {
                pixel(100, 150) == [0xFF, 0, 0] && pixel(700, 150) == [0, 0, 0xFF]
            });
            drop(wide);
            let narrow = App::new(&display, |_| Split {
                width: 400.0,
                open: true,
            });
            run_until("what is open over the list", || {
                pixel(200, 150) == [0, 0, 0xFF]
            });
            compositor.tap("Escape");
            run_until("the list", || {
                narrow.with(|split| !split.open) && pixel(200, 150) == [0xFF, 0, 0]
            });
        })
        .unwrap();
}

struct Switched {
    chosen: usize,
}

impl Component for Switched {
    type Message = usize;

    fn update(&mut self, chosen: usize) {
        self.chosen = chosen;
    }

    fn view(&self, _: &Context) -> Vec<Surface<usize>> {
        let switcher = view_switcher(["Keypad", "Recent", "Contacts"], self.chosen, |at| at);
        vec![layer("switched", options(), switcher)]
    }
}

#[test]
fn a_view_is_chosen_from_its_tab() {
    let session = Session::start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let display = Display::from_socket(compositor.connect()).unwrap();
            let app = App::new(&display, |_| Switched { chosen: 0 });
            run_until("the pill", || {
                compositor.screenshot().pixel(200, 150) != [0, 0, 0]
            });
            for key in ["Tab", "Tab", "Tab", "Return"] {
                compositor.tap(key);
            }
            run_until("the last tab chosen", || {
                app.with(|switched| switched.chosen) == 2
            });
        })
        .unwrap();
}
