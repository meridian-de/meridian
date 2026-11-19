use meridian_config::groups;

use super::*;

const REMOVE: (Role, &str) = (Role::Button, "Remove");
const CENTER: (Role, &str) = (Role::Panel, "Center");

fn open_settings(settings: &Settings, name: &str) {
    let (x, y) = settings.place_within(&[CENTER, (Role::Panel, name)], Role::Button, "Menu");
    settings.open_applet_settings(x, y);
}

fn remove(settings: &Settings, name: &str) {
    settings.click_within(&[CENTER, (Role::Panel, name)], REMOVE.0, REMOVE.1);
}

fn add(settings: &Settings, name: &str) {
    let (x, y) = settings.place_within(&[CENTER], Role::Button, "Add Applet");
    settings.click_to_open(x, y);
    settings.click_within(&[(Role::Dialog, "Add Applet")], Role::Button, name);
}

fn slider_end(settings: &Settings, name: &str) -> (i32, i32) {
    along(&settings.view(&[], Role::Slider, name), 0.97)
}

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
    let settings = Settings::standard().tall(850).at(Page::Dock);
    settings.choose("Style", &["Home", "Down"]);
    wait_until("style", || {
        dock(&settings).style == groups::EdgeStyle::Solid
    });
    let (x, y) = settings.place(Role::Button, "Color");
    settings.click_to_open(x, y);
    settings.click_on(Role::RadioButton, "#e01b24");
    wait_until("the dock's colour chosen", || {
        dock(&settings).solid_color != "#000000"
    });
    assert_eq!(panel(&settings).solid_color, "#000000");
}

#[test]
fn the_dock_along_the_right_in_landscape() {
    let settings = settings();
    settings.choose("Position in Landscape", &["End"]);
    wait_until("edge-landscape", || {
        dock(&settings).edge_landscape == groups::DockEdge::Right
    });
    assert_eq!(dock(&settings).edge_portrait, groups::DockEdge::Bottom);
}

#[test]
fn hiding_the_dock() {
    let settings = settings();
    settings.choose("Auto-Hide", &["End"]);
    wait_until("visibility", || {
        dock(&settings).visibility == groups::DockVisibility::Autohide
    });
}

#[test]
fn hiding_the_dock_from_windows() {
    let settings = settings();
    settings.choose("Auto-Hide", &["End", "Up"]);
    wait_until("visibility", || {
        dock(&settings).visibility == groups::DockVisibility::Dodge
    });
}

/// A phone's dock keeps out of windows' way until set otherwise, and
/// its row shows so: one down from there hides it always.
#[test]
fn a_phone_s_dock_dodges_windows_until_set() {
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
    settings.choose("Auto-Hide", &["Down"]);
    wait_until("visibility", || {
        dock(&settings).visibility == groups::DockVisibility::Autohide
    });
}

#[test]
fn the_magnification_size() {
    let settings = settings();
    let (x, y) = slider_end(&settings, "Magnification Size");
    settings.click(x, y);
    wait_until("the icons to grow further", || {
        dock(&settings).magnification_scale > 2.3
    });
}

#[test]
fn the_icon_size() {
    let settings = settings();
    assert_eq!(dock(&settings).icon_size, 40);
    let (x, y) = slider_end(&settings, "Icon Size");
    settings.click(x, y);
    wait_until("the icons to grow larger", || {
        dock(&settings).icon_size > 110
    });
}

#[test]
fn only_apps_on_the_workspace_shown() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Only Apps on the Workspace Shown");
    wait_until("current-workspace-only", || {
        dock(&settings).current_workspace_only
    });
}

#[test]
fn running_apps_left_off_the_dock() {
    let settings = applets();
    open_settings(&settings, "Apps");
    settings.click_on(Role::ToggleButton, "Show Running Apps");
    wait_until("show-running-apps", || !dock(&settings).show_running_apps);
}

#[test]
fn minimized_apps_kept() {
    let settings = applets();
    open_settings(&settings, "Minimized Windows");
    settings.click_on(Role::ToggleButton, "Hide Their Apps");
    wait_until("hide-minimized-apps", || {
        !dock(&settings).hide_minimized_apps
    });
}

#[test]
fn minimized_windows_drawing_live() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Live Previews");
    wait_until("live-previews", || dock(&settings).live_previews);
}

#[test]
fn show_apps_leaves_the_dock() {
    let settings = applets();
    remove(&settings, "Show Apps");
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
    open_settings(&settings, "Show Apps");
    settings.click_on(Role::RadioButton, "Squares");
    wait_until("launcher-icon", || {
        dock(&settings).launcher_icon == "view-grid-symbolic"
    });
}

#[test]
fn downloads_leave_the_dock() {
    let settings = folders();
    settings.click_on(Role::ToggleButton, "Downloads");
    wait_until("show-downloads", || !dock(&settings).show_downloads);
}

#[test]
fn drives_leave_the_dock_and_come_back_last() {
    let settings = applets();
    remove(&settings, "Drives");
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
    add(&settings, "Drives");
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
    add(&settings, "Separator");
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
    let settings = applets();
    remove(&settings, "Drives");
    remove(&settings, "Show Apps");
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
    let (x, y) = settings.place(Role::Button, "Reset to Defaults");
    settings.click_to_open(x, y);
    settings.click_on(Role::Button, "Reset");
    wait_until("applets", || {
        dock(&settings).applets == groups::Dock::default().applets
    });
}

#[test]
fn dragging_the_trash_first() {
    let settings = applets();
    let trash = settings.view(&[CENTER], Role::Panel, "Trash");
    let folders = settings.view(&[CENTER], Role::Panel, "Folders");
    settings.session.compositor().drag(
        (trash.x + 21, trash.y + trash.height / 2),
        (folders.x + 21, folders.y + 8),
    );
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
    let settings = applets();
    settings.click_on(Role::ToggleButton, "Along the Whole Edge");
    wait_until("whole-edge", || dock(&settings).whole_edge);
    let (x, y) = settings.place_within(&[CENTER, (Role::Panel, "Trash")], Role::Button, "Menu");
    settings.click_to_open(x, y);
    settings.click_on(Role::MenuItem, "Move to End");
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
    settings.click_within(&[(Role::Panel, "Projects")], REMOVE.0, REMOVE.1);
    wait_until("the folder taken off", || {
        dock(&settings).folders.is_empty()
    });
}
