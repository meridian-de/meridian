use meridian_config::groups::{AppShortcut, CustomShortcut, Shortcuts};

use super::*;

// Windows tall enough for the System group, below the rest, and for
// custom and apps' shortcuts, below it.
const SYSTEM_HEIGHT: i32 = 2125;
const TALLER_HEIGHT: i32 = 3681;
const APPS_HEIGHT: i32 = 3855;

fn record(settings: &Settings, name: &str) {
    let (x, y) = settings.place(Role::Button, name);
    settings.click_to_open(x, y);
}

const fn custom_row(name: &str) -> [(Role, &str); 2] {
    [(Role::Panel, "Custom Shortcuts"), (Role::Panel, name)]
}

fn settings() -> Settings {
    let settings = Settings::standard();
    settings.open(Page::Shortcuts);
    settings
}

fn kept(settings: &Settings) -> Shortcuts {
    settings.session.config().get()
}

fn of(settings: &Settings, action: &str) -> Vec<String> {
    kept(settings).of(action)
}

#[track_caller]
fn wait_action(settings: &Settings, action: &str, wanted: &[&str]) {
    wait_until(&format!("{action} on {wanted:?}"), || {
        of(settings, action) == wanted
    });
}

fn customs(listed: &[(&str, &str, &str)]) -> Vec<CustomShortcut> {
    listed
        .iter()
        .map(|&(name, command, accelerator)| CustomShortcut {
            name: name.to_owned(),
            command: command.to_owned(),
            accelerator: accelerator.to_owned(),
        })
        .collect()
}

#[track_caller]
fn wait_custom(settings: &Settings, wanted: &[(&str, &str, &str)]) {
    let wanted = customs(wanted);
    wait_until(&format!("the custom shortcuts {wanted:?}"), || {
        kept(settings).custom == wanted
    });
}

fn mute(accelerator: &str) -> AppShortcut {
    AppShortcut {
        app_id: "org.example.Talk".to_owned(),
        id: "mute".to_owned(),
        description: "Mute".to_owned(),
        accelerator: accelerator.to_owned(),
    }
}

impl Settings {
    fn chord(&self, keysyms: &[&str]) {
        let compositor = self.session.compositor();
        compositor.chord(keysyms);
        compositor.settle();
    }
}

#[test]
fn recording_a_shortcut() {
    let settings = settings();
    record(&settings, "Close Window");
    settings.chord(&["Shift_L", "Super_L", "q"]);
    wait_action(&settings, "close", &["<Shift><Super>q"]);
}

#[test]
fn a_shortcut_meridian_takes_is_recorded_and_moved_on_replace() {
    let settings = settings();
    record(&settings, "Minimize Window");
    settings.chord(&["Alt_L", "F4"]);
    let windows = settings.session.compositor().windows();
    assert!(
        windows
            .iter()
            .any(|window| window.app_id == "org.meridian.Settings")
    );
    // Close Window has it, until Replace.
    assert_eq!(of(&settings, "minimize"), ["<Super>h"]);
    settings.click_on(Role::Button, "Replace");
    wait_action(&settings, "minimize", &["<Alt>F4"]);
    assert_eq!(of(&settings, "close"), [""; 0]);
}

#[test]
fn turning_a_shortcut_off_and_resetting_it() {
    let settings = settings();
    record(&settings, "Minimize Window");
    settings.keys(&["BackSpace"]);
    wait_action(&settings, "minimize", &[]);
    // The dialog takes a moment to go.
    settings.session.compositor().settle();
    record(&settings, "Minimize Window");
    settings.click_on(Role::Button, "Reset");
    wait_action(&settings, "minimize", &["<Super>h"]);
    assert!(!kept(&settings).is_set("minimize"));
}

fn system() -> Settings {
    let settings =
        Settings::start(Session::builder().size(1600, SYSTEM_HEIGHT)).tall(SYSTEM_HEIGHT);
    settings.open(Page::Shortcuts);
    settings
}

#[test]
fn recording_the_terminal_shortcut() {
    let settings = system();
    record(&settings, "Open Terminal");
    settings.chord(&["Control_L", "Alt_L", "t"]);
    wait_action(&settings, "terminal", &["<Control><Alt>t"]);
}

#[test]
fn recording_the_shortcut_that_takes_shortcuts_back() {
    let settings = system();
    record(&settings, "Open Terminal");
    settings.chord(&["Super_L", "Escape"]);
    // Take Back Shortcuts has it, until Replace.
    settings.click_on(Role::Button, "Replace");
    wait_action(&settings, "terminal", &["<Super>Escape"]);
    assert_eq!(of(&settings, "restore-shortcuts"), ["<Super>Insert"]);
}

fn custom() -> Settings {
    let settings = Settings::start(Session::builder().size(1600, TALLER_HEIGHT).config(
        |kept: &mut Shortcuts| {
            kept.custom = customs(&[
                ("Files", "nautilus --new-window", "<Super>n"),
                ("", "foot -e htop", ""),
            ]);
        },
    ))
    .tall(TALLER_HEIGHT);
    settings.open(Page::Shortcuts);
    settings
}

#[test]
fn adding_a_custom_one() {
    let settings = custom();
    let (x, y) = settings.place(Role::Button, "Add Shortcut");
    settings.click_to_open(x, y);
    let compositor = settings.session.compositor();
    compositor.type_text("Top");
    settings.keys(&["Tab"]);
    compositor.type_text("foot -e top");
    settings.keys(&["Return"]);
    wait_custom(
        &settings,
        &[
            ("Files", "nautilus --new-window", "<Super>n"),
            ("", "foot -e htop", ""),
            ("Top", "foot -e top", ""),
        ],
    );
    compositor.settle();
    // Its shortcut is asked for next.
    settings.chord(&["Super_L", "t"]);
    wait_custom(
        &settings,
        &[
            ("Files", "nautilus --new-window", "<Super>n"),
            ("", "foot -e htop", ""),
            ("Top", "foot -e top", "<Super>t"),
        ],
    );
}

#[test]
fn a_custom_one_takes_a_shortcut_from_a_window_action_on_replace() {
    let settings = custom();
    let (x, y) = settings.place_within(
        &[(Role::Panel, "Custom Shortcuts")],
        Role::Panel,
        "foot -e htop",
    );
    settings.click_to_open(x, y);
    settings.chord(&["Super_L", "h"]);
    settings.click_on(Role::Button, "Replace");
    wait_custom(
        &settings,
        &[
            ("Files", "nautilus --new-window", "<Super>n"),
            ("", "foot -e htop", "<Super>h"),
        ],
    );
    assert_eq!(of(&settings, "minimize"), [""; 0]);
}

#[test]
fn a_window_action_takes_a_shortcut_from_a_custom_one_on_replace() {
    let settings = custom();
    record(&settings, "Minimize Window");
    settings.chord(&["Super_L", "n"]);
    settings.click_on(Role::Button, "Replace");
    wait_action(&settings, "minimize", &["<Super>n"]);
    assert_eq!(
        kept(&settings).custom,
        customs(&[
            ("Files", "nautilus --new-window", ""),
            ("", "foot -e htop", "")
        ])
    );
}

#[test]
fn naming_a_custom_one_and_removing_another() {
    let settings = custom();
    let (x, y) = settings.place_within(&custom_row("foot -e htop"), Role::Button, "Edit");
    settings.click_to_open(x, y);
    settings.session.compositor().type_text("Htop");
    settings.keys(&["Return"]);
    wait_custom(
        &settings,
        &[
            ("Files", "nautilus --new-window", "<Super>n"),
            ("Htop", "foot -e htop", ""),
        ],
    );
    settings.session.compositor().settle();
    settings.click_within(&custom_row("Files"), Role::Button, "Remove");
    wait_custom(&settings, &[("Htop", "foot -e htop", "")]);
}

const APPS: (Role, &str) = (Role::Panel, "Apps");

fn apps() -> Settings {
    let settings = Settings::start(
        Session::builder()
            .size(1600, APPS_HEIGHT)
            .config(|kept: &mut Shortcuts| kept.apps = vec![mute("<Control><Alt>m")]),
    )
    .tall(APPS_HEIGHT);
    settings.open(Page::Shortcuts);
    settings
}

#[test]
fn an_apps_shortcut_is_recorded() {
    let settings = apps();
    let (x, y) = settings.place_within(&[APPS], Role::Panel, "Mute");
    settings.click_to_open(x, y);
    settings.chord(&["Control_L", "Alt_L", "j"]);
    wait_until("the app's shortcut moved", || {
        kept(&settings).apps == [mute("<Control><Alt>j")]
    });
}

#[test]
fn an_apps_shortcut_removed_is_asked_for_again() {
    let settings = apps();
    settings.click_within(&[APPS, (Role::Panel, "Mute")], Role::Button, "Remove");
    wait_until("the app's shortcut gone", || {
        kept(&settings).apps.is_empty()
    });
}
