//! The search over the overview in a session of its own with two installed
//! apps, driven with the keys a person types. The apps leave a line in a
//! file of their own each time they start.

use std::{fs, path::PathBuf};

use meridian_testing::{Client, KeyAction, Rect, Session, wait_until};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");
const ALPHA: &str = "org.example.Alpha";
const BETA: &str = "org.example.Beta";

fn launched(session: &Session, app: &str) -> PathBuf {
    session.directory().join(format!("{app}.launched"))
}

struct Searching {
    session: Session,
    _shell: Client,
}

impl Searching {
    fn start() -> Self {
        let session = Session::builder().size(1280, 800).start();
        fs::create_dir_all(session.directory().join("data/applications"))
            .expect("the applications directory");
        for app in [ALPHA, BETA] {
            fs::write(
                session
                    .directory()
                    .join(format!("data/applications/{app}.desktop")),
                format!(
                    "[Desktop Entry]\nType=Application\nName={app}\n\
                     Exec=sh -c \"echo >> {}\" {app} %u\nIcon=application-x-executable\n",
                    launched(&session, app).display()
                ),
            )
            .expect("the app installed");
        }
        let shell = session.client(session.command(SHELL));
        let bus = session.session_bus();
        let connection = bus.connect();
        wait_until("the shell on the bus", || {
            bus.has_owner(&connection, "org.meridian.Shell")
        });
        Self {
            session,
            _shell: shell,
        }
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
        self.session
            .compositor()
            .layers()
            .into_iter()
            .find(|layer| layer.namespace == "overview-search")
            .map(|layer| Rect {
                x: layer.x,
                y: layer.y,
                width: layer.width,
                height: layer.height,
            })
    }

    fn typed(&self, text: &str) -> Rect {
        self.session.compositor().type_text(text);
        wait_until("the field shown", || {
            self.field().is_some_and(|field| field.width > 0)
        });
        self.session.compositor().settle();
        self.field().expect("a field")
    }

    fn launches(&self, app: &str) -> usize {
        fs::read_to_string(launched(&self.session, app)).map_or(0, |text| text.lines().count())
    }

    fn setting(&self, key: &str) -> String {
        let mut command = self.session.command("gsettings");
        command.args(["get", "org.meridian.dock", key]);
        let output = command.output().expect("gsettings runs");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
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
    assert!(
        searching.setting("launcher-usage").contains(BETA),
        "{}",
        searching.setting("launcher-usage")
    );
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
    searching.typed("e");
    let mut long = None;
    wait_until("the results to make it taller", || {
        long = searching
            .field()
            .filter(|field| field.height > short.height);
        long.is_some()
    });
    let long = long.expect("a field");
    assert_eq!(short.width, long.width, "the surface changed width");
}

#[test]
fn the_room_for_the_shadow_leaves_clicks_to_the_overview() {
    let searching = Searching::start();
    searching.open_overview();
    let field = searching.typed("e");
    // In the surface, but outside the card, over the room for its shadow.
    searching
        .session
        .compositor()
        .click(field.x + 10, field.y + field.height / 2);
    wait_until("the click ending the search", || !searching.field_shown());
    assert!(searching.session.compositor().overview_shown());
}
