use meridian_testing::{Fake, Session, wait_until};
use meridian_toolkit::{
    Anchor, Component, Context, Crumb, Display, DragPhase, KeyboardInteractivity, Layer,
    LayerOptions, PillAction, Running, Surface, TabItem, Widget, WidgetInput, WidgetLayout,
    WidgetLook, action_pill, column, empty, index_bar, layer, list_section, navigation, path_bar,
    path_bar_with_menu, scroll, tab_bar, tab_bar_items, view_switcher,
};

const COLORS: [[f32; 4]; 3] = [
    [1.0, 0.0, 0.0, 1.0],
    [0.0, 1.0, 0.0, 1.0],
    [0.0, 0.0, 1.0, 1.0],
];

fn run_until(what: &str, mut done: impl FnMut() -> bool) {
    wait_until(what, || {
        crate::looping::turn();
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
            .map(|&color| empty().background(color).expand());
        vec![layer("stack", options(), navigation(stacked, |left| left))]
    }
}

#[test]
fn a_pushed_page_is_taken_back_by_its_button_and_by_escape() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Stacked { depth: 3 });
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
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Switched { chosen: 0 });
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
    Menu(usize),
    Dragged(usize, DragPhase),
    Over(usize),
    Detach(usize),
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
    crate::looping::on_loop(|| {
        let bare = compositor.screenshot().pixel(30, 20);
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Documents::default());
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
struct Menued {
    told: Vec<Tabbed>,
}

impl Component for Menued {
    type Message = Tabbed;

    fn update(&mut self, told: Tabbed) {
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Tabbed>> {
        let bar = tab_bar(["One", "Two", "Three"], 0, Tabbed::Show, Tabbed::Close)
            .menu(|at, _, _| Tabbed::Menu(at));
        vec![layer("tabs", options(), bar)]
    }
}

#[test]
fn a_secondary_press_on_a_tab_asks_for_its_menu() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let bare = compositor.screenshot().pixel(30, 20);
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Menued::default());
        run_until("the tabs", || compositor.screenshot().pixel(30, 20) != bare);
        compositor.right_click(30, 20);
        run_until("the tab's menu asked for", || {
            app.with(|menued| menued.told.clone()) == vec![Tabbed::Menu(0)]
        });
    })
    .unwrap();
}

#[derive(Default)]
struct Moved {
    told: Vec<Tabbed>,
}

impl Component for Moved {
    type Message = Tabbed;

    fn update(&mut self, told: Tabbed) {
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Tabbed>> {
        let bar = tab_bar(["One", "Two", "Three"], 0, Tabbed::Show, Tabbed::Close)
            .movable(Tabbed::Dragged, Tabbed::Over);
        vec![layer("tabs", options(), bar)]
    }
}

#[test]
fn a_tab_dragged_tells_where_among_the_tabs_it_is_carried() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let bare = compositor.screenshot().pixel(30, 20);
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Moved::default());
        let told = || app.with(|moved| moved.told.clone());
        run_until("the tabs", || compositor.screenshot().pixel(30, 20) != bare);
        compositor.press(30, 20);
        compositor.move_pointer(50, 20);
        compositor.move_pointer(390, 20);
        run_until("carried past the last", || {
            told().contains(&Tabbed::Over(3))
        });
        compositor.move_pointer(20, 20);
        run_until("carried before the first", || {
            told().last() == Some(&Tabbed::Over(0))
        });
        compositor.release();
        run_until("let go of", || {
            told().last() == Some(&Tabbed::Dragged(0, DragPhase::Ended))
        });
        assert_eq!(told().first(), Some(&Tabbed::Dragged(0, DragPhase::Began)));
        assert!(!told().contains(&Tabbed::Show(0)), "{:?}", told());
    })
    .unwrap();
}

struct Reordered {
    titles: Vec<&'static str>,
    dragged: Option<usize>,
    told: Vec<Tabbed>,
}

impl Component for Reordered {
    type Message = Tabbed;

    fn update(&mut self, told: Tabbed) {
        match told {
            Tabbed::Dragged(at, DragPhase::Began) => self.dragged = Some(at),
            Tabbed::Over(before) => {
                if let Some(now) = self.dragged {
                    let to = if before > now { before - 1 } else { before };
                    let title = self.titles.remove(now);
                    self.titles.insert(to, title);
                    self.dragged = Some(to);
                }
            }
            _ => {}
        }
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Tabbed>> {
        let bar = tab_bar(self.titles.clone(), 0, Tabbed::Show, Tabbed::Close)
            .movable(Tabbed::Dragged, Tabbed::Over)
            .detach(Tabbed::Detach);
        vec![layer("tabs", options(), bar)]
    }
}

#[test]
fn a_tab_moved_along_its_bar_stays_on_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let bare = compositor.screenshot().pixel(30, 20);
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Reordered {
            titles: vec!["One", "Two", "Three"],
            dragged: None,
            told: Vec::new(),
        });
        let told = || app.with(|reordered| reordered.told.clone());
        run_until("the tabs", || compositor.screenshot().pixel(30, 20) != bare);
        compositor.press(30, 20);
        for x in (50..=390).step_by(20) {
            compositor.move_pointer(x, 20);
        }
        run_until("carried past the last", || {
            told().contains(&Tabbed::Over(3))
        });
        compositor.release();
        run_until("let go of", || {
            told().last() == Some(&Tabbed::Dragged(0, DragPhase::Ended))
        });
        assert!(
            !told().iter().any(|told| matches!(told, Tabbed::Detach(_))),
            "{:?}",
            told()
        );
        assert_eq!(
            app.with(|reordered| reordered.titles.clone()),
            ["Two", "Three", "One"]
        );
    })
    .unwrap();
}

struct KeyedReordered {
    tabs: Vec<(&'static str, u64)>,
    dragged: Option<usize>,
    told: Vec<Tabbed>,
}

impl Component for KeyedReordered {
    type Message = Tabbed;

    fn update(&mut self, told: Tabbed) {
        match told {
            Tabbed::Dragged(at, DragPhase::Began) => self.dragged = Some(at),
            Tabbed::Dragged(_, DragPhase::Ended | DragPhase::Refused) => self.dragged = None,
            Tabbed::Over(before) => {
                if let Some(now) = self.dragged {
                    let to = if before > now { before - 1 } else { before };
                    if to != now {
                        let tab = self.tabs.remove(now);
                        self.tabs.insert(to, tab);
                        self.dragged = Some(to);
                    }
                }
            }
            _ => {}
        }
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Tabbed>> {
        let items = self
            .tabs
            .iter()
            .map(|&(title, id)| TabItem::new(title).key(id));
        let bar = tab_bar_items(items, 0, Tabbed::Show, Tabbed::Close)
            .movable(Tabbed::Dragged, Tabbed::Over)
            .dragged(self.dragged)
            .detach(Tabbed::Detach);
        vec![layer("tabs", options(), bar)]
    }
}

#[test]
fn a_keyed_recessed_tab_reorders_live_and_delivers_drag_end() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let bare = compositor.screenshot().pixel(30, 20);
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| KeyedReordered {
            tabs: vec![("One", 1), ("Two", 2), ("Three", 3)],
            dragged: None,
            told: Vec::new(),
        });
        let told = || app.with(|reordered| reordered.told.clone());
        run_until("the tabs", || compositor.screenshot().pixel(30, 20) != bare);
        compositor.press(30, 20);
        for x in (50..=390).step_by(20) {
            compositor.move_pointer(x, 20);
        }
        run_until("carried past the last", || {
            told().contains(&Tabbed::Over(3))
        });
        assert_eq!(app.with(|r| r.dragged), Some(2));
        compositor.release();
        run_until("let go of", || {
            told().last() == Some(&Tabbed::Dragged(0, DragPhase::Ended))
        });
        assert_eq!(app.with(|r| r.dragged), None);
        assert_eq!(
            app.with(|r| r.tabs.iter().map(|&(t, _)| t).collect::<Vec<_>>()),
            ["Two", "Three", "One"]
        );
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

#[derive(Default)]
struct LocatedMenu {
    asked: Vec<usize>,
}

impl Component for LocatedMenu {
    type Message = usize;

    fn update(&mut self, at: usize) {
        self.asked.push(at);
    }

    fn view(&self, _: &Context) -> Vec<Surface<usize>> {
        let crumbs = ["Home", "Documents"]
            .into_iter()
            .map(|name| Crumb {
                icon: None,
                name: name.to_owned(),
                open: usize::MAX,
            })
            .collect();
        vec![layer(
            "path",
            options(),
            path_bar_with_menu(crumbs, |at, _, _| at),
        )]
    }
}

#[test]
fn a_secondary_press_on_a_step_asks_for_its_menu() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let bare = compositor.screenshot().pixel(30, 20);
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| LocatedMenu::default());
        run_until("the path", || compositor.screenshot().pixel(30, 20) != bare);
        compositor.right_click(30, 20);
        run_until("the first step's menu asked for", || {
            app.with(|located| located.asked.clone()) == [0]
        });
    })
    .unwrap();
}

#[test]
fn a_step_of_the_path_is_opened() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let bare = compositor.screenshot().pixel(200, 150);
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Located::default());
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
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Indexed::default());
        // Ten marks 16 high in the middle of 300: from 70 to 230. The
        // first's glyph lies somewhere in its mark, whatever the font.
        run_until("the letters", || {
            let shot = compositor.screenshot();
            let backdrop = shot.pixel(390, 20);
            (380..400).any(|x| (70..86).any(|y| shot.pixel(x, y) != backdrop))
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

struct Chosen {
    width: u32,
    pressed: Vec<&'static str>,
}

impl Component for Chosen {
    type Message = &'static str;

    fn update(&mut self, pressed: &'static str) {
        self.pressed.push(pressed);
    }

    fn view(&self, _: &Context) -> Vec<Surface<&'static str>> {
        let pill = action_pill([
            PillAction::new("send-to-symbolic", "Share", Some("share")),
            PillAction::new("list-add-symbolic", "Merge", None),
            PillAction::new("user-trash-symbolic", "Delete", Some("delete")).destructive(),
        ]);
        let options = LayerOptions {
            size: (self.width, 600),
            ..options()
        };
        vec![layer("pill", options, pill)]
    }
}

fn pill_pressed(width: u32, at: &[(i32, i32)], told: usize) -> Vec<&'static str> {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let bare = compositor.screenshot();
        let display = Display::from_socket(compositor.connect()).expect("the session's display");
        let app = Running::new(&display, |_| Chosen {
            width,
            pressed: Vec::new(),
        });
        let (x, y) = (
            i32::try_from(width / 2).expect("a surface's width"),
            600 - 30 - 30,
        );
        run_until("the pill", || {
            compositor.screenshot().pixel(x, y) != bare.pixel(x, y)
        });
        for &(x, y) in at {
            compositor.click(x, y);
        }
        run_until("the actions", || {
            app.with(|chosen| chosen.pressed.len()) == told
        });
        app.with(|chosen| chosen.pressed.clone())
    })
    .expect("the thread's own loop")
}

#[test]
fn the_actions_on_what_is_chosen_spread_along_the_bottom_of_a_narrow_window() {
    // 14 from each side and 10 inside its ends, the pill's three actions
    // share 312 of 360; its middle is 30 above the bottom and 30 more.
    let middle = 600 - 30 - 30;
    let told = pill_pressed(360, &[(76, middle), (180, middle), (284, middle)], 2);
    assert_eq!(told, ["share", "delete"]);
}

#[test]
fn the_pill_keeps_to_its_width_in_the_middle_of_a_wide_window() {
    // 420 wide in the middle of 800: from 190 to 610, its actions a third
    // of the 400 inside its ends each.
    let middle = 600 - 30 - 30;
    let told = pill_pressed(
        800,
        &[(100, middle), (200 + 66, middle), (610 - 76, middle)],
        2,
    );
    assert_eq!(told, ["share", "delete"]);
}

struct Headed {
    pressed: Vec<&'static str>,
}

impl Component for Headed {
    type Message = &'static str;

    fn update(&mut self, pressed: &'static str) {
        self.pressed.push(pressed);
    }

    fn view(&self, _: &Context) -> Vec<Surface<&'static str>> {
        let part = |heading: [f32; 4], name: &'static str| {
            let rows = (0..20).map(|row| {
                let shade = if row % 2 == 0 { COLORS[1] } else { COLORS[2] };
                empty()
                    .background(shade)
                    .min_size(0.0, 50.0)
                    .on_press("row")
                    .key(row)
            });
            column![
                empty()
                    .background(heading)
                    .min_size(0.0, 40.0)
                    .sticky()
                    .on_press(name)
                    .key("heading"),
                column(rows).key("rows"),
            ]
        };
        let list = column![
            empty()
                .background([0.5, 0.5, 0.5, 1.0])
                .min_size(0.0, 100.0),
            part(COLORS[0], "first").key(0),
            part([1.0, 1.0, 0.0, 1.0], "second").key(1),
        ];
        let options = LayerOptions {
            size: (300, 400),
            ..options()
        };
        vec![layer(
            "list",
            options,
            scroll(meridian_toolkit::Axis::Down, list),
        )]
    }
}

#[test]
fn a_parts_heading_stays_at_the_top_of_the_list_until_the_next_part_comes() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let app = Running::new(&display, |_| Headed {
            pressed: Vec::new(),
        });
        let top = || compositor.screenshot().pixel(150, 20);
        run_until("the list", || {
            top() == [0x80, 0x80, 0x80] || top() == [0x7F, 0x7F, 0x7F]
        });
        compositor.move_pointer(150, 200);
        run_until("the first heading at the top", || {
            compositor.scroll(0.0, 1.0);
            top() == [0xFF, 0, 0]
        });
        // Its rows go on under it.
        for _ in 0..5 {
            compositor.scroll(0.0, 1.0);
        }
        run_until("rows under the heading", || {
            compositor.screenshot().pixel(150, 60) != [0xFF, 0, 0] && top() == [0xFF, 0, 0]
        });
        compositor.click(150, 20);
        run_until("the heading pressed", || {
            !app.with(|headed| headed.pressed.is_empty())
        });
        assert_eq!(app.with(|headed| headed.pressed.clone()), ["first"]);
        run_until("the second heading at the top", || {
            compositor.scroll(0.0, 3.0);
            top() == [0xFF, 0xFF, 0]
        });
    })
    .unwrap();
}

struct Sections;

impl Component for Sections {
    type Message = ();

    fn update(&mut self, (): ()) {}

    fn view(&self, _: &Context) -> Vec<Surface<()>> {
        let section = |title: &str| {
            let rows =
                (0..20).map(|row| empty().background(COLORS[1]).min_size(0.0, 50.0).key(row));
            list_section(title, rows).key(title.to_owned())
        };
        let options = LayerOptions {
            size: (300, 400),
            ..options()
        };
        vec![layer(
            "sections",
            options,
            scroll(
                meridian_toolkit::Axis::Down,
                column![section("A"), section("B")],
            ),
        )]
    }
}

#[test]
fn a_sections_heading_hides_the_rows_going_by_under_it() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let display = Display::from_socket(compositor.connect()).unwrap();
        let _app = Running::new(&display, |_| Sections);
        let green = [0, 0xFF, 0];
        let pixel = |y| compositor.screenshot().pixel(150, y);
        run_until("the first rows", || pixel(100) == green);
        let heading = pixel(20);
        assert_ne!(heading, green);
        compositor.move_pointer(150, 200);
        for _ in 0..5 {
            compositor.scroll(0.0, 1.0);
        }
        run_until("rows scrolled under the heading", || {
            pixel(20) == heading && pixel(60) == green && pixel(100) == green
        });
    })
    .unwrap();
}
