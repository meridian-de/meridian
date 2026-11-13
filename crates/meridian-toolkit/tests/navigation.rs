use meridian_testing::{Fake, Session, wait_until};
use meridian_toolkit::{
    Anchor, App, Component, Context, Crumb, Display, KeyboardInteractivity, Layer, LayerOptions,
    Surface, Widget, empty, index_bar, layer, navigation, path_bar, split_view, tab_bar,
    view_switcher,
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

#[derive(Clone, Debug, PartialEq)]
enum Tabbed {
    Show(usize),
    Close(usize),
}

#[derive(Default)]
struct Documents {
    told: Vec<Tabbed>,
}

impl Component for Documents {
    type Message = Tabbed;

    fn update(&mut self, told: Tabbed) {
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Tabbed>> {
        let bar = tab_bar(["One", "Two", "Three"], 0, Tabbed::Show, Tabbed::Close);
        vec![layer("tabs", options(), bar)]
    }
}

#[test]
fn a_tab_is_shown_and_closed() {
    let session = Session::start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let bare = compositor.screenshot().pixel(30, 20);
            let display = Display::from_socket(compositor.connect()).unwrap();
            let app = App::new(&display, |_| Documents::default());
            run_until("the tabs", || compositor.screenshot().pixel(30, 20) != bare);
            let told = |count: usize| {
                run_until("a tab's message", || {
                    app.with(|documents| documents.told.len()) == count
                });
                app.with(|documents| documents.told[count - 1].clone())
            };
            for key in ["Tab", "Tab", "Tab", "Return"] {
                compositor.tap(key);
            }
            assert_eq!(told(1), Tabbed::Show(1));
            for key in ["Tab", "Return"] {
                compositor.tap(key);
            }
            assert_eq!(told(2), Tabbed::Close(1));
            compositor.middle_click(30, 20);
            assert_eq!(told(3), Tabbed::Close(0));
        })
        .unwrap();
}

#[derive(Default)]
struct Located {
    opened: Vec<usize>,
}

impl Component for Located {
    type Message = usize;

    fn update(&mut self, at: usize) {
        self.opened.push(at);
    }

    fn view(&self, _: &Context) -> Vec<Surface<usize>> {
        let crumbs = [
            (Some("folder-symbolic"), "Home"),
            (None, "Documents"),
            (None, "Notes"),
        ]
        .into_iter()
        .enumerate()
        .map(|(at, (icon, name))| Crumb {
            icon: icon.map(str::to_owned),
            name: name.to_owned(),
            open: at,
        })
        .collect();
        vec![layer("path", options(), path_bar(crumbs))]
    }
}

#[test]
fn a_step_of_the_path_is_opened() {
    let session = Session::start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let bare = compositor.screenshot().pixel(200, 150);
            let display = Display::from_socket(compositor.connect()).unwrap();
            let app = App::new(&display, |_| Located::default());
            run_until("the path", || {
                compositor.screenshot().pixel(200, 150) != bare
            });
            for key in ["Tab", "Return", "Tab", "Return"] {
                compositor.tap(key);
            }
            run_until("two steps opened", || {
                app.with(|located| located.opened.clone()) == [0, 1]
            });
        })
        .unwrap();
}

#[derive(Default)]
struct Indexed {
    picked: Vec<usize>,
}

impl Component for Indexed {
    type Message = usize;

    fn update(&mut self, at: usize) {
        self.picked.push(at);
    }

    fn view(&self, _: &Context) -> Vec<Surface<usize>> {
        let letters = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J"];
        vec![layer("index", options(), index_bar(letters, |at| at))]
    }
}

#[test]
fn a_letter_is_picked_by_the_pointer_and_by_a_finger_along_them() {
    let session = Session::start();
    let compositor = session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let display = Display::from_socket(compositor.connect()).unwrap();
            let app = App::new(&display, |_| Indexed::default());
            // Ten marks 16 high in the middle of 300: from 70 to 230.
            run_until("the letters", || {
                compositor.screenshot().pixel(390, 78) != compositor.screenshot().pixel(390, 20)
            });
            compositor.click(390, 78);
            run_until("A picked", || app.with(|indexed| indexed.picked == [0]));
            compositor.tap_touch(390, 226);
            run_until("J picked", || {
                app.with(|indexed| indexed.picked.last() == Some(&9))
            });
        })
        .unwrap();
}
