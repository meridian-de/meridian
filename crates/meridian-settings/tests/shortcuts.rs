use meridian_config::groups::{AppShortcut, CustomShortcut, Shortcuts};

use super::*;

const CLOSE_WINDOW: i32 = 137;
const MINIMIZE_WINDOW: i32 = 411;
const RESET_SHORTCUT: (i32, i32) = (479, 471);
const REPLACE_SHORTCUT: (i32, i32) = (537, 471);
// With the window made tall enough for the System group, below
// Workspaces.
const SYSTEM_HEIGHT: i32 = 2125;
const OPEN_TERMINAL: i32 = 1975;
const SYSTEM_REPLACE_SHORTCUT: (i32, i32) = (537, 1193);
// Custom shortcuts, below the rest in a window taller still.
const TALLER_HEIGHT: i32 = 3681;
const ADD_CUSTOM: (i32, i32) = (859, 3486);
const FIRST_CUSTOM: i32 = 3546;
const SECOND_CUSTOM: i32 = 3601;
const EDIT_CUSTOM_X: i32 = 805;
const REMOVE_CUSTOM_X: i32 = 845;
const TALLER_REPLACE_SHORTCUT: (i32, i32) = (537, 1973);
// An app's shortcut, below the custom ones, none of which there are.
const APPS_HEIGHT: i32 = 3855;
const APP_SHORTCUT: i32 = 3627;
const REMOVE_APP_X: i32 = 851;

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
    settings.click_to_open(ROW_X, CLOSE_WINDOW);
    settings.chord(&["Shift_L", "Super_L", "q"]);
    wait_action(&settings, "close", &["<Shift><Super>q"]);
}

#[test]
fn a_shortcut_meridian_takes_is_recorded_and_moved_on_replace() {
    let settings = settings();
    settings.click_to_open(ROW_X, MINIMIZE_WINDOW);
    settings.chord(&["Alt_L", "F4"]);
    let windows = settings.session.compositor().windows();
    assert!(
        windows
            .iter()
            .any(|window| window.app_id == "org.meridian.Settings")
    );
    // Close Window has it, until Replace.
    assert_eq!(of(&settings, "minimize"), ["<Super>h"]);
    settings.click(REPLACE_SHORTCUT.0, REPLACE_SHORTCUT.1);
    wait_action(&settings, "minimize", &["<Alt>F4"]);
    assert!(of(&settings, "close").is_empty());
}

#[test]
fn turning_a_shortcut_off_and_resetting_it() {
    let settings = settings();
    settings.click_to_open(ROW_X, MINIMIZE_WINDOW);
    settings.keys(&["BackSpace"]);
    wait_action(&settings, "minimize", &[]);
    // The dialog takes a moment to go.
    settings.session.compositor().settle();
    settings.click_to_open(ROW_X, MINIMIZE_WINDOW);
    settings.click(RESET_SHORTCUT.0, RESET_SHORTCUT.1);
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
    settings.click_to_open(ROW_X, OPEN_TERMINAL);
    settings.chord(&["Control_L", "Alt_L", "t"]);
    wait_action(&settings, "terminal", &["<Control><Alt>t"]);
}

#[test]
fn recording_the_shortcut_that_takes_shortcuts_back() {
    let settings = system();
    settings.click_to_open(ROW_X, OPEN_TERMINAL);
    settings.chord(&["Super_L", "Escape"]);
    // Take Back Shortcuts has it, until Replace.
    settings.click(SYSTEM_REPLACE_SHORTCUT.0, SYSTEM_REPLACE_SHORTCUT.1);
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
    settings.click_to_open(ADD_CUSTOM.0, ADD_CUSTOM.1);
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
    settings.click_to_open(ROW_X, SECOND_CUSTOM);
    settings.chord(&["Super_L", "h"]);
    settings.click(TALLER_REPLACE_SHORTCUT.0, TALLER_REPLACE_SHORTCUT.1);
    wait_custom(
        &settings,
        &[
            ("Files", "nautilus --new-window", "<Super>n"),
            ("", "foot -e htop", "<Super>h"),
        ],
    );
    assert!(of(&settings, "minimize").is_empty());
}

#[test]
fn a_window_action_takes_a_shortcut_from_a_custom_one_on_replace() {
    let settings = custom();
    settings.click_to_open(ROW_X, MINIMIZE_WINDOW);
    settings.chord(&["Super_L", "n"]);
    settings.click(TALLER_REPLACE_SHORTCUT.0, TALLER_REPLACE_SHORTCUT.1);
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
    settings.click_to_open(EDIT_CUSTOM_X, SECOND_CUSTOM);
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
    settings.click(REMOVE_CUSTOM_X, FIRST_CUSTOM);
    wait_custom(&settings, &[("Htop", "foot -e htop", "")]);
}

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
    settings.click_to_open(ROW_X, APP_SHORTCUT);
    settings.chord(&["Control_L", "Alt_L", "j"]);
    wait_until("the app's shortcut moved", || {
        kept(&settings).apps == [mute("<Control><Alt>j")]
    });
}

#[test]
fn an_apps_shortcut_removed_is_asked_for_again() {
    let settings = apps();
    settings.click(REMOVE_APP_X, APP_SHORTCUT);
    wait_until("the app's shortcut gone", || {
        kept(&settings).apps.is_empty()
    });
}
