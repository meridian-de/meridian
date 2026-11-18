//! Search in a session of its own with two installed apps, by itself and
//! over the overview, driven with the keys a person types. The apps leave a
//! line in a file of their own each time they start.

use std::{fs, path::PathBuf, time::Duration};

use meridian_config::groups::{self, DeviceType, Mobile};
use meridian_testing::{
    Client, Fake, Image, KeyAction, Rect, Session, SessionBuilder, TouchAction, Window, WindowId,
    wait_until,
};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const ALPHA: &str = "org.example.Alpha";
const BETA: &str = "org.example.Beta";
const GAMMA: &str = "org.example.Gamma";

fn launches_path(session: &Session) -> PathBuf {
    session.directory().join("state/meridian/launches.json")
}

fn launched(session: &Session, app: &str) -> PathBuf {
    session.directory().join(format!("{app}.launched"))
}

struct Searching {
    session: Session,
    _shell: Client,
}

fn install(session: &Session, app: &str, command: &str, more: &str) {
    let applications = session.directory().join("data/applications");
    fs::create_dir_all(&applications).expect("the applications directory");
    fs::write(
        applications.join(format!("{app}.desktop")),
        format!(
            "[Desktop Entry]\nType=Application\nName={app}\n\
             Exec=sh -c \"{command}\" {app} %u\nIcon=application-x-executable\n{more}"
        ),
    )
    .expect("the app installed");
}

impl Searching {
    fn start() -> Self {
        Self::start_in(Session::builder())
    }

    fn start_in(builder: SessionBuilder) -> Self {
        Self::start_with(builder, &[], false)
    }

    fn own_apps(builder: SessionBuilder) -> Self {
        Self::start_with(builder, &[(GAMMA, "Categories=Game;\n")], true)
    }

    fn start_with(builder: SessionBuilder, more: &[(&str, &str)], own_only: bool) -> Self {
        let session = builder.size(1280, 800).dark().start();
        for (app, entry) in [(ALPHA, ""), (BETA, "")].iter().chain(more) {
            install(
                &session,
                app,
                &format!("echo >> {}", launched(&session, app).display()),
                entry,
            );
        }
        let mut command = session.command(SHELL);
        if own_only {
            command.env("XDG_DATA_DIRS", session.directory().join("data"));
        }
        let shell = session.client(command);
        let bus = session.session_bus();
        let connection = bus.connect();
        wait_until("the shell on the bus", || {
            bus.has_owner(&connection, "org.meridian.Shell")
        });
        session.compositor().settle();
        Self {
            session,
            _shell: shell,
        }
    }

    fn open(&self) -> Rect {
        self.session.compositor().chord(&["Super_L", "x"]);
        self.wait_card()
    }

    fn browse(&self) -> Rect {
        self.session.compositor().chord(&["Super_L", "a"]);
        wait_until("the apps shown", || {
            self.field().is_some_and(|card| card.height > 300)
        });
        self.wait_card()
    }

    fn wait_card(&self) -> Rect {
        wait_until("the card shown", || self.field_shown());
        self.session.compositor().settle();
        self.field().expect("a card")
    }

    fn open_overview(&self) {
        let compositor = self.session.compositor();
        compositor.key("Super_L", KeyAction::Tap);
        wait_until("the overview open", || compositor.overview_shown());
    }

    fn field_shown(&self) -> bool {
        self.field().is_some()
    }

    fn field(&self) -> Option<Rect> {
        let image = self.session.compositor().screenshot();
        let on_card = |x: i32, y: i32| {
            let [red, green, blue] = image.pixel(x, y);
            (40..=95).contains(&red) || u16::from(green.min(blue)) > u16::from(red) + 30
        };
        let column = 840;
        let top = (40..700).find(|&y| on_card(column, y))?;
        let bottom = (top..700).find(|&y| !on_card(column, y))?;
        // Across the field's middle rows: a card one field tall is curved
        // all the way down its sides.
        let rows = top + 20..top + 35;
        let left = rows
            .clone()
            .filter_map(|row| (0..column).find(|&x| on_card(x, row)))
            .min()?;
        let right = rows
            .filter_map(|row| (column..1280).rfind(|&x| on_card(x, row)))
            .max()?;
        Some(Rect {
            x: left,
            y: top,
            width: right - left + 1,
            height: bottom - top,
        })
    }

    fn typed(&self, text: &str) -> Rect {
        self.session.compositor().type_text(text);
        self.wait_card()
    }

    fn launches(&self, app: &str) -> usize {
        fs::read_to_string(launched(&self.session, app)).map_or(0, |text| text.lines().count())
    }

    /// Whether `app` is pinned to the desktop dock.
    fn pinned(&self, app: &str) -> bool {
        let pinned = self.session.config().get::<groups::Dock>().favorite_apps;
        pinned.contains(&format!("{app}.desktop"))
    }

    fn launches_kept(&self) -> serde_json::Value {
        fs::read_to_string(launches_path(&self.session))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn start_first(&self, text: &str) {
        let compositor = self.session.compositor();
        self.open_overview();
        compositor.type_text(text);
        compositor.key("Return", KeyAction::Tap);
        wait_until("the overview to close", || !compositor.overview_shown());
    }
}

#[test]
fn an_app_typed_for_is_started_with_enter_and_the_overview_closes() {
    let searching = Searching::start();
    searching.start_first("beta");
    wait_until("Beta to start", || searching.launches(BETA) == 1);
    assert_eq!(searching.launches(ALPHA), 0);
    let kept = searching.launches_kept();
    assert_eq!(kept["starts"][format!("{BETA}.desktop")], 1, "{kept}");
}

#[test]
fn apps_found_alike_come_in_the_order_of_how_often_they_were_started() {
    let searching = Searching::start();
    searching.start_first("beta");
    wait_until("Beta to start", || searching.launches(BETA) == 1);
    searching.start_first("beta");
    wait_until("Beta to start again", || searching.launches(BETA) == 2);
    searching.start_first("alpha");
    wait_until("Alpha to start", || searching.launches(ALPHA) == 1);
    // Alpha was started last, Beta more often.
    searching.start_first("org.example");
    wait_until("Beta to start from the one search", || {
        searching.launches(BETA) == 3
    });
    assert_eq!(searching.launches(ALPHA), 1);
}

#[test]
fn escape_ends_the_search_and_a_second_one_closes_the_overview() {
    let searching = Searching::start();
    let compositor = searching.session.compositor();
    searching.open_overview();
    compositor.type_text("bet");
    compositor.key("Escape", KeyAction::Tap);
    compositor.settle();
    assert!(
        compositor.overview_shown(),
        "the first Escape ends the search"
    );
    // Typing starts a search again, and Return finds nothing to start.
    compositor.type_text("zzzz");
    compositor.key("Return", KeyAction::Tap);
    compositor.settle();
    assert!(compositor.overview_shown(), "nothing found to start");
    compositor.key("Escape", KeyAction::Tap);
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the overview to close", || !compositor.overview_shown());
    assert_eq!(searching.launches(BETA), 0);
}

#[test]
fn a_sum_typed_is_copied_with_enter() {
    let searching = Searching::start();
    searching.start_first("2+3*4");
    wait_until("the sum on the clipboard", || {
        let mut paste = searching.session.command("wl-paste");
        paste.arg("--no-newline");
        paste.output().is_ok_and(|pasted| pasted.stdout == b"14")
    });
}

#[test]
fn emptying_the_field_takes_it_away_and_typing_brings_it_back() {
    let searching = Searching::start();
    let compositor = searching.session.compositor();
    searching.open_overview();
    compositor.type_text("bet");
    wait_until("the field shown", || searching.field_shown());
    for _ in 0..3 {
        compositor.key("BackSpace", KeyAction::Tap);
    }
    wait_until("the field gone", || !searching.field_shown());
    assert!(compositor.overview_shown());
    compositor.type_text("beta");
    wait_until("the field shown again", || searching.field_shown());
    compositor.key("Return", KeyAction::Tap);
    wait_until("Beta to start", || searching.launches(BETA) == 1);
    wait_until("the overview to close", || !compositor.overview_shown());
}

#[test]
fn keys_typed_as_the_field_empties_are_not_lost() {
    let searching = Searching::start();
    let compositor = searching.session.compositor();
    searching.open_overview();
    compositor.type_text("x");
    compositor.key("BackSpace", KeyAction::Tap);
    compositor.type_text("beta");
    compositor.key("Return", KeyAction::Tap);
    wait_until("Beta to start", || searching.launches(BETA) == 1);
    assert_eq!(searching.launches(ALPHA), 0);
}

#[test]
fn one_escape_closes_the_overview_once_the_field_is_emptied() {
    let searching = Searching::start();
    let compositor = searching.session.compositor();
    searching.open_overview();
    compositor.type_text("b");
    wait_until("the field shown", || searching.field_shown());
    compositor.key("BackSpace", KeyAction::Tap);
    wait_until("the field gone", || !searching.field_shown());
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the overview to close", || !compositor.overview_shown());
}

#[test]
fn the_card_is_as_wide_for_a_short_query_as_for_many_results() {
    let searching = Searching::start();
    searching.open_overview();
    let short = searching.typed("beta");
    let compositor = searching.session.compositor();
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the field gone", || !searching.field_shown());
    let long = searching.typed("e");
    assert!(long.height > short.height, "{long:?} after {short:?}");
    assert_eq!((short.x, short.width), (long.x, long.width));
}

#[test]
fn a_click_beside_the_card_is_the_overviews() {
    let searching = Searching::start();
    searching.open_overview();
    let card = searching.typed("e");
    searching
        .session
        .compositor()
        .click(card.x - 30, card.y + card.height / 2);
    wait_until("the click ending the search", || !searching.field_shown());
    assert!(searching.session.compositor().overview_shown());
}

#[test]
fn a_window_is_found_over_the_overview_too() {
    let searching = Searching::start();
    let (_ducks, _other, ducks) = ducks_behind(&searching);
    searching.start_first("ducks");
    wait_until("the window found in front", || {
        searching.session.compositor().window(ducks).focused
    });
}

#[test]
fn the_shortcut_opens_only_a_field_and_closes_it_again() {
    let searching = Searching::start();
    let card = searching.open();
    assert!((50..70).contains(&card.height), "{card:?}");
    assert_eq!(card.width, 680);
    assert_eq!(card.x + card.width / 2, 640, "in the middle");
    searching.session.compositor().chord(&["Super_L", "x"]);
    wait_until("the card gone", || !searching.field_shown());
}

#[test]
fn the_card_grows_down_over_what_is_found_and_closes_over_it_again() {
    let searching = Searching::start();
    let bare = searching.open();
    let one = searching.typed("beta");
    assert!(one.height > bare.height + 40, "{one:?} after {bare:?}");
    assert_eq!((one.x, one.y, one.width), (bare.x, bare.y, bare.width));
    let compositor = searching.session.compositor();
    for _ in 0..4 {
        compositor.key("BackSpace", KeyAction::Tap);
    }
    wait_until("only the field again", || {
        searching.field().is_some_and(|card| card == bare)
    });
    // More found than shows at once: no taller than eight rows.
    let many = searching.typed("e");
    assert!(
        (380..460).contains(&many.height),
        "eight rows under the field: {many:?}"
    );
}

#[test]
fn an_app_found_is_started_with_enter_and_the_card_goes() {
    let searching = Searching::start();
    searching.open();
    searching.typed("beta");
    searching.session.compositor().key("Return", KeyAction::Tap);
    wait_until("Beta to start", || searching.launches(BETA) == 1);
    wait_until("the card gone", || !searching.field_shown());
    assert_eq!(searching.launches(ALPHA), 0);
    assert_eq!(
        searching.launches_kept()["recent"],
        serde_json::json!([format!("{BETA}.desktop")])
    );
}

#[test]
fn the_arrows_choose_among_what_is_found() {
    let searching = Searching::start();
    searching.open();
    searching.typed("org.example");
    let compositor = searching.session.compositor();
    compositor.key("Down", KeyAction::Tap);
    compositor.key("Up", KeyAction::Tap);
    compositor.key("Down", KeyAction::Tap);
    compositor.key("Return", KeyAction::Tap);
    wait_until("Beta to start", || searching.launches(BETA) == 1);
    assert_eq!(searching.launches(ALPHA), 0);
}

#[test]
fn a_click_on_a_row_opens_it() {
    let searching = Searching::start();
    searching.open();
    let card = searching.typed("org.example");
    // The second row under the field.
    searching
        .session
        .compositor()
        .click(card.x + 200, card.y + 56 + 8 + 44 + 22);
    wait_until("Beta to start", || searching.launches(BETA) == 1);
    wait_until("the card gone", || !searching.field_shown());
    assert_eq!(searching.launches(ALPHA), 0);
}

const MENU_FIRST: i32 = 43;
const MENU_NEXT: i32 = 44;
const MENU_RULE: i32 = 9;

fn row_menu(searching: &Searching, text: &str) -> (i32, i32) {
    searching.open();
    let card = searching.typed(text);
    let at = (card.x + 200, card.y + 56 + 8 + 22);
    let compositor = searching.session.compositor();
    compositor.right_click(at.0, at.1);
    compositor.settle();
    at
}

#[test]
fn the_menu_of_an_app_s_row_has_what_its_entry_offers() {
    let searching = Searching::start();
    let greeted = searching.session.directory().join("greeted");
    install(
        &searching.session,
        "org.example.Greeter",
        "true",
        &format!(
            "Actions=greet;\n\n[Desktop Action greet]\nName=Greet\n\
             Exec=sh -c \"echo >> {}\"\n",
            greeted.display()
        ),
    );
    let (x, y) = row_menu(&searching, "greeter");
    // Past Open, and New Window.
    searching
        .session
        .compositor()
        .click(x + 60, y + MENU_FIRST + 2 * MENU_NEXT + MENU_RULE);
    wait_until("the app's own action run", || greeted.exists());
    wait_until("the card gone", || !searching.field_shown());
}

#[test]
fn an_app_is_pinned_to_the_dock_from_its_row_s_menu() {
    let searching = Searching::start();
    let (x, y) = row_menu(&searching, "beta");
    // Past Open, and New Window.
    searching
        .session
        .compositor()
        .click(x + 60, y + MENU_FIRST + 2 * MENU_NEXT + 2 * MENU_RULE);
    wait_until("Beta pinned", || searching.pinned(BETA));
    assert!(searching.field_shown(), "pinning closed the card");
    assert_eq!(searching.launches(BETA), 0);
}

/// On a Mobile display an app pinned from Search goes into that display's
/// own dock, not the desktop dock's.
#[test]
fn an_app_pinned_from_search_on_a_mobile_display_goes_into_its_dock() {
    let searching = mobile();
    let compositor = searching.session.compositor();
    compositor.chord(&["Super_L", "x"]);
    wait_until("the sheet", || sheet(&searching).is_some());
    compositor.settle();
    compositor.type_text("beta");
    compositor.settle();
    let (x, y) = ONLY_ONE;
    compositor.right_click(x, y);
    compositor.settle();
    // With no room under the row, the menu opens over it, Pin to Dock last.
    compositor.click(x + 60, y - 27);
    wait_until("Beta in the Mobile dock", || {
        (searching
            .session
            .config()
            .get::<meridian_config::groups::MobileHome>()
            .dock_apps)
            .is_some_and(|apps| apps.contains(&format!("{BETA}.desktop")))
    });
    assert!(!searching.pinned(BETA), "pinned to the desktop dock");
}

#[test]
fn escape_closes_a_row_s_menu_and_leaves_the_card_open() {
    let searching = Searching::start();
    let compositor = searching.session.compositor();
    searching.open();
    let card = searching.typed("beta");
    let before = compositor.screenshot();
    let (x, y) = (card.x + 200, card.y + 56 + 8 + 22);
    let under = (x + 60, y + MENU_FIRST + MENU_NEXT + MENU_RULE);
    let on_menu = || {
        let now = compositor.screenshot();
        (0..10).any(|dx| now.pixel(under.0 + dx, under.1) != before.pixel(under.0 + dx, under.1))
    };
    compositor.right_click(x, y);
    wait_until("the menu open", on_menu);
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the menu closed", || !on_menu());
    compositor.settle();
    assert!(searching.field_shown(), "Escape closed the card too");
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the card gone", || !searching.field_shown());
}

fn unlike(image: &Image, first: (i32, i32), second: (i32, i32), size: i32) -> usize {
    (0..size)
        .flat_map(|dy| (0..size).map(move |dx| (dx, dy)))
        .filter(|&(dx, dy)| {
            let one = image.pixel(first.0 + dx, first.1 + dy);
            let other = image.pixel(second.0 + dx, second.1 + dy);
            one.iter().zip(other).any(|(a, b)| a.abs_diff(b) > 24)
        })
        .count()
}

#[test]
fn a_sandboxed_app_is_marked_after_its_name() {
    let searching = Searching::start();
    install(
        &searching.session,
        "org.example.Crate",
        "true",
        "X-Flatpak=org.example.Crate\n",
    );
    let compositor = searching.session.compositor();
    compositor.move_pointer(4, 796);
    searching.open();
    let card = searching.typed("org.example");
    // Beta's row and Crate's under it, the two after the chosen one: the
    // same icon, and past the end of either name only Crate's mark.
    let icon = |row: i32| (card.x + 20, card.y + 56 + 8 + 44 * row + 8);
    let past_name = |(x, y): (i32, i32)| (x + 160, y);
    wait_until("Crate marked after its name", || {
        let image = compositor.screenshot();
        let (plain, sandboxed) = (icon(1), icon(2));
        unlike(&image, plain, sandboxed, 28) == 0
            && unlike(&image, past_name(plain), past_name(sandboxed), 28) > 20
    });
}

#[test]
fn a_sum_typed_is_worked_out_and_copied() {
    let searching = Searching::start();
    searching.open();
    searching.typed("12*3+4");
    searching.session.compositor().key("Return", KeyAction::Tap);
    wait_until("the card gone", || !searching.field_shown());
    wait_until("the result on the clipboard", || {
        let mut paste = searching.session.command("wl-paste");
        paste.arg("--no-newline");
        paste.output().is_ok_and(|pasted| pasted.stdout == b"40")
    });
}

fn ducks_behind(searching: &Searching) -> (Window, Window, WindowId) {
    let compositor = searching.session.compositor();
    let ducks_window = Window::open(compositor, "Notes about ducks");
    let ducks = compositor.wait_window("ducks").id;
    let other = Window::open(compositor, "Something else");
    compositor.wait_window("Something");
    wait_until("the other window in front", || {
        !compositor.window(ducks).focused
    });
    (ducks_window, other, ducks)
}

#[test]
fn an_open_window_is_found_by_its_title_and_brought_forward() {
    let searching = Searching::start();
    let (_ducks, _other, ducks) = ducks_behind(&searching);
    searching.open();
    searching.typed("ducks");
    let compositor = searching.session.compositor();
    compositor.key("Return", KeyAction::Tap);
    wait_until("the window found in front", || {
        compositor.window(ducks).focused
    });
    wait_until("the card gone", || !searching.field_shown());
}

#[test]
fn windows_are_not_searched_when_turned_off() {
    let searching = Searching::start_in(
        Session::builder().config::<groups::Search>(|search| search.open_windows = false),
    );
    let (_ducks, _other, ducks) = ducks_behind(&searching);
    searching.open();
    searching.typed("ducks");
    let compositor = searching.session.compositor();
    compositor.key("Return", KeyAction::Tap);
    compositor.settle();
    assert!(searching.field_shown(), "nothing found to open");
    assert!(!compositor.window(ducks).focused);
}

#[test]
fn a_page_of_settings_is_found_and_opened() {
    let searching = Searching::start();
    let opened = searching.session.directory().join("settings-page");
    install(
        &searching.session,
        "org.meridian.Settings",
        &format!("echo $1 >> {}", opened.display()),
        "",
    );
    searching.open();
    searching.typed("window rules");
    searching.session.compositor().key("Return", KeyAction::Tap);
    wait_until("Settings opened at Window Rules", || {
        fs::read_to_string(&opened).is_ok_and(|pages| pages == "window-rules\n")
    });
    wait_until("the card gone", || !searching.field_shown());
}

#[test]
fn a_page_of_settings_is_found_by_a_row_on_it() {
    let searching = Searching::start();
    let opened = searching.session.directory().join("settings-page");
    install(
        &searching.session,
        "org.meridian.Settings",
        &format!("echo $1 >> {}", opened.display()),
        "",
    );
    searching.open();
    searching.typed("tap to wake");
    searching.session.compositor().key("Return", KeyAction::Tap);
    wait_until("Settings opened at Power", || {
        fs::read_to_string(&opened).is_ok_and(|pages| pages == "power\n")
    });
}

#[test]
fn the_mobile_layout_s_page_is_not_found_without_a_mobile_display() {
    let searching = Searching::start();
    let opened = searching.session.directory().join("settings-page");
    install(
        &searching.session,
        "org.meridian.Settings",
        &format!("echo $1 >> {}", opened.display()),
        "",
    );
    searching.open();
    searching.typed("home grid");
    let compositor = searching.session.compositor();
    compositor.key("Return", KeyAction::Tap);
    compositor.settle();
    assert!(searching.field_shown(), "a page opened");
    assert!(!opened.exists());
}

#[test]
fn escape_and_a_click_beside_the_card_close_it() {
    let searching = Searching::start();
    let compositor = searching.session.compositor();
    searching.open();
    searching.typed("beta");
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the card gone with Escape", || !searching.field_shown());
    let card = searching.open();
    assert!(
        card.height < 70,
        "opened with what was typed before: {card:?}"
    );
    compositor.click(card.x - 60, card.y + 20);
    wait_until("the card gone with a click", || !searching.field_shown());
    assert_eq!(searching.launches(BETA), 0);
}

const CHIPS_DOWN: i32 = 54 + 2 + 15;
const TILES_DOWN: i32 = 54 + 44 + 1 + 34 + 50;
const TILE_IN: i32 = 18 + 46;

#[test]
fn the_apps_open_on_the_card_three_quarters_as_tall_as_it_is_wide() {
    let searching = Searching::own_apps(Session::builder());
    let card = searching.browse();
    assert_eq!(card.width, 680, "{card:?}");
    assert!((505..=515).contains(&card.height), "{card:?}");
    assert_eq!(card.x + card.width / 2, 640, "in the middle");
    searching.session.compositor().chord(&["Super_L", "a"]);
    wait_until("the card gone", || !searching.field_shown());
}

#[test]
fn the_field_is_where_search_has_it() {
    let searching = Searching::own_apps(Session::builder());
    let apps = searching.browse();
    let compositor = searching.session.compositor();
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the card gone", || !searching.field_shown());
    let search = searching.open();
    assert_eq!(
        (search.x, search.y, search.width),
        (apps.x, apps.y, apps.width)
    );
}

#[test]
fn the_arrows_move_across_the_sections_and_enter_starts_the_app() {
    let searching = Searching::own_apps(Session::builder());
    searching.browse();
    let compositor = searching.session.compositor();
    for key in ["Down", "Right", "Right", "Return"] {
        compositor.key(key, KeyAction::Tap);
    }
    wait_until("Beta started", || searching.launches(BETA) == 1);
    wait_until("the card gone", || !searching.field_shown());
    assert_eq!(searching.launches(ALPHA) + searching.launches(GAMMA), 0);
}

#[test]
fn a_chip_shows_its_section_alone() {
    let searching = Searching::own_apps(Session::builder());
    let card = searching.browse();
    let compositor = searching.session.compositor();
    // Past the chip of all the sections.
    compositor.click(card.x + 90, card.y + CHIPS_DOWN);
    compositor.settle();
    for key in ["Down", "Right", "Return"] {
        compositor.key(key, KeyAction::Tap);
    }
    wait_until("Gamma started", || searching.launches(GAMMA) == 1);
    assert_eq!(searching.launches(ALPHA), 0);
}

#[test]
fn a_click_on_a_tile_starts_its_app() {
    let searching = Searching::own_apps(Session::builder());
    let card = searching.browse();
    searching
        .session
        .compositor()
        .click(card.x + TILE_IN, card.y + TILES_DOWN);
    wait_until("Gamma started", || searching.launches(GAMMA) == 1);
    wait_until("the card gone", || !searching.field_shown());
}

#[test]
fn typing_while_browsing_lists_what_is_found_at_the_same_height() {
    let searching = Searching::own_apps(Session::builder());
    let apps = searching.browse();
    let found = searching.typed("beta");
    assert_eq!(found, apps);
    searching.session.compositor().key("Return", KeyAction::Tap);
    wait_until("Beta started", || searching.launches(BETA) == 1);
}

const TILE_MENU_THIRD: i32 = 190;

#[test]
fn a_tile_s_menu_pins_its_app_to_the_dock() {
    let searching = Searching::own_apps(Session::builder());
    let card = searching.browse();
    let compositor = searching.session.compositor();
    let tile = (card.x + TILE_IN, card.y + TILES_DOWN);
    compositor.right_click(tile.0, tile.1);
    compositor.settle();
    compositor.click(tile.0, tile.1 + TILE_MENU_THIRD);
    wait_until("Gamma pinned", || searching.pinned(GAMMA));
    assert!(searching.field_shown(), "the card went");
}

const FIELD_ROW: i32 = 150;

fn animated() -> Searching {
    Searching::start_in(Session::builder().animated(0.25))
}

#[test]
fn the_card_opens_over_its_rows_from_the_field_down() {
    let searching = animated();
    let bare = searching.open();
    let compositor = searching.session.compositor();
    compositor.type_text("e");
    let mut heights = Vec::new();
    wait_until("the card as tall as eight rows", || {
        let Some(card) = searching.field() else {
            return false;
        };
        assert_eq!((card.x, card.y, card.width), (bare.x, bare.y, bare.width));
        heights.push(card.height);
        card.height > 380
    });
    assert!(
        heights.windows(2).all(|pair| pair[0] <= pair[1]),
        "it went back on its way: {heights:?}"
    );
    assert!(
        heights
            .iter()
            .any(|&height| height > bare.height + 20 && height < 360),
        "it was never part of the way: {heights:?}"
    );
    // Closing over them again, by as much a way.
    compositor.key("BackSpace", KeyAction::Tap);
    let mut closing = Vec::new();
    wait_until("only the field again", || {
        let height = searching.field().map_or(0, |card| card.height);
        closing.push(height);
        height == bare.height
    });
    assert!(
        closing
            .iter()
            .any(|&height| height > bare.height + 20 && height < 360),
        "it was never part of the way back: {closing:?}"
    );
}

#[test]
fn the_card_is_there_at_once_and_fades_out() {
    let searching = animated();
    let compositor = searching.session.compositor();
    // In the field, right of what is typed.
    let spot = (840, FIELD_ROW);
    let behind = compositor.screenshot().pixel(spot.0, spot.1);
    let between = |now: [u8; 3], card: [u8; 3]| {
        let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(&x, y)| x.abs_diff(y) <= 20);
        !near(now, behind) && !near(now, card)
    };
    compositor.chord(&["Super_L", "x"]);
    let mut coming = Vec::new();
    wait_until("the card shown", || {
        coming.push(compositor.screenshot().pixel(spot.0, spot.1));
        searching.field_shown()
    });
    compositor.settle();
    let card = compositor.screenshot().pixel(spot.0, spot.1);
    assert!(
        !coming.iter().any(|&now| between(now, card)),
        "it faded in: {coming:?} to {card:?}"
    );
    compositor.key("Escape", KeyAction::Tap);
    let mut going = Vec::new();
    wait_until("the card gone", || {
        let now = compositor.screenshot().pixel(spot.0, spot.1);
        going.push(now);
        now.iter().zip(behind).all(|(&x, y)| x.abs_diff(y) <= 4)
    });
    assert!(
        going.iter().any(|&now| between(now, card)),
        "it was gone at once: {going:?}"
    );
}

#[test]
fn opened_again_as_it_goes_it_is_the_field_alone() {
    let searching = animated();
    let bare = searching.open();
    searching.typed("e");
    let compositor = searching.session.compositor();
    // In the field, right of what is typed.
    let spot = (840, FIELD_ROW);
    let card = compositor.screenshot().pixel(spot.0, spot.1);
    let opaque = || {
        let now = compositor.screenshot().pixel(spot.0, spot.1);
        now.iter().zip(card).all(|(&x, y)| x.abs_diff(y) <= 4)
    };
    compositor.key("Escape", KeyAction::Tap);
    wait_until("the card fading", || !opaque());
    compositor.chord(&["Super_L", "x"]);
    // The card going fades, the one opened again is there at once.
    wait_until("the card opened again", opaque);
    let mut heights = Vec::new();
    for _ in 0..30 {
        if let Some(card) = searching.field() {
            heights.push(card.height);
        }
    }
    assert!(!heights.is_empty(), "never shown");
    assert!(
        heights.iter().all(|&height| height <= bare.height + 2),
        "as tall as it was: {heights:?}, {} alone",
        bare.height
    );
}

#[test]
fn the_glass_under_the_card_is_as_tall_as_the_card() {
    let searching = Searching::start_in(Session::builder().glass());
    let compositor = searching.session.compositor();
    let red = Window::open(compositor, "Red");
    let id = compositor.wait_window("Red").id;
    compositor.resize_window(id, 400, 500);
    red.paint(0xe0_20_20);
    compositor.move_window(id, 240, 120);
    compositor.settle();
    // Past the window's edge: beside the field, and where the rows come.
    let spills = |y: i32| {
        let [red, green, _] = compositor.screenshot().pixel(650, y);
        red > green.saturating_add(10)
    };
    compositor.chord(&["Super_L", "x"]);
    wait_until("the field on glass", || spills(FIELD_ROW));
    assert!(!spills(400), "glass under no card");
    compositor.type_text("e");
    wait_until("the rows on glass", || spills(400));
    compositor.key("BackSpace", KeyAction::Tap);
    wait_until("the glass gone from under the rows", || !spills(400));
    assert!(spills(FIELD_ROW));
}

fn mobile() -> Searching {
    Searching::start_in(Session::builder().device(DeviceType::Phone))
}

#[test]
fn every_key_typed_on_a_mobile_display_reaches_the_field() {
    let searching = mobile();
    let compositor = searching.session.compositor();
    compositor.chord(&["Super_L", "x"]);
    wait_until("the sheet", || sheet(&searching).is_some());
    compositor.settle();
    compositor.type_text("2+3*4");
    compositor.settle();
    compositor.key("Return", KeyAction::Tap);
    let mut pasted = Vec::new();
    wait_until("a sum on the clipboard", || {
        let mut paste = searching.session.command("wl-paste");
        paste.arg("--no-newline");
        pasted = paste.output().map(|out| out.stdout).unwrap_or_default();
        !pasted.is_empty()
    });
    assert_eq!(String::from_utf8_lossy(&pasted), "14");
}

fn mobile_browsing() -> Searching {
    let searching = Searching::own_apps(Session::builder().device(DeviceType::Phone));
    let compositor = searching.session.compositor();
    compositor.chord(&["Super_L", "x"]);
    wait_until("the sheet", || sheet(&searching).is_some());
    compositor.settle();
    searching
}

#[test]
fn with_nothing_typed_search_on_a_mobile_display_shows_the_apps_by_section() {
    let searching = mobile_browsing();
    let compositor = searching.session.compositor();
    compositor.click(SECOND_OF_OTHER.0, SECOND_OF_OTHER.1);
    wait_until("Beta started", || searching.launches(BETA) == 1);
    assert_eq!(searching.launches(ALPHA) + searching.launches(GAMMA), 0);
}

#[test]
fn apps_found_on_a_mobile_display_are_icons_over_the_field() {
    let searching = mobile_browsing();
    let compositor = searching.session.compositor();
    compositor.type_text("alpha");
    compositor.settle();
    compositor.click(ONLY_ONE.0, ONLY_ONE.1);
    wait_until("Alpha started", || searching.launches(ALPHA) == 1);
}

#[test]
fn an_app_found_on_a_mobile_display_brings_back_its_window() {
    let searching = mobile();
    let compositor = searching.session.compositor();
    let _beta = Window::open(compositor, BETA);
    let beta = compositor.wait_window(BETA).id;
    let _other = Window::open(compositor, "Something else");
    compositor.wait_window("Something");
    wait_until("the other window in front", || {
        !compositor.window(beta).focused
    });
    compositor.chord(&["Super_L", "x"]);
    wait_until("the sheet", || sheet(&searching).is_some());
    compositor.settle();
    compositor.type_text("beta");
    compositor.settle();
    compositor.key("Return", KeyAction::Tap);
    wait_until("Beta's window in front", || compositor.window(beta).focused);
    wait_until("the sheet gone", || sheet(&searching).is_none());
    assert_eq!(searching.launches(BETA), 0);
}

/// Over the field on a Mobile display, in home's cells: the second app of
/// the last section of the apps, and an app found alone in the row of
/// them, centered.
const SECOND_OF_OTHER: (i32, i32) = (503, 620);
const ONLY_ONE: (i32, i32) = (640, 690);

fn sheet(searching: &Searching) -> Option<(i32, i32, i32, i32)> {
    searching
        .session
        .compositor()
        .layers()
        .into_iter()
        .find(|layer| layer.namespace == "search")
        .map(|layer| (layer.x, layer.y, layer.width, layer.height))
}

#[test]
fn on_a_mobile_display_search_finds_above_its_field_at_the_bottom() {
    let searching = mobile();
    let compositor = searching.session.compositor();
    let output = compositor.outputs().remove(0);
    let whole = Some((0, 0, output.width, output.height));
    let low = (output.width / 2, output.height * 3 / 4);
    let home = compositor.screenshot().pixel(low.0, low.1);
    for ends in ["Return", "Escape"] {
        compositor.chord(&["Super_L", "x"]);
        wait_until("the sheet", || sheet(&searching) == whole);
        compositor.settle();
        let shot = compositor.screenshot();
        let backdrop = shot.pixel(low.0, low.1);
        assert_ne!(backdrop, home, "home showing low on the display");
        let shows = |shot: &Image, rows: std::ops::Range<i32>, across: std::ops::Range<i32>| {
            rows.into_iter()
                .any(|y| across.clone().any(|x| shot.pixel(x, y) != backdrop))
        };
        let bottom = output.height - 100..output.height;
        assert!(
            shows(&shot, bottom.clone(), 20..40),
            "no field at the bottom"
        );
        assert!(!shows(&shot, 40..94, 20..40), "a field under the bar");
        assert!(
            shows(&shot, 200..output.height - 160, 0..output.width),
            "no apps before anything is typed"
        );
        compositor.type_text("beta");
        compositor.settle();
        let shot = compositor.screenshot();
        assert!(
            shows(
                &shot,
                output.height - 200..output.height - 100,
                0..output.width
            ),
            "nothing found above the field"
        );
        assert!(
            !shows(&shot, 40..output.height / 2, 0..output.width),
            "what is found not kept down by the field"
        );
        compositor.key(ends, KeyAction::Tap);
        wait_until(&format!("the sheet gone by {ends}"), || {
            sheet(&searching).is_none()
        });
    }
    assert_eq!(searching.launches(BETA), 1);
    assert_eq!(searching.launches(ALPHA), 0);
}

fn home_field(searching: &Searching) -> Option<(i32, i32)> {
    let compositor = searching.session.compositor();
    let output = compositor.outputs().remove(0);
    let shot = compositor.screenshot();
    let across = |y: i32| {
        let wallpaper = shot.pixel(1, y);
        (output.width / 4..output.width * 3 / 4)
            .step_by(4)
            .all(|x| {
                shot.pixel(x, y)
                    .iter()
                    .zip(wallpaper)
                    .any(|(&channel, wallpaper)| channel.abs_diff(wallpaper) > 6)
            })
    };
    let bottom = (output.height / 2..output.height)
        .rev()
        .find(|&y| across(y))?;
    let top = (output.height / 2..bottom).rev().find(|&y| !across(y))?;
    Some((output.width / 2, i32::midpoint(top, bottom)))
}

#[test]
fn a_tap_on_home_s_search_field_brings_search() {
    let searching = mobile();
    let compositor = searching.session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    let mut field = None;
    wait_until("the field on home", || {
        field = home_field(&searching);
        field.is_some()
    });
    let set = |on: bool| {
        (searching.session.config())
            .update::<Mobile>(|mobile| mobile.home_search = on)
            .unwrap();
    };
    set(false);
    wait_until("the field gone", || home_field(&searching).is_none());
    set(true);
    wait_until("the field back", || home_field(&searching).is_some());
    compositor.settle();
    let (x, y) = home_field(&searching).expect("the field on home");
    let output = compositor.outputs().remove(0);
    // At the foot, under the dock and over the bottom edge's band.
    assert!((output.height - 60..output.height - 36).contains(&y), "{y}");
    compositor.tap_touch(x, y);
    wait_until("the sheet", || {
        sheet(&searching) == Some((0, 0, output.width, output.height))
    });
    compositor.type_text("alpha");
    compositor.settle();
    compositor.key("Return", KeyAction::Tap);
    wait_until("alpha started", || searching.launches(ALPHA) == 1);
}

fn mobile_sheet() -> (Searching, (i32, i32)) {
    let searching = mobile();
    let compositor = searching.session.compositor();
    let output = compositor.outputs().remove(0);
    compositor.fake(Fake::Touchscreen(true));
    compositor.chord(&["Super_L", "x"]);
    wait_until("the sheet", || {
        sheet(&searching) == Some((0, 0, output.width, output.height))
    });
    compositor.settle();
    (searching, (output.width, output.height))
}

#[test]
fn a_finger_up_from_the_bottom_edge_leaves_search_on_a_mobile_display() {
    let (searching, (width, height)) = mobile_sheet();
    let compositor = searching.session.compositor();
    let x = f64::from(width / 2);
    let to = |y: i32| f64::from(y);
    compositor.touch(TouchAction::Down {
        finger: 0,
        x,
        y: to(height - 2),
    });
    // Moved as a finger is, a step a frame: the switcher held open under
    // it never lets the compositor settle in between.
    for step in 1..=10 {
        let y = height - 2 - (height / 2) * step / 10;
        compositor.touch(TouchAction::Move {
            finger: 0,
            x,
            y: to(y),
        });
        std::thread::sleep(Duration::from_millis(16));
    }
    compositor.touch(TouchAction::Up { finger: 0 });
    wait_until("the sheet gone", || sheet(&searching).is_none());
}

#[test]
fn a_tap_on_nothing_takes_search_away_on_a_mobile_display() {
    let (searching, (width, height)) = mobile_sheet();
    searching
        .session
        .compositor()
        .tap_touch(width / 2, height / 3);
    wait_until("the sheet gone", || sheet(&searching).is_none());
}

#[test]
fn a_finger_up_on_mobile_home_brings_search_and_one_down_takes_it_away() {
    let searching = mobile();
    let compositor = searching.session.compositor();
    let output = compositor.outputs().remove(0);
    let (middle, height) = (output.width / 2, output.height);
    compositor.fake(Fake::Touchscreen(true));
    compositor.settle();
    compositor.touch_drag(&[((middle, height * 4 / 5), (middle, height / 8))], false);
    let whole = Some((0, 0, output.width, height));
    wait_until("the sheet", || sheet(&searching) == whole);
    compositor.settle();
    assert_eq!(sheet(&searching), whole, "not kept open");
    compositor.touch_drag(&[((middle, height / 6), (middle, height * 19 / 20))], false);
    wait_until("the sheet gone", || sheet(&searching).is_none());
}
