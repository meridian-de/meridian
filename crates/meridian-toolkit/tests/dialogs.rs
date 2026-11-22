use meridian_testing::{Session, wait_until};
use meridian_toolkit::{
    About, Anchor, Answer, Component, Context, Display, KeyboardInteractivity, Layer, LayerOptions,
    Running, ShortcutSection, Surface, about_dialog, alert, banner, form_dialog, layer, list_row,
    section, sections, settings_dialog, shortcuts_dialog,
};

fn run_until(what: &str, mut done: impl FnMut() -> bool) {
    wait_until(what, || {
        crate::looping::turn();
        done()
    });
}

fn options(width: u32) -> LayerOptions {
    LayerOptions {
        layer: Layer::Overlay,
        anchor: Anchor::Top | Anchor::Left,
        keyboard: KeyboardInteractivity::Exclusive,
        size: (width, 600),
        namespace: "test".to_owned(),
        ..LayerOptions::default()
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Told {
    Close,
    Open(String),
    Retry,
    Show(usize),
    Answer(usize),
}

struct Shown {
    which: &'static str,
    width: u32,
    told: Vec<Told>,
}

impl Component for Shown {
    type Message = Told;

    fn update(&mut self, told: Told) {
        self.told.push(told);
    }

    fn view(&self, _: &Context) -> Vec<Surface<Told>> {
        let shown = match self.which {
            "about" => about_dialog(
                &About {
                    icon: "org.meridian.Test".to_owned(),
                    name: "Test".to_owned(),
                    version: "1.0".to_owned(),
                    developer: "Someone".to_owned(),
                    website: Some("https://example.org".to_owned()),
                    issues: Some("https://example.org/issues".to_owned()),
                    license: "GPL-3.0-or-later".to_owned(),
                    copyright: String::new(),
                },
                Told::Close,
                Told::Open,
            ),
            "shortcuts" => shortcuts_dialog(
                &[ShortcutSection {
                    title: "General".to_owned(),
                    shortcuts: vec![("Quit".to_owned(), vec!["<Control>q".to_owned()])],
                }],
                Told::Close,
            ),
            "settings" => settings_dialog(
                "Settings",
                ["General", "Games"]
                    .into_iter()
                    .map(|name| {
                        let row = list_row(name);
                        let group = section(name).content(row);
                        (name.to_owned(), sections([group]).scrolled())
                    })
                    .collect(),
                0,
                Told::Show,
                Told::Close,
            ),
            "form" => form_dialog(
                "Rename",
                400.0,
                ("Cancel".to_owned(), Told::Close),
                ("Rename".to_owned(), Some(Told::Retry)),
                sections([section("Name").content(list_row("Name"))]),
            ),
            "alert" => alert("Delete the file?")
                .body("It cannot be brought back.")
                .answer("Cancel", Answer::Plain, Told::Answer(0))
                .answer("Delete", Answer::Destructive, Told::Answer(1))
                .into(),
            _ => banner("Offline").action("Retry", Told::Retry).into(),
        };
        vec![layer("shown", options(self.width), shown)]
    }
}

fn pressed(which: &'static str, tabs: usize) -> Vec<Told> {
    let mut keys = vec!["Tab"; tabs];
    keys.push("Return");
    struck(which, None, &keys)
}

fn struck(which: &'static str, click: Option<(i32, i32)>, keys: &[&str]) -> Vec<Told> {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let bare = compositor.screenshot();
        let display = Display::from_socket(compositor.connect()).expect("the session's display");
        let app = Running::new(&display, |_| Shown {
            which,
            width: 600,
            told: Vec::new(),
        });
        // In the middle, or along the bottom for one wider than that.
        run_until("the dialog", || {
            let shown = compositor.screenshot();
            [300, 585]
                .iter()
                .any(|&y| shown.pixel(300, y) != bare.pixel(300, y))
        });
        if let Some((x, y)) = click {
            compositor.click(x, y);
        }
        for key in keys {
            compositor.tap(key);
        }
        run_until("an answer", || app.with(|shown| !shown.told.is_empty()));
        app.with(|shown| shown.told.clone())
    })
    .expect("the thread's own loop")
}

#[test]
fn the_about_dialog_opens_its_links_and_closes() {
    assert_eq!(pressed("about", 1), [Told::Close]);

    assert_eq!(
        pressed("about", 2),
        [Told::Open("https://example.org".to_owned())]
    );
    assert_eq!(
        pressed("about", 3),
        [Told::Open("https://example.org/issues".to_owned())]
    );
}

#[test]
fn a_dialog_s_close_button_turns_red_under_the_pointer() {
    let session = Session::start();
    let compositor = session.compositor();
    crate::looping::on_loop(|| {
        let bare = compositor.screenshot();
        let display = Display::from_socket(compositor.connect()).expect("the session's display");
        let _app = Running::new(&display, |_| Shown {
            which: "about",
            width: 600,
            told: Vec::new(),
        });
        run_until("the dialog", || {
            compositor.screenshot().pixel(300, 300) != bare.pixel(300, 300)
        });
        // The about dialog is 400 wide, in the middle of the 600 shown;
        // above it the shade, in its header its plain ground.
        let end = 500;
        let shown = compositor.screenshot();
        let shade = shown.pixel(end - 40, 0);
        let top = (0..600)
            .find(|&y| far(shown.pixel(end - 40, y), shade))
            .expect("the dialog's top");
        let (x, y) = (end - 12 - 7, top + 23);
        let ground = shown.pixel(x - 5, y);
        assert!(!red(ground), "red before the pointer comes");
        compositor.move_pointer(x, y);
        run_until("the close button red", || {
            red(compositor.screenshot().pixel(x - 5, y))
        });
        assert!(
            !red(compositor.screenshot().pixel(x - 9, y)),
            "a circle 14 across"
        );
    })
    .expect("the thread's own loop");
}

fn far(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).any(|(&a, b)| a.abs_diff(b) > 24)
}

fn red([red, green, blue]: [u8; 3]) -> bool {
    red > green.saturating_add(60) && red > blue.saturating_add(60)
}

#[test]
fn the_shortcuts_dialog_closes() {
    assert_eq!(pressed("shortcuts", 1), [Told::Close]);
}

#[test]
fn a_banner_tells_its_action() {
    assert_eq!(pressed("banner", 1), [Told::Retry]);
}

#[test]
fn escape_closes_a_dialog() {
    assert_eq!(struck("settings", None, &["Escape"]), [Told::Close]);
    assert_eq!(
        struck("settings", Some((300, 560)), &["Escape"]),
        [Told::Close]
    );
    assert_eq!(struck("about", None, &["Escape"]), [Told::Close]);
    assert_eq!(struck("form", None, &["Escape"]), [Told::Close]);
}

#[test]
fn a_settings_dialog_shows_the_page_chosen() {
    assert_eq!(pressed("settings", 1), [Told::Close]);
    assert_eq!(pressed("settings", 3), [Told::Show(1)]);
}

fn alert_shown(width: u32, at: Option<(i32, i32)>) -> ([bool; 2], Vec<Told>) {
    let session = Session::start();
    let compositor = session.compositor();
    let middle = i32::try_from(width / 2).expect("a narrow surface");
    crate::looping::on_loop(|| {
        let bare = compositor.screenshot();
        let display = Display::from_socket(compositor.connect()).expect("the session's display");
        let app = Running::new(&display, |_| Shown {
            which: "alert",
            width,
            told: Vec::new(),
        });
        run_until("the alert", || {
            let shown = compositor.screenshot();
            [300, 585]
                .iter()
                .any(|&y| shown.pixel(middle, y) != bare.pixel(middle, y))
        });
        let shown = compositor.screenshot();
        let covers = [60, 585].map(|y| shown.pixel(middle, y) != bare.pixel(middle, y));
        if let Some((x, y)) = at {
            compositor.click(x, y);
            run_until("an answer", || app.with(|shown| !shown.told.is_empty()));
        }
        (covers, app.with(|shown| shown.told.clone()))
    })
    .expect("the thread's own loop")
}

#[test]
fn an_alert_in_a_narrow_window_lies_along_its_bottom_answers_one_over_another() {
    // The last answer's middle: over the sheet's inset, the answers' margin
    // and half an answer from the bottom.
    let last = 600 - 8 - 24 - 25;
    let (covers, told) = alert_shown(360, Some((180, last)));
    assert_eq!(covers, [false, true]);
    assert_eq!(told, [Told::Answer(1)]);

    let (_, told) = alert_shown(360, Some((180, last - 50 - 10)));
    assert_eq!(told, [Told::Answer(0)]);
}

#[test]
fn an_alert_in_a_wide_window_shows_in_its_middle() {
    let (covers, _) = alert_shown(600, None);
    assert_eq!(covers, [false, false]);
}
