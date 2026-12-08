use meridian_testing::{Session, wait_until};
use std::cell::Cell;

use meridian_toolkit::{
    About, App, AppWindow, AppWindowMessage, Axis, Body, ButtonLayout, Component, Context, Display,
    MenuItem, Page, PillAction, Placed, Program, Running, Surface, Widget, WidgetInput,
    WidgetLayout, WidgetLook, WindowOptions, column, empty, icon_button, lazy_grid, overlay,
    scroll, style::Choices, windowed::Windowed,
};

const GREEN: [f32; 4] = [0.0, 1.0, 0.0, 1.0];
const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

fn run_until(what: &str, mut done: impl FnMut() -> bool) {
    wait_until(what, || {
        crate::looping::turn();
        done()
    });
}

#[derive(Clone, Debug)]
enum Told {
    Close,
    Typed(String),
    Counted,
    Pressed,
}

struct Kit {
    closes: usize,
    typed: String,
    counting: bool,
    counted: usize,
    pressed: usize,
}

fn kit(display: &Display, counting: bool) -> Running<Windowed<Kit>> {
    let about = About {
        icon: "org.example.Kit".to_owned(),
        name: "Kit".to_owned(),
        version: "1.0".to_owned(),
        ..About::default()
    };
    let app = Program::new("org.example.Kit")
        .name("Kit")
        .size(700, 500)
        .about(about)
        .show_on(display, |_, _| Kit {
            closes: 0,
            typed: String::new(),
            counting,
            counted: 0,
            pressed: 0,
        });
    // The buttons at the right, whatever the settings of the user the
    // tests run as say.
    app.with(|windowed| {
        windowed.send_window_message(AppWindowMessage::Layout(ButtonLayout::parse(
            "appmenu:minimize,maximize,close",
        )));
    });
    app
}

impl App for Kit {
    type Message = Told;

    fn update(&mut self, told: Told) {
        match told {
            Told::Close => self.closes += 1,
            Told::Typed(text) => self.typed.push_str(&text),
            Told::Counted => self.counted += 1,
            Told::Pressed => self.pressed += 1,
        }
    }

    fn body(&self, _: &Context) -> Body<Told> {
        let square = self.counting.then(|| {
            empty()
                .min_size(60.0, 40.0)
                .background(RED)
                .on_press(Told::Pressed)
                .center()
        });
        let page = Page::new(overlay![empty().background(GREEN).expand(), ..square].expand())
            .under_toolbar();
        let menu = if self.counting {
            vec![vec![MenuItem::new("Count", Told::Counted)]]
        } else {
            Vec::new()
        };
        Body::page(page)
            .menu(menu)
            .keys(|keystroke| {
                let held = keystroke.modifiers;
                (keystroke.pressed && !held.control && !held.alt && !keystroke.text.is_empty())
                    .then(|| Told::Typed(keystroke.text.clone()))
            })
            .on_close(Told::Close)
    }
}

fn green([red, green, blue]: [u8; 3]) -> bool {
    green > red.saturating_add(60) && green > blue.saturating_add(60)
}

#[test]
fn an_app_window_closes_by_its_button_and_keys_and_shows_its_shortcuts_and_about() {
    let session = Session::builder().size(1000, 700).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = kit(&display, false);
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
            app.with(|shown| shown.app().typed == "42")
        });

        compositor.chord(&["Control_L", "w"]);
        compositor.chord(&["Control_L", "q"]);
        run_until("closed by its keys", || {
            app.with(|shown| shown.app().closes) == 2
        });
        // The window's buttons end its toolbar, 44 tall at the default corner
        // size, close last: a circle 14 wide, 18 in from the window's edge.
        let close = (700 - 18 - 7, 22);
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
        run_until("closed by its button", || {
            app.with(|shown| shown.app().closes) == 3
        });

        compositor.chord(&["Control_L", "Shift_L", "slash"]);
        run_until("the shortcuts shown", || {
            pixel(30, 200) != [0, 0xFF, 0] && !green(pixel(120, 200))
        });
        compositor.tap("Escape");
        run_until("the shortcuts gone", || pixel(120, 200) == [0, 0xFF, 0]);

        // The window menu's button, 28 wide, 3 into its pill, before the
        // window's three buttons, 60 wide, and the room between them.
        compositor.click(50 + 700 - 18 - 60 - 8 - 17, 50 + 22);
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
fn a_press_after_an_item_of_the_apps_own_was_picked_in_the_window_menu_goes_through() {
    let session = Session::builder().size(1000, 700).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = kit(&display, true);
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
        // The toolbar has no ground of its own: over its pills, 5 in from
        // its top at the default corner size, the page shows.
        assert_eq!(pixel(120, 2), [0, 0xFF, 0], "the page round the pills");
        compositor.click(50 + 700 - 18 - 60 - 8 - 17, 50 + 22);
        run_until("the menu", || pixel(560, 90) != [0, 0xFF, 0]);
        // Its first item, Count, has the focus as it opens.
        compositor.tap("Return");
        run_until("told the item picked", || {
            app.with(|shown| shown.app().counted) == 1
        });
        run_until("the menu gone", || pixel(560, 90) == [0, 0xFF, 0]);
        // The square in the middle of the window, the page going on
        // under the toolbar.
        compositor.click(50 + 350, 50 + 250);
        run_until("the first press on the page told", || {
            app.with(|shown| shown.app().pressed) == 1
        });
    })
    .unwrap();
}

#[test]
fn f10_opens_the_window_menu_with_its_first_item_ready() {
    let session = Session::builder().size(1000, 700).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = kit(&display, true);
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
        // In the menu's button, under its dots.
        let button = || pixel(700 - 18 - 60 - 8 - 17, 26 + 9);
        let resting = button();
        compositor.tap("F10");
        run_until("the menu", || pixel(560, 90) != [0, 0xFF, 0]);
        run_until("its button pressed while it is open", || {
            button()
                .iter()
                .zip(resting)
                .all(|(&open, rest)| open + 10 < rest)
        });
        // Count's row, beside its name, against About's: the keyboard
        // opened the menu, so the focus on its first item shows.
        run_until("its first item shown focused", || {
            pixel(660, 60)
                .iter()
                .zip(pixel(660, 135))
                .all(|(&count, about)| count + 8 < about)
        });
        // Its first item, Count, has the focus as it opens.
        compositor.tap("Return");
        run_until("told the item picked", || {
            app.with(|shown| shown.app().counted) == 1
        });
        run_until("its button at rest once it closes", || button() == resting);
    })
    .unwrap();
}

struct Crowded {
    counted: usize,
}

impl App for Crowded {
    type Message = Told;

    fn update(&mut self, told: Told) {
        if let Told::Counted = told {
            self.counted += 1;
        }
    }

    fn body(&self, _: &Context) -> Body<Told> {
        let page = Page::new(empty().background(GREEN).expand())
            .title("A title long enough to want its room")
            .action(icon_button("edit-copy-symbolic", "Copy").on_press(Told::Pressed))
            .action(icon_button("edit-cut-symbolic", "Cut").on_press(Told::Pressed))
            .action(icon_button("list-add-symbolic", "Count").on_press(Told::Counted));
        Body::page(page).on_close(Told::Close)
    }
}

#[test]
fn an_action_the_toolbar_has_no_room_for_is_in_the_window_menu() {
    let session = Session::builder().size(1000, 700).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Program::new("org.example.Crowded")
            .name("Crowded")
            .size(450, 400)
            .show_on(&display, |_, _| Crowded { counted: 0 });
        app.with(|windowed| {
            windowed.send_window_message(AppWindowMessage::Layout(ButtonLayout::parse(
                "appmenu:minimize,maximize,close",
            )));
        });
        run_until("the window", || {
            compositor
                .windows()
                .into_iter()
                .any(|window| window.app_id == "org.example.Crowded")
        });
        // The last action left first: the menu's first item, focused as
        // the keys open it.
        run_until("told it left", || {
            compositor.tap("F10");
            crate::looping::turn();
            compositor.tap("Return");
            crate::looping::turn();
            app.with(|shown| shown.app().counted) > 0
        });
    })
    .unwrap();
}

#[test]
fn a_letter_in_a_menu_moves_to_the_item_it_starts() {
    let session = Session::builder().size(1000, 700).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = kit(&display, true);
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
        let green = |[red, green, blue]: [u8; 3]| green > 200 && red < 100 && blue < 100;
        run_until("the page", || pixel(120, 200) == [0, 0xFF, 0]);
        compositor.tap("F10");
        run_until("the menu", || pixel(560, 90) != [0, 0xFF, 0]);
        compositor.tap("a");
        compositor.tap("Return");
        run_until("about shown", || {
            let beside = pixel(120, 200);
            !green(pixel(350, 200)) && green(beside) && beside != [0, 0xFF, 0]
        });
        assert_eq!(app.with(|shown| shown.app().counted), 0);
    })
    .unwrap();
}

#[derive(Clone, Debug)]
enum Shown {
    Back,
    New,
    SidePressed,
}

struct Sided {
    list: bool,
    info: bool,
    corner_scale: f32,
    open: bool,
    new: u32,
    side_pressed: u32,
    narrow: Cell<bool>,
}

impl App for Sided {
    type Message = Shown;

    fn update(&mut self, shown: Shown) {
        match shown {
            Shown::Back => self.open = false,
            Shown::New => self.new += 1,
            Shown::SidePressed => self.side_pressed += 1,
        }
    }

    fn choices(&self, session: Choices) -> Choices {
        Choices {
            corner_scale: self.corner_scale,
            ..session
        }
    }

    fn body(&self, cx: &Context) -> Body<Shown> {
        self.narrow.set(cx.narrow());
        let side = empty()
            .background(BLUE)
            .expand()
            .shortcut("<Control>m", Shown::SidePressed);
        let page = || Page::new(empty().background(GREEN).expand()).title("Open");
        let body = if self.list {
            Body::list(side, self.open.then(page), Shown::Back)
        } else {
            Body::sidebar(side, page())
        }
        .shortcut("<Control>n", Shown::New);
        if self.info {
            body.info(empty().background(RED).expand())
        } else {
            body
        }
    }
}

fn sided(
    list: bool,
    info: bool,
    check: impl FnOnce(&meridian_testing::Compositor, &Running<Windowed<Sided>>),
) {
    sided_rounded(list, info, 1.0, check);
}

fn sided_touched(check: impl FnOnce(&meridian_testing::Compositor, &Running<Windowed<Sided>>)) {
    sided_in(false, false, 1.0, true, check);
}

fn sided_rounded(
    list: bool,
    info: bool,
    corner_scale: f32,
    check: impl FnOnce(&meridian_testing::Compositor, &Running<Windowed<Sided>>),
) {
    sided_in(list, info, corner_scale, false, check);
}

fn sided_in(
    list: bool,
    info: bool,
    corner_scale: f32,
    touchscreen: bool,
    check: impl FnOnce(&meridian_testing::Compositor, &Running<Windowed<Sided>>),
) {
    let session = Session::builder().size(1200, 800).start();
    let compositor = session.compositor();
    compositor.fake(meridian_testing::Fake::Touchscreen(touchscreen));
    crate::looping::on_loop(|| {
        let display =
            Display::from_socket(compositor.connect()).expect("a connection to the session");
        let app = Program::new("org.example.Sided")
            .size(1000, 600)
            .show_on(&display, |_, _| Sided {
                list,
                info,
                corner_scale,
                open: true,
                new: 0,
                side_pressed: 0,
                narrow: Cell::new(false),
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
        // The window menu's button, 28 wide, 3 into its pill, before the
        // window's three buttons, 60 wide, 18 in from the toolbar's end, and
        // the room between them; Hide Sidebar, its first item, has the focus
        // as it opens.
        compositor.click(at.x + at.width - 18 - 60 - 8 - 17, at.y + 26);
        run_until("the menu", || {
            !green(
                compositor
                    .screenshot()
                    .pixel(at.x + at.width - 100, at.y + 70),
            )
        });
        compositor.tap("Return");
        run_until("the sidebar put away from the window menu", || {
            green(side(&at))
        });
        compositor.tap("F9");
        run_until("the sidebar back again", || blue(side(&at)));

        compositor.resize_window(id, 560, 600);
        run_until("narrow", || app.with(|shown| shown.app().narrow.get()));
        let at = compositor.window(id);
        run_until("the sidebar hidden", || green(side(&at)));
        compositor.tap("F9");
        run_until("the sidebar over the page", || blue(side(&at)));
        compositor.tap("Escape");
        run_until("the sidebar gone again", || !blue(side(&at)));
    });
}

#[test]
fn a_narrow_window_s_toolbar_has_a_button_bringing_the_sidebar_over_the_page() {
    sided(false, false, |compositor, app| {
        let id = compositor.windows()[0].id;
        compositor.resize_window(id, 560, 600);
        run_until("narrow", || app.with(|shown| shown.app().narrow.get()));
        let at = compositor.window(id);
        let side = || compositor.screenshot().pixel(at.x + 100, at.y + 300);
        run_until("the sidebar hidden", || green(side()));
        // The button, alone on its pill, at the toolbar's start.
        compositor.click(at.x + 26, at.y + 26);
        run_until("the sidebar over the page", || blue(side()));
    });
}

#[test]
fn a_finger_swiped_in_from_a_narrow_window_s_start_brings_the_sidebar_and_swiped_back_puts_it_away()
{
    sided_touched(|compositor, app| {
        let id = compositor.windows()[0].id;
        compositor.resize_window(id, 560, 600);
        run_until("narrow", || app.with(|shown| shown.app().narrow.get()));
        let at = compositor.window(id);
        let side = || compositor.screenshot().pixel(at.x + 100, at.y + 300);
        run_until("the sidebar hidden", || green(side()));

        // Used by touch from the tap on; the edge takes a finger once the
        // app has been described for touch, which a commit need not show.
        compositor.tap_touch(at.x + 300, at.y + 300);
        let row = at.y + 300;
        run_until("the sidebar over the page", || {
            compositor.touch_drag(&[((at.x + 6, row), (at.x + 200, row))], false);
            compositor.settle();
            blue(side())
        });
        // Ctrl+N, counted once the app has had all that came before it.
        let heard = || {
            let new = app.with(|shown| shown.app().new);
            compositor.chord(&["Control_L", "n"]);
            run_until("Ctrl+N", || app.with(|shown| shown.app().new) > new);
            compositor.settle();
        };
        compositor.move_pointer(at.x + 200, row);
        compositor.settle();
        compositor.drag((at.x + 200, row), (at.x + 20, row));
        let pressed = app.with(|shown| shown.app().side_pressed);
        compositor.chord(&["Control_L", "m"]);
        run_until("Ctrl+M", || {
            app.with(|shown| shown.app().side_pressed) > pressed
        });
        compositor.settle();
        assert!(blue(side()), "the sidebar dragged across by the pointer");
        compositor.touch_drag(&[((at.x + 200, row), (at.x + 20, row))], false);
        run_until("the sidebar swiped away", || !blue(side()));

        compositor.move_pointer(at.x + 300, row);
        compositor.settle();
        compositor.drag((at.x + 6, row), (at.x + 200, row));
        heard();
        assert!(!blue(side()), "a pointer drag from the edge");
    });
}

#[test]
fn a_docked_sidebar_casts_a_shadow_on_the_page_beside_it() {
    sided(false, false, |compositor, _| {
        let at = compositor.window(compositor.windows()[0].id);
        let y = at.y + 300;
        run_until("the sidebar", || {
            blue(compositor.screenshot().pixel(at.x + 100, y))
        });
        compositor.settle();
        let image = compositor.screenshot();
        let edge = (at.x + 100..at.x + at.width)
            .find(|&x| !blue(image.pixel(x, y)))
            .expect("the sidebar's end");
        let light = |x: i32| image.pixel(x, y).iter().map(|&c| u32::from(c)).sum::<u32>();
        assert!(
            light(edge + 3) + 3 <= light(edge + 60),
            "the page darker just beside the sidebar at {edge}"
        );
    });
}

#[test]
fn the_window_menu_shows_the_sidebar_and_the_details_on_a_narrow_window() {
    sided(false, true, |compositor, app| {
        let id = compositor.windows()[0].id;
        // Both sidebars docked keep the window wider than 560 at first; once
        // the info sidebar floats it narrows past SPLIT_WIDTH.
        run_until("narrow at 560 wide", || {
            compositor.resize_window(id, 560, 600);
            app.with(|shown| shown.app().narrow.get()) && compositor.window(id).width == 560
        });
        let at = compositor.window(id);
        let pixel = |x: i32| compositor.screenshot().pixel(at.x + x, at.y + 300);
        run_until("both sidebars hidden", || {
            green(pixel(100)) && green(pixel(460))
        });
        // Show Sidebar, then Show Details, under the page's items.
        compositor.tap("F10");
        compositor.tap("Return");
        run_until("the sidebar over the page", || blue(pixel(100)));
        compositor.tap("Escape");
        run_until("the sidebar gone", || green(pixel(100)));
        compositor.tap("F10");
        compositor.tap("Down");
        compositor.tap("Return");
        run_until("the details over the page", || red(pixel(460)));
    });
}

#[test]
fn the_side_panel_floats_as_far_in_as_the_corners_are_round() {
    for (corner_scale, inset) in [(0.0, 3), (1.0, 5), (2.0, 10)] {
        sided_rounded(false, false, corner_scale, |compositor, _| {
            let at = compositor.window(compositor.windows()[0].id);
            let side = |x| compositor.screenshot().pixel(at.x + x, at.y + 300);
            run_until("the sidebar", || blue(side(inset + 1)));
            assert!(
                !blue(side(inset - 1)),
                "the panel {inset} in at {corner_scale}"
            );
        });
    }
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

        // Both sidebars docked keep the window wider than 560 at first; once
        // the info sidebar floats it narrows past SPLIT_WIDTH and the left one floats too.
        run_until("narrow at 560 wide", || {
            compositor.resize_window(id, 560, 600);
            app.with(|shown| shown.app().narrow.get()) && compositor.window(id).width == 560
        });
        run_until("the info sidebar hidden", || green(pixel(460, 300)));
        compositor.tap("F8");
        run_until("the info sidebar over the page", || red(pixel(460, 300)));
        compositor.tap("F9");
        run_until("the sidebar over the page in its place", || {
            blue(pixel(100, 300)) && !red(pixel(460, 300))
        });
        compositor.tap("Escape");
        run_until("both gone again", || {
            !blue(pixel(100, 300)) && !red(pixel(460, 300))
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
        compositor.resize_window(id, 560, 600);
        run_until("what is open over the list", || {
            app.with(|shown| shown.app().narrow.get()) && green(pixel(100, 300))
        });
        compositor.chord(&["Control_L", "n"]);
        run_until("the window's shortcut over the list", || {
            app.with(|shown| shown.app().new) == 1
        });
        compositor.tap("Escape");
        run_until("back at the list", || {
            !app.with(|shown| shown.app().open) && blue(pixel(100, 300))
        });
    });
}

fn toolbar_text(
    image: &meridian_testing::Image,
    at: &meridian_testing::WindowInfo,
    x: i32,
) -> usize {
    (at.y + 14..at.y + 38)
        .map(|y| dark_in(image, (at.x + x, y)))
        .max()
        .unwrap_or(0)
}

#[test]
fn a_page_is_titled_in_the_middle_of_its_toolbar() {
    sided(false, false, |compositor, _| {
        let id = compositor.windows()[0].id;
        let at = compositor.window(id);
        let side = || compositor.screenshot().pixel(at.x + 100, at.y + 300);
        // The window is 1000 wide: its middle, and the middle of the page
        // beside the docked sidebar, 250 wide.
        let middle = || toolbar_text(&compositor.screenshot(), &at, 425);
        let beside = || toolbar_text(&compositor.screenshot(), &at, 550);
        run_until(
            "the title in the middle of the page beside the sidebar",
            || blue(side()) && beside() > 10 && middle() == 0,
        );
        compositor.tap("F9");
        run_until("the title in the middle of the window", || {
            green(side()) && middle() > 10 && beside() == 0
        });
        assert_eq!(
            toolbar_text(&compositor.screenshot(), &at, 60),
            0,
            "nothing is written after the sidebar button"
        );
    });
}

struct Finding {
    found: String,
}

impl App for Finding {
    type Message = String;

    fn update(&mut self, found: String) {
        self.found = found;
    }

    fn body(&self, _: &Context) -> Body<String> {
        let field = meridian_toolkit::entry(&self.found)
            .on_input(|text| text)
            .key("find");
        Body::page(Page::new(empty().background(GREEN).expand()).middle(field))
    }
}

#[test]
fn a_page_focuses_a_field_in_its_toolbar_by_the_key_it_gave_it() {
    let session = Session::builder().size(1000, 700).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display =
            Display::from_socket(compositor.connect()).expect("a connection to the session");
        let app =
            Program::new("org.example.Finding")
                .size(700, 500)
                .show_on(&display, |sender, _| {
                    sender.focus_typing("find");
                    Finding {
                        found: String::new(),
                    }
                });
        run_until("the window", || !compositor.windows().is_empty());
        let id = compositor.windows()[0].id;
        let at = compositor.window(id);
        run_until("the page", || {
            compositor.screenshot().pixel(at.x + 120, at.y + 200) == [0, 0xFF, 0]
        });
        compositor.type_text("abc");
        run_until("typed into the field", || {
            app.with(|shown| shown.app().found == "abc")
        });
    })
    .unwrap();
}

struct Climbing;

impl App for Climbing {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn body(&self, _: &Context) -> Body<()> {
        let button = |icon, name| meridian_toolkit::icon_button(icon, name).on_press(());
        Body::page(
            Page::new(empty().background(GREEN).expand())
                .under_toolbar()
                .leading(button("go-previous-symbolic", "Back"))
                .leading(button("go-next-symbolic", "Forward"))
                .up(button("go-up-symbolic", "Parent Folder")),
        )
    }
}

#[test]
fn a_page_puts_up_on_a_pill_apart_from_its_history() {
    let session = Session::builder().size(1000, 700).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display =
            Display::from_socket(compositor.connect()).expect("a connection to the session");
        let _app = Program::new("org.example.Climbing")
            .size(700, 500)
            .show_on(&display, |_, _| Climbing);
        run_until("the window", || !compositor.windows().is_empty());
        let id = compositor.windows()[0].id;
        let at = compositor.window(id);
        run_until("the page", || {
            compositor.screenshot().pixel(at.x + 120, at.y + 200) == [0, 0xFF, 0]
        });
        // Along the middle of the toolbar's first 300 pixels, each pill is a
        // stretch the page does not show through, the page round it green
        // under its shadow.
        let image = compositor.screenshot();
        let pills = (at.x..at.x + 300)
            .map(|x| {
                let [red, green, _] = image.pixel(x, at.y + 26);
                red > 50 || green < 200
            })
            .collect::<Vec<_>>()
            .windows(2)
            .filter(|pair| !pair[0] && pair[1])
            .count();
        assert_eq!(pills, 2, "Back and Forward on one pill, Up on another");
    })
    .unwrap();
}

fn dark_in(image: &meridian_testing::Image, (x, y): (i32, i32)) -> usize {
    (x..x + 150)
        .filter(|&x| image.pixel(x, y).iter().all(|&channel| channel < 110))
        .count()
}

/// A tall green page with a blue strip pinned under its toolbar, and where
/// its scroll was last placed.
struct Pinned {
    placed: Option<Placed>,
}

impl App for Pinned {
    type Message = Placed;

    fn update(&mut self, placed: Placed) {
        self.placed = Some(placed);
    }

    fn body(&self, _: &Context) -> Body<Placed> {
        let page = Page::scrolled(empty().background(GREEN).min_size(0.0, 3000.0))
            .title("Pinned")
            .pinned(Some(empty().background(BLUE).min_size(0.0, 40.0)))
            .on_placed(|placed| placed);
        Body::page(page)
    }
}

#[test]
fn a_page_keeps_a_view_pinned_under_its_toolbar_and_tells_where_its_scroll_is() {
    let session = Session::builder().size(1000, 800).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display =
            Display::from_socket(compositor.connect()).expect("a connection to the session");
        let app = Program::new("org.example.Pinned")
            .size(500, 600)
            .show_on(&display, |_, _| Pinned { placed: None });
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
        let placed = app
            .with(|shown| shown.app().placed)
            .expect("the scroll placed");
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

struct Choosing;

impl App for Choosing {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn body(&self, _: &Context) -> Body<()> {
        let content = column![
            empty().background(GREEN).min_size(0.0, 2000.0),
            empty().background(RED).min_size(0.0, 20.0),
        ];
        let page = Page::scrolled(content)
            .title("Choosing")
            .action_pill([PillAction::new("user-trash-symbolic", "Delete", None)]);
        Body::page(page)
    }
}

#[test]
fn the_end_of_a_page_scrolls_out_from_under_its_pill() {
    let session = Session::builder().size(1000, 800).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display =
            Display::from_socket(compositor.connect()).expect("a connection to the session");
        let _app = Program::new("org.example.Choosing")
            .size(500, 600)
            .show_on(&display, |_, _| Choosing);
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

#[test]
fn a_page_scrolled_up_fades_out_at_its_toolbar_and_shows_nothing_under_it() {
    let session = Session::builder().size(1000, 800).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display =
            Display::from_socket(compositor.connect()).expect("a connection to the session");
        let _app = Program::new("org.example.Choosing")
            .size(500, 600)
            .show_on(&display, |_, _| Choosing);
        run_until("the window", || !compositor.windows().is_empty());
        let id = compositor.windows()[0].id;
        let pixel = |x: i32, y: i32| {
            let at = compositor.window(id);
            compositor.screenshot().pixel(at.x + x, at.y + y)
        };
        run_until("the page", || green(pixel(100, 300)));
        let at = compositor.window(id);
        compositor.move_pointer(at.x + 250, at.y + 300);
        compositor.scroll(0.0, 3.0);
        // The toolbar is 52 tall, the fade 16 under it.
        run_until("the page scrolled", || {
            green(pixel(100, 52 + 16 + 4)) && pixel(100, 52 + 4) != pixel(100, 52 + 16 + 4)
        });
        let under = pixel(100, 30);
        assert!(!green(under), "the page under the toolbar: {under:?}");
    })
    .expect("the test's own loop");
}

#[derive(Clone, Debug)]
enum Sub {
    Open,
    Back,
    Picked,
}

#[derive(Default)]
struct Nested {
    open: bool,
    picked: usize,
    backs: usize,
}

impl App for Nested {
    type Message = Sub;

    fn update(&mut self, told: Sub) {
        match told {
            Sub::Open => self.open = true,
            Sub::Back => {
                self.open = false;
                self.backs += 1;
            }
            Sub::Picked => self.picked += 1,
        }
    }

    fn body(&self, _: &Context) -> Body<Sub> {
        let page = Page::new(empty().background(GREEN).expand())
            .menu(vec![MenuItem::new("More", Sub::Open).opens_submenu()]);
        let page = if self.open {
            page.submenu(
                "More",
                Sub::Back,
                vec![vec![MenuItem::new("Deep", Sub::Picked)]],
            )
        } else {
            page
        };
        Body::page(page)
    }
}

#[test]
fn an_item_of_the_window_menu_opens_its_submenu_in_its_place_and_the_menu_stays_open() {
    let session = Session::builder().size(1000, 700).start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Program::new("org.example.Nested")
            .name("Nested")
            .size(700, 500)
            .show_on(&display, |_, _| Nested::default());
        app.with(|windowed| {
            windowed.send_window_message(AppWindowMessage::Layout(ButtonLayout::parse(
                "appmenu:minimize,maximize,close",
            )));
        });
        run_until("the window", || !compositor.windows().is_empty());
        let id = compositor.windows()[0].id;
        compositor.move_window(id, 50, 50);
        let at = compositor.window(id);
        run_until("the page", || {
            green(compositor.screenshot().pixel(at.x + 120, at.y + 200))
        });
        // The window menu's button, as in the sidebar's test; More, its
        // first item, has the focus as it opens.
        compositor.click(at.x + at.width - 18 - 60 - 8 - 17, at.y + 26);
        run_until("the menu", || {
            !green(
                compositor
                    .screenshot()
                    .pixel(at.x + at.width - 100, at.y + 70),
            )
        });
        compositor.tap("Return");
        run_until("the submenu", || app.with(|shown| shown.app().open));
        // The item going back has the focus; Deep is under it, in a menu
        // still open.
        compositor.tap("Down");
        compositor.tap("Return");
        run_until("Deep picked", || app.with(|shown| shown.app().picked == 1));
        run_until("the menu closed, told as going back", || {
            app.with(|shown| !shown.app().open && shown.app().backs == 1)
        });
    })
    .expect("the test's own loop");
}

struct Banded {
    bands: Vec<Vec<usize>>,
}

impl App for Banded {
    type Message = Vec<usize>;

    fn update(&mut self, cells: Vec<usize>) {
        self.bands.push(cells);
    }

    fn body(&self, _: &Context) -> Body<Vec<usize>> {
        let grid = lazy_grid(4, 2, (120.0, 120.0), |_| empty().background(BLUE))
            .on_band(|band| band.cells);
        Body::sidebar(
            empty().background(GREEN).expand(),
            Page::new(
                scroll(Axis::Down, grid)
                    .expand()
                    .on_secondary_press(|_, _| Vec::new()),
            )
            .title("Banded"),
        )
    }
}

#[test]
fn a_band_drawn_on_a_page_from_under_its_items_covers_them_and_leaves_the_window_be() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Program::new("org.example.Banded")
            .size(700, 500)
            .show_on(&display, |_, _| Banded { bands: Vec::new() });
        let mut id = None;
        run_until("the window", || {
            id = compositor
                .windows()
                .into_iter()
                .find(|window| window.app_id == "org.example.Banded")
                .map(|window| window.id);
            id.is_some()
        });
        let id = id.expect("the window");
        compositor.move_window(id, 50, 50);
        compositor.settle();
        let at = compositor.window(id);
        // From the page's empty lower part up over the two cells, which
        // sit under the toolbar at the page's start, past the shade a
        // sidebar over a narrow window would cast, hidden.
        compositor.drag((at.x + 500, at.y + 400), (at.x + 60, at.y + 100));
        run_until("a band over both cells", || {
            app.with(|shown| {
                shown
                    .app()
                    .bands
                    .last()
                    .is_some_and(|cells| cells == &[0, 1])
            })
        });
        let moved = compositor.window(id);
        assert_eq!((moved.x, moved.y), (at.x, at.y), "the window stays");
    })
    .unwrap();
}

#[test]
fn component_window_skips_view_rebuilds_on_same_breakpoint_resizes() {
    #[derive(Clone)]
    enum Msg {
        Window(AppWindowMessage),
        Close,
    }

    struct Direct {
        window: AppWindow,
        views: Cell<usize>,
        last_size: Option<(f32, f32)>,
    }

    impl Component for Direct {
        type Message = Msg;

        fn update(&mut self, message: Msg) {
            let _ = self.update_changed(message);
        }

        fn update_changed(&mut self, message: Msg) -> bool {
            match message {
                Msg::Window(msg) => {
                    if let AppWindowMessage::Sized(w, h) = msg {
                        self.last_size = Some((w, h));
                    }
                    self.window.update_changed(msg)
                }
                Msg::Close => true,
            }
        }

        fn view(&self, cx: &Context) -> Vec<Surface<Msg>> {
            self.views.set(self.views.get() + 1);
            let options = WindowOptions {
                app_id: "org.example.DirectResize".to_owned(),
                size: (700, 500),
                ..WindowOptions::default()
            };
            vec![self.window.window(
                "main",
                options,
                Body::page(Page::new(empty().background(GREEN).expand()).title("Direct")),
                Msg::Window,
                Msg::Close,
                cx.style().corner_scale,
            )]
        }
    }

    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).expect("connect");
        let app = Running::new(&display, |sender| Direct {
            window: AppWindow::new(Some(&display), About::default(), &sender, Msg::Window),
            views: Cell::new(0),
            last_size: None,
        });
        let mut id = None;
        run_until("direct window mapped and sized", || {
            id = compositor
                .windows()
                .into_iter()
                .find(|w| w.app_id == "org.example.DirectResize")
                .map(|w| w.id);
            id.is_some() && app.with(|c| c.last_size == Some((700.0, 500.0)))
        });
        let id = id.expect("window id");
        let baseline_views = app.with(|c| c.views.get());

        for (w, h) in [(820, 540), (900, 560)] {
            compositor.resize_window(id, w, h);
            run_until("same-breakpoint resize applied", || {
                app.with(|c| c.last_size == Some((w as f32, h as f32)))
            });
        }
        assert_eq!(
            app.with(|c| c.views.get()),
            baseline_views,
            "same-breakpoint resizes must not trigger Component::view()"
        );

        compositor.resize_window(id, 500, 560);
        run_until("narrow breakpoint rebuilds view", || {
            app.with(|c| c.window.narrow() && c.views.get() > baseline_views)
        });
    })
    .expect("on_loop");
}
