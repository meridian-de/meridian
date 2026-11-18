use meridian_config::groups;

use super::*;

const VISIBILITY: i32 = 348;
const ICON_SIZE_END: (i32, i32) = (900, 402);
const MAGNIFICATION_SIZE_END: (i32, i32) = (900, 510);
const CURRENT_WORKSPACE_ONLY: (i32, i32) = (887, 566);
const LIVE_PREVIEWS: (i32, i32) = (887, 619);
// In a window 1400 high.
const RESET_APPLETS: (i32, i32) = (835, 700);
const ADD_APPLET: (i32, i32) = (890, 835);
const SHOW_APPS_MENU: (i32, i32) = (844, 885);
const REMOVE_SHOW_APPS: (i32, i32) = (890, 885);
const APPS_MENU: (i32, i32) = (844, 939);
const MINIMIZED_MENU: (i32, i32) = (844, 1047);
const REMOVE_DRIVES: (i32, i32) = (890, 1209);
// In a window 1700 high.
const SHOW_DOWNLOADS: (i32, i32) = (887, 1452);
const REMOVE_FOLDER: (i32, i32) = (890, 1506);
// In the applet's settings, and in the list of applets to add.
const SHOW_APPS_SQUARES: (i32, i32) = (528, 710);
const HIDE_THEIR_APPS: (i32, i32) = (640, 710);
const SHOW_RUNNING_APPS: (i32, i32) = (640, 710);
const PICK_SEPARATOR: (i32, i32) = (480, 574);
const PICK_DRIVES: (i32, i32) = (480, 794);

fn dock(settings: &Settings) -> groups::Dock {
    settings.session.config().get()
}

fn center(items: &[&str]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|item| ("center".to_owned(), (*item).to_owned()))
        .collect()
}

fn placed(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|&(lane, item)| (lane.to_owned(), item.to_owned()))
        .collect()
}

fn settings() -> Settings {
    let settings = Settings::start(
        Session::builder()
            .size(1600, 900)
            .config::<groups::Dock>(|dock| dock.icon_size = 40)
            .config::<groups::Dock>(|dock| dock.magnification = true),
    );
    settings.open(Page::Dock);
    settings
}

fn applets() -> Settings {
    let settings = Settings::start(Session::builder().size(1600, 1500).config::<groups::Dock>(
        |dock| dock.folders = vec!["file:///home/someone/Projects".to_owned()],
    ))
    .tall(1400);
    settings.open(Page::Dock);
    settings
}

fn folders() -> Settings {
    let settings = Settings::start(Session::builder().size(1600, 1800).config::<groups::Dock>(
        |dock| dock.folders = vec!["file:///home/someone/Projects".to_owned()],
    ))
    .tall(1700);
    settings.open(Page::Dock);
    settings
}

#[test]
fn the_dock_s_style_and_its_own_colour() {
    const STYLE: i32 = 235;
    const COLOR: (i32, i32) = (600, 305);
    const RED: (i32, i32) = (480, 320);
    let settings = Settings::standard().tall(850).at(Page::Dock);
    settings.pick(STYLE, &["Home", "Down"]);
    wait_until("style", || {
        dock(&settings).style == groups::EdgeStyle::Solid
    });
    settings.click_to_open(COLOR.0, COLOR.1);
    settings.click(RED.0, RED.1);
    wait_until("the dock's colour chosen", || {
        dock(&settings).solid_color != "#000000"
    });
    assert_eq!(panel(&settings).solid_color, "#000000");
}

#[test]
fn the_dock_along_the_right_in_landscape() {
    const LANDSCAPE: i32 = 125;
    let settings = settings();
    settings.pick(LANDSCAPE, &["End"]);
    wait_until("edge-landscape", || {
        dock(&settings).edge_landscape == groups::DockEdge::Right
    });
    assert_eq!(dock(&settings).edge_portrait, groups::DockEdge::Bottom);
}

#[test]
fn hiding_the_dock() {
    let settings = settings();
    settings.pick(VISIBILITY, &["End"]);
    wait_until("visibility", || {
        dock(&settings).visibility == groups::DockVisibility::Autohide
    });
}

#[test]
fn hiding_the_dock_from_windows() {
    let settings = settings();
    settings.pick(VISIBILITY, &["End", "Up"]);
    wait_until("visibility", || {
        dock(&settings).visibility == groups::DockVisibility::Dodge
    });
}

/// A phone's dock keeps out of windows' way until set otherwise, and
/// its row shows so: one down from there hides it always.
#[test]
fn a_phone_s_dock_dodges_windows_until_set() {
    // On a phone the window fills the display, its rows further right.
    const AUTO_HIDE_FILLING: (i32, i32) = (700, 388);
    let settings = Settings::start(
        Session::builder()
            .size(1600, 900)
            .config::<groups::Dock>(|dock| dock.icon_size = 40)
            .config::<groups::Dock>(|dock| dock.magnification = true)
            .device(DeviceType::Phone),
    );
    let compositor = settings.session.compositor();
    wait_until("the window filling the display", || {
        compositor.window(settings.window).maximized
    });
    compositor.settle();
    settings.open(Page::Dock);
    settings.click_to_open(AUTO_HIDE_FILLING.0, AUTO_HIDE_FILLING.1);
    settings.keys(&["Down", "Return"]);
    wait_until("visibility", || {
        dock(&settings).visibility == groups::DockVisibility::Autohide
    });
}

#[test]
fn the_magnification_size() {
    let settings = settings();
    settings.click(MAGNIFICATION_SIZE_END.0, MAGNIFICATION_SIZE_END.1);
    wait_until("the icons to grow further", || {
        dock(&settings).magnification_scale > 2.3
    });
}

#[test]
fn the_icon_size() {
    let settings = settings();
    assert_eq!(dock(&settings).icon_size, 40);
    settings.click(ICON_SIZE_END.0, ICON_SIZE_END.1);
    wait_until("the icons to grow larger", || {
        dock(&settings).icon_size > 110
    });
}

#[test]
fn only_apps_on_the_workspace_shown() {
    let settings = settings();
    settings.click(CURRENT_WORKSPACE_ONLY.0, CURRENT_WORKSPACE_ONLY.1);
    wait_until("current-workspace-only", || {
        dock(&settings).current_workspace_only
    });
}

#[test]
fn running_apps_left_off_the_dock() {
    let settings = applets();
    settings.open_applet_settings(APPS_MENU.0, APPS_MENU.1);
    settings.click(SHOW_RUNNING_APPS.0, SHOW_RUNNING_APPS.1);
    wait_until("show-running-apps", || !dock(&settings).show_running_apps);
}

#[test]
fn minimized_apps_kept() {
    let settings = applets();
    settings.open_applet_settings(MINIMIZED_MENU.0, MINIMIZED_MENU.1);
    settings.click(HIDE_THEIR_APPS.0, HIDE_THEIR_APPS.1);
    wait_until("hide-minimized-apps", || {
        !dock(&settings).hide_minimized_apps
    });
}

#[test]
fn minimized_windows_drawing_live() {
    let settings = settings();
    settings.click(LIVE_PREVIEWS.0, LIVE_PREVIEWS.1);
    wait_until("live-previews", || dock(&settings).live_previews);
}

#[test]
fn show_apps_leaves_the_dock() {
    let settings = applets();
    settings.click(REMOVE_SHOW_APPS.0, REMOVE_SHOW_APPS.1);
    wait_until("applets", || {
        dock(&settings).applets
            == center(&[
                "apps",
                "separator",
                "minimized",
                "separator#2",
                "folders",
                "drives",
                "trash",
            ])
    });
}

#[test]
fn show_apps_takes_another_icon() {
    let settings = applets();
    settings.open_applet_settings(SHOW_APPS_MENU.0, SHOW_APPS_MENU.1);
    settings.click(SHOW_APPS_SQUARES.0, SHOW_APPS_SQUARES.1);
    wait_until("launcher-icon", || {
        dock(&settings).launcher_icon == "view-grid-symbolic"
    });
}

#[test]
fn downloads_leave_the_dock() {
    let settings = folders();
    settings.click(SHOW_DOWNLOADS.0, SHOW_DOWNLOADS.1);
    wait_until("show-downloads", || !dock(&settings).show_downloads);
}

#[test]
fn drives_leave_the_dock_and_come_back_last() {
    let settings = applets();
    settings.click(REMOVE_DRIVES.0, REMOVE_DRIVES.1);
    wait_until("applets", || {
        dock(&settings).applets
            == center(&[
                "show-apps",
                "apps",
                "separator",
                "minimized",
                "separator#2",
                "folders",
                "trash",
            ])
    });
    settings.click_to_open(ADD_APPLET.0, ADD_APPLET.1);
    settings.click(PICK_DRIVES.0, PICK_DRIVES.1);
    wait_until("applets", || {
        dock(&settings).applets
            == center(&[
                "show-apps",
                "apps",
                "separator",
                "minimized",
                "separator#2",
                "folders",
                "trash",
                "drives",
            ])
    });
}

#[test]
fn another_separator_goes_last() {
    let settings = applets();
    settings.click_to_open(ADD_APPLET.0, ADD_APPLET.1);
    settings.click(PICK_SEPARATOR.0, PICK_SEPARATOR.1);
    wait_until("applets", || {
        dock(&settings).applets
            == center(&[
                "show-apps",
                "apps",
                "separator",
                "minimized",
                "separator#2",
                "folders",
                "drives",
                "trash",
                "separator#3",
            ])
    });
}

#[test]
fn the_applets_reset_to_their_defaults() {
    const RESET: (i32, i32) = (563, 738);
    let settings = applets();
    settings.click(REMOVE_DRIVES.0, REMOVE_DRIVES.1);
    settings.click(REMOVE_SHOW_APPS.0, REMOVE_SHOW_APPS.1);
    wait_until("applets", || {
        dock(&settings).applets
            == center(&[
                "apps",
                "separator",
                "minimized",
                "separator#2",
                "folders",
                "trash",
            ])
    });
    settings.click_to_open(RESET_APPLETS.0, RESET_APPLETS.1);
    settings.click(RESET.0, RESET.1);
    wait_until("applets", || {
        dock(&settings).applets == groups::Dock::default().applets
    });
}

#[test]
fn dragging_the_trash_first() {
    const TRASH_HANDLE: (i32, i32) = (290, 1263);
    const ABOVE_FOLDERS: (i32, i32) = (290, 1130);
    let settings = applets();
    settings
        .session
        .compositor()
        .drag(TRASH_HANDLE, ABOVE_FOLDERS);
    wait_until("applets", || {
        dock(&settings).applets
            == center(&[
                "show-apps",
                "apps",
                "separator",
                "minimized",
                "separator#2",
                "trash",
                "folders",
                "drives",
            ])
    });
}

#[test]
fn the_trash_goes_to_the_end_of_a_dock_along_its_whole_edge() {
    const WHOLE_EDGE: (i32, i32) = (887, 300);
    const TRASH_MENU: (i32, i32) = (844, 1263);
    const MOVE_TO_END: (i32, i32) = (835, 1437);
    let settings = applets();
    settings.click(WHOLE_EDGE.0, WHOLE_EDGE.1);
    wait_until("whole-edge", || dock(&settings).whole_edge);
    settings.click_to_open(TRASH_MENU.0, TRASH_MENU.1);
    settings.click(MOVE_TO_END.0, MOVE_TO_END.1);
    wait_until("applets", || {
        dock(&settings).applets
            == placed(&[
                ("center", "show-apps"),
                ("center", "apps"),
                ("center", "separator"),
                ("center", "minimized"),
                ("center", "separator#2"),
                ("center", "folders"),
                ("center", "drives"),
                ("end", "trash"),
            ])
    });
}

#[test]
fn a_folder_is_listed_and_taken_off() {
    let settings = folders();
    settings.click(REMOVE_FOLDER.0, REMOVE_FOLDER.1);
    wait_until("the folder taken off", || {
        dock(&settings).folders.is_empty()
    });
}
