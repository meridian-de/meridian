use meridian_config::groups::DeviceType;
use meridian_testing::{Session, wait_until};
use meridian_toolkit::{
    About, App, AppWindow, AppWindowMessage, Body, ButtonLayout, Component, Context, Display,
    MenuItem, Page, PillAction, Placed, Sender, Surface, WidgetInput, WidgetLayout, WidgetLook,
    WindowOptions, column, empty, overlay,
};

const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

fn run_until(what: &str, mut done: impl FnMut() -> bool) {
    let context = glib::MainContext::ref_thread_default();
    wait_until(what, || {
        while context.iteration(false) {}
        done()
    });
}

#[derive(Clone, Debug)]
enum Told {
    Window(AppWindowMessage),
    Close,
    Typed(String),
    Counted,
    Pressed,
}

struct Kit {
    window: AppWindow,
    closes: usize,
    typed: String,
    counting: bool,
    counted: usize,
    pressed: usize,
}

impl Kit {
    fn new(sender: &Sender<Told>, display: &Display) -> Self {
        let about = About {
            icon: "org.example.Kit".to_owned(),
            name: "Kit".to_owned(),
            version: "1.0".to_owned(),
            ..About::default()
        };
        let mut window = AppWindow::new(display, about, sender, Told::Window);
        // The buttons at the right, whatever the settings of the user the
        // tests run as say.
        window.update(AppWindowMessage::Layout(ButtonLayout::parse(
            "appmenu:minimize,maximize,close",
        )));
        Self {
            window,
            closes: 0,
            typed: String::new(),
            counting: false,
            counted: 0,
            pressed: 0,
        }
    }
}

impl Component for Kit {
    type Message = Told;

    fn update(&mut self, told: Told) {
        match told {
            Told::Window(message) => self.window.update(message),
            Told::Close => self.closes += 1,
            Told::Typed(text) => self.typed.push_str(&text),
            Told::Counted => self.counted += 1,
            Told::Pressed => self.pressed += 1,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Told>> {
        let options = WindowOptions {
            title: "Kit".to_owned(),
            app_id: "org.example.Kit".to_owned(),
            size: (700, 500),
            ..WindowOptions::default()
        };
        let square = self.counting.then(|| {
            empty()
                .min_size(60.0, 40.0)
                .background(RED)
                .on_press(Told::Pressed)
                .center()
        });
        let page = Page::new(overlay![empty().background(GREEN).expand(), ..square].expand());
        let menu = if self.counting {
            vec![vec![MenuItem::new("Count", Told::Counted)]]
        } else {
            Vec::new()
        };
        let body = Body::page(page).menu(menu).keys(|keystroke| {
            let held = keystroke.modifiers;
            (keystroke.pressed && !held.control && !held.alt && !keystroke.text.is_empty())
                .then(|| Told::Typed(keystroke.text.clone()))
        });
        vec![
            self.window
                .window("main", options, body, Told::Window, Told::Close),
        ]
    }
}

fn green([red, green, blue]: [u8; 3]) -> bool {
    green > red.saturating_add(60) && green > blue.saturating_add(60)
}

#[test]
fn an_app_window_closes_by_its_button_and_keys_and_shows_its_shortcuts_and_about() {
    let session = Session::builder().size(1000, 700).start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let display = Display::from_socket(compositor.connect()).unwrap();
            let app = App::new(&display, |sender| Kit::new(&sender, &display));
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
            compositor.move_window(id, 50, 50);
            // Left of where the about dialog's 400 reach in the middle of
            // 700, and right of where the shortcuts' 520 reach.
            let pixel = |x: i32, y: i32| compositor.screenshot().pixel(50 + x, 50 + y);
            run_until("the page", || pixel(120, 200) == [0, 0xFF, 0]);
            compositor.type_text("42");
            run_until("typed with nothing focused", || {
                app.with(|kit| kit.typed == "42")
            });

            compositor.chord(&["Control_L", "w"]);
            compositor.chord(&["Control_L", "q"]);
            run_until("closed by its keys", || app.with(|kit| kit.closes) == 2);
            // The window's buttons end its toolbar, 52 tall, close last: a
            // circle 14 wide, 18 in from the window's edge.
            let close = (700 - 18 - 7, 26);
            compositor.move_pointer(50 + close.0, 50 + close.1);
            run_until("close turning red under the pointer", || {
                let [red, green, blue] = pixel(close.0 + 4, close.1 - 3);
                red > green.saturating_add(80) && red > blue.saturating_add(80)
            });
            run_until("its symbol white under the pointer", || {
                pixel(close.0, close.1).iter().all(|&channel| channel > 200)
            });
            // Taken a little below the circle, in the row it stands in.
            compositor.click(50 + close.0, 50 + close.1 + 10);
            run_until("closed by its button", || app.with(|kit| kit.closes) == 3);

            compositor.chord(&["Control_L", "Shift_L", "slash"]);
            run_until("the shortcuts shown", || {
                pixel(30, 200) != [0, 0xFF, 0] && !green(pixel(120, 200))
            });
            compositor.tap("Escape");
            run_until("the shortcuts gone", || pixel(120, 200) == [0, 0xFF, 0]);

            // The main menu's capsule, 34 wide, before the window's three
            // buttons, 60 wide, and the room between them.
            compositor.click(50 + 700 - 18 - 60 - 8 - 17, 50 + 26);
            run_until("the menu", || pixel(560, 90) != [0, 0xFF, 0]);
            compositor.tap("Down");
            compositor.tap("Return");
            run_until("about shown", || {
                let beside = pixel(120, 200);
                !green(pixel(350, 200)) && green(beside) && beside != [0, 0xFF, 0]
            });
        })
        .unwrap();
}

#[test]
fn a_press_after_an_item_of_the_apps_own_was_picked_in_the_main_menu_goes_through() {
    let session = Session::builder().size(1000, 700).start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let display = Display::from_socket(compositor.connect()).unwrap();
            let app = App::new(&display, |sender| Kit {
                counting: true,
                ..Kit::new(&sender, &display)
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
            compositor.move_window(id.unwrap(), 50, 50);
            let pixel = |x: i32, y: i32| compositor.screenshot().pixel(50 + x, 50 + y);
            run_until("the page", || pixel(120, 200) == [0, 0xFF, 0]);
            compositor.click(50 + 700 - 18 - 60 - 8 - 17, 50 + 26);
            run_until("the menu", || pixel(560, 90) != [0, 0xFF, 0]);
            // Its first item, Count, has the focus as it opens.
            compositor.tap("Return");
            run_until("told the item picked", || app.with(|kit| kit.counted) == 1);
            run_until("the menu gone", || pixel(560, 90) == [0, 0xFF, 0]);
            // The square in the middle of the window, the page going on
            // under the toolbar.
            compositor.click(50 + 350, 50 + 250);
            run_until("the first press on the page told", || {
                app.with(|kit| kit.pressed) == 1
            });
        })
        .unwrap();
}

#[derive(Clone, Debug)]
enum Shown {
    Window(AppWindowMessage),
    Back,
    New,
}

struct Sided {
    window: AppWindow,
    list: bool,
    info: bool,
    open: bool,
    new: u32,
}

impl Component for Sided {
    type Message = Shown;

    fn update(&mut self, shown: Shown) {
        match shown {
            Shown::Window(message) => self.window.update(message),
            Shown::Back => self.open = false,
            Shown::New => self.new += 1,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Shown>> {
        let options = WindowOptions {
            title: "Sided".to_owned(),
            app_id: "org.example.Sided".to_owned(),
            size: (1000, 600),
            ..WindowOptions::default()
        };
        let side = empty().background(BLUE).expand();
        let page = || Page::new(empty().background(GREEN).expand()).title("Open");
        let body = if self.list {
            Body::list(side, self.open.then(page), Shown::Back)
        } else {
            Body::sidebar(side, page())
        }
        .shortcut("<Control>n", Shown::New);
        let body = if self.info {
            body.info(empty().background(RED).expand())
        } else {
            body
        };
        vec![
            self.window
                .window("main", options, body, Shown::Window, Shown::Back),
        ]
    }
}

fn sided(list: bool, info: bool, check: impl FnOnce(&meridian_testing::Compositor, &App<Sided>)) {
    let session = Session::builder().size(1200, 800).start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let display =
                Display::from_socket(compositor.connect()).expect("a connection to the session");
            let app = App::new(&display, |sender| Sided {
                window: AppWindow::new(&display, About::default(), &sender, Shown::Window),
                list,
                info,
                open: true,
                new: 0,
            });
            let mut id = None;
            run_until("the window", || {
                id = compositor
                    .windows()
                    .into_iter()
                    .find(|window| window.app_id == "org.example.Sided")
                    .map(|window| window.id);
                id.is_some()
            });
            compositor.move_window(id.expect("the window"), 50, 50);
            check(compositor, &app);
        })
        .expect("the test's own loop");
}

fn blue([red, green, blue]: [u8; 3]) -> bool {
    blue > red.saturating_add(60) && blue > green.saturating_add(60)
}

#[test]
fn a_sidebar_hides_by_its_key_and_floats_over_a_narrow_window() {
    sided(false, false, |compositor, app| {
        let side = |window: &meridian_testing::WindowInfo| {
            compositor
                .screenshot()
                .pixel(window.x + 100, window.y + 300)
        };
        let id = compositor.windows()[0].id;
        let at = compositor.window(id);
        run_until("the sidebar beside the page", || blue(side(&at)));
        compositor.tap("F9");
        run_until("the sidebar put away", || green(side(&at)));
        compositor.tap("F9");
        run_until("the sidebar back", || blue(side(&at)));
        // Its button is beside the main menu, last on a small capsule 4 in
        // from the end of the sidebar's top row, the panel a quarter of the
        // window wide and 5 in from its edge.
        let panel = (at.width / 4).clamp(200, 280);
        let button = (5 + panel - 4 - 3 - 28 - 14, 26);
        compositor.click(at.x + button.0, at.y + button.1);
        run_until("the sidebar put away by its button", || green(side(&at)));
        compositor.tap("F9");
        run_until("the sidebar back again", || blue(side(&at)));

        compositor.resize_window(id, 600, 600);
        run_until("narrow", || app.with(|sided| sided.window.narrow()));
        let at = compositor.window(id);
        run_until("the sidebar hidden", || green(side(&at)));
        compositor.tap("F9");
        run_until("the sidebar over the page", || blue(side(&at)));
        compositor.tap("Escape");
        run_until("the sidebar gone again", || !blue(side(&at)));
    });
}

fn red([red, green, blue]: [u8; 3]) -> bool {
    red > green.saturating_add(60) && red > blue.saturating_add(60)
}

#[test]
fn an_info_sidebar_docks_at_the_other_side_hides_by_its_key_and_floats_over_a_narrow_window() {
    sided(false, true, |compositor, app| {
        let id = compositor.windows()[0].id;
        let pixel = |x: i32, y: i32| {
            let at = compositor.window(id);
            compositor.screenshot().pixel(at.x + x, at.y + y)
        };
        let width = compositor.window(id).width;
        run_until("both sidebars beside the page", || {
            blue(pixel(100, 300)) && red(pixel(width - 100, 300)) && green(pixel(width / 2, 300))
        });
        compositor.tap("F8");
        run_until("the info sidebar put away", || {
            green(pixel(width - 100, 300))
        });
        assert!(blue(pixel(100, 300)), "the sidebar stays");
        compositor.tap("F8");
        run_until("the info sidebar back", || red(pixel(width - 100, 300)));

        compositor.resize_window(id, 600, 600);
        run_until("narrow", || app.with(|sided| sided.window.narrow()));
        run_until("the info sidebar hidden", || green(pixel(500, 300)));
        compositor.tap("F8");
        run_until("the info sidebar over the page", || red(pixel(500, 300)));
        compositor.tap("F9");
        run_until("the sidebar over the page in its place", || {
            blue(pixel(100, 300)) && !red(pixel(500, 300))
        });
        compositor.tap("Escape");
        run_until("both gone again", || {
            !blue(pixel(100, 300)) && !red(pixel(500, 300))
        });
    });
}

#[test]
fn a_list_is_a_narrow_windows_first_page_and_what_opens_goes_back_to_it_keeping_shortcuts() {
    sided(true, false, |compositor, app| {
        let id = compositor.windows()[0].id;
        let pixel = |x: i32, y: i32| {
            let at = compositor.window(id);
            compositor.screenshot().pixel(at.x + x, at.y + y)
        };
        run_until("the list beside what is open", || {
            blue(pixel(100, 300)) && green(pixel(700, 300))
        });
        compositor.resize_window(id, 600, 600);
        run_until("what is open over the list", || {
            app.with(|sided| sided.window.narrow()) && green(pixel(100, 300))
        });
        compositor.chord(&["Control_L", "n"]);
        run_until("the window's shortcut over the list", || {
            app.with(|sided| sided.new) == 1
        });
        compositor.tap("Escape");
        run_until("back at the list", || {
            !app.with(|sided| sided.open) && blue(pixel(100, 300))
        });
    });
}

struct Titled {
    window: AppWindow,
}

impl Component for Titled {
    type Message = AppWindowMessage;

    fn update(&mut self, message: AppWindowMessage) {
        self.window.update(message);
    }

    fn view(&self, _: &Context) -> Vec<Surface<AppWindowMessage>> {
        let options = WindowOptions {
            title: "Titled".to_owned(),
            app_id: "org.example.Titled".to_owned(),
            size: (400, 700),
            ..WindowOptions::default()
        };
        let page = Page::scrolled(empty().background(GREEN).min_size(0.0, 3000.0)).title("Titled");
        vec![self.window.window(
            "main",
            options,
            Body::page(page),
            |message| message,
            AppWindowMessage::Dismissed,
        )]
    }
}

fn dark_in(image: &meridian_testing::Image, (x, y): (i32, i32)) -> usize {
    (x..x + 150)
        .filter(|&x| image.pixel(x, y).iter().all(|&channel| channel < 110))
        .count()
}

#[test]
fn on_a_phone_a_page_opens_under_its_title_large_which_goes_onto_the_toolbar_scrolled_under_it() {
    let session = Session::builder()
        .size(412, 892)
        .device(DeviceType::Phone)
        .start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let display =
                Display::from_socket(compositor.connect()).expect("a connection to the session");
            let _app = App::new(&display, |sender| Titled {
                window: AppWindow::new(&display, About::default(), &sender, |message| message),
            });
            run_until("the window", || !compositor.windows().is_empty());
            let id = compositor.windows()[0].id;
            let shot = || (compositor.screenshot(), compositor.window(id));
            // The large title's row, 48 tall, is under the 52 tall toolbar;
            // the toolbar's own title is on its middle line.
            let rested = || {
                let (image, at) = shot();
                let large = (at.y + 52..at.y + 100).map(|y| dark_in(&image, (at.x + 12, y)));
                large.max().unwrap_or(0) > 10
                    && dark_in(&image, (at.x + 12, at.y + 26)) == 0
                    && green(image.pixel(at.x + 200, at.y + 110))
            };
            run_until("the page under its large title", rested);
            let at = compositor.window(id);
            compositor.move_pointer(at.x + 200, at.y + 400);
            compositor.scroll(0.0, 3.0);
            run_until("the title on the toolbar", || {
                let (image, at) = shot();
                (at.y + 14..at.y + 38).any(|y| dark_in(&image, (at.x + 12, y)) > 10)
            });
            compositor.scroll(0.0, -3.0);
            run_until("the large title back alone", rested);
        })
        .expect("the test's own loop");
}

#[derive(Clone, Debug)]
enum Pinning {
    Window(AppWindowMessage),
    Placed(Placed),
}

/// A tall green page with a blue strip pinned under its toolbar, and where
/// its scroll was last placed.
struct Pinned {
    window: AppWindow,
    placed: Option<Placed>,
}

impl Component for Pinned {
    type Message = Pinning;

    fn update(&mut self, pinning: Pinning) {
        match pinning {
            Pinning::Window(message) => self.window.update(message),
            Pinning::Placed(placed) => self.placed = Some(placed),
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Pinning>> {
        let options = WindowOptions {
            title: "Pinned".to_owned(),
            app_id: "org.example.Pinned".to_owned(),
            size: (500, 600),
            ..WindowOptions::default()
        };
        let page = Page::scrolled(empty().background(GREEN).min_size(0.0, 3000.0))
            .title("Pinned")
            .pinned(Some(empty().background(BLUE).min_size(0.0, 40.0)))
            .on_placed(Pinning::Placed);
        vec![self.window.window(
            "main",
            options,
            Body::page(page),
            Pinning::Window,
            Pinning::Window(AppWindowMessage::Dismissed),
        )]
    }
}

#[test]
fn a_page_keeps_a_view_pinned_under_its_toolbar_and_tells_where_its_scroll_is() {
    let session = Session::builder().size(1000, 800).start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let display =
                Display::from_socket(compositor.connect()).expect("a connection to the session");
            let app = App::new(&display, |sender| Pinned {
                window: AppWindow::new(&display, About::default(), &sender, Pinning::Window),
                placed: None,
            });
            run_until("the window", || !compositor.windows().is_empty());
            let id = compositor.windows()[0].id;
            let pixel = |x: i32, y: i32| {
                let at = compositor.window(id);
                compositor.screenshot().pixel(at.x + x, at.y + y)
            };
            // The toolbar is 52 tall; the strip is 40 under it.
            run_until("the strip under the toolbar", || {
                blue(pixel(250, 72)) && green(pixel(250, 300))
            });
            let placed = app.with(|pinned| pinned.placed).expect("the scroll placed");
            assert!(
                placed.height >= 590.0 && placed.width >= 490.0,
                "{placed:?}"
            );
            let at = compositor.window(id);
            compositor.move_pointer(at.x + 250, at.y + 400);
            compositor.scroll(0.0, 3.0);
            run_until("the strip still there scrolled", || {
                blue(pixel(250, 72)) && green(pixel(250, 300))
            });
        })
        .expect("the test's own loop");
}

struct Choosing {
    window: AppWindow,
}

impl Component for Choosing {
    type Message = AppWindowMessage;

    fn update(&mut self, message: AppWindowMessage) {
        self.window.update(message);
    }

    fn view(&self, _: &Context) -> Vec<Surface<AppWindowMessage>> {
        let options = WindowOptions {
            title: "Choosing".to_owned(),
            app_id: "org.example.Choosing".to_owned(),
            size: (500, 600),
            ..WindowOptions::default()
        };
        let content = column![
            empty().background(GREEN).min_size(0.0, 2000.0),
            empty().background(RED).min_size(0.0, 20.0),
        ];
        let page = Page::scrolled(content)
            .title("Choosing")
            .action_pill([PillAction::new("user-trash-symbolic", "Delete", None)]);
        vec![self.window.window(
            "main",
            options,
            Body::page(page),
            |message| message,
            AppWindowMessage::Dismissed,
        )]
    }
}

#[test]
fn the_end_of_a_page_scrolls_out_from_under_its_pill() {
    let session = Session::builder().size(1000, 800).start();
    let compositor = session.compositor();
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let display =
                Display::from_socket(compositor.connect()).expect("a connection to the session");
            let _app = App::new(&display, |sender| Choosing {
                window: AppWindow::new(&display, About::default(), &sender, |message| message),
            });
            run_until("the window", || !compositor.windows().is_empty());
            let id = compositor.windows()[0].id;
            let pixel = |x: i32, y: i32| {
                let at = compositor.window(id);
                compositor.screenshot().pixel(at.x + x, at.y + y)
            };
            run_until("the page", || green(pixel(250, 300)));
            let at = compositor.window(id);
            compositor.move_pointer(at.x + 250, at.y + 300);
            // The pill is 60 tall and 30 above the bottom: scrolled to its
            // end, the strip ends above it.
            run_until("the strip over the pill", || {
                compositor.scroll(0.0, 10.0);
                red(pixel(250, 600 - 90 - 10))
            });
        })
        .expect("the test's own loop");
}
