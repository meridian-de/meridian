use super::*;

fn settings() -> Settings {
    let settings = Settings::standard();
    settings.open(Page::Behaviour);
    settings
}

#[test]
fn windows_cascaded_as_they_open() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Cascade New Windows");
    wait_until("cascade-windows on", || windows(&settings).cascade_windows);
}

#[test]
fn resizing_with_the_middle_button() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Resize with Right Button");
    wait_until("resize-with-right-button off", || {
        !windows(&settings).resize_with_right_button
    });
}

#[test]
fn no_tiling_at_the_edges() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Tile at Screen Edges");
    wait_until("edge-tiling off", || !windows(&settings).edge_tiling);
}

#[test]
fn no_gaps_between_windows() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Window Gaps");
    wait_until("window-gaps off", || !windows(&settings).window_gaps);
}

#[test]
fn more_room_between_and_around_windows() {
    let settings = settings();
    settings.click_on(Role::Panel, "Window Gaps");
    // Room between windows, then room around them.
    let increase = |row: usize| {
        let (x, y) = settings.views(&[], Role::Button, "Increase")[row].middle();
        settings.click(x, y);
    };
    increase(0);
    wait_until("9 pixels", || windows(&settings).tile_gap_inner == 9);
    increase(1);
    wait_until("9 pixels", || windows(&settings).tile_gap_outer == 9);
}

#[test]
fn windows_opened_in_the_terminal_s_place() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Open in the Terminal's Place");
    wait_until("swallow-terminals on", || {
        windows(&settings).swallow_terminals
    });
}

#[test]
fn no_snap_layouts() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Snap Layouts");
    wait_until("snap-layouts off", || !windows(&settings).snap_layouts);
}

#[test]
fn no_hot_corner() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Hot Corner");
    wait_until("hot-corner off", || !windows(&settings).hot_corner);
}

#[test]
fn the_top_bar_hidden_in_the_overview() {
    let settings = Settings::standard().tall(1025);
    settings.open(Page::Behaviour);
    settings.click_on(Role::ToggleButton, "Hide the Top Bar");
    wait_until("overview-hides-top-bar on", || {
        windows(&settings).overview_hides_top_bar
    });
}

#[test]
fn the_dock_hidden_in_the_overview() {
    let settings = Settings::standard().tall(1025);
    settings.open(Page::Behaviour);
    settings.click_on(Role::ToggleButton, "Hide the Dock");
    wait_until("overview-hides-dock on", || {
        windows(&settings).overview_hides_dock
    });
}

#[test]
fn one_finger_from_the_bottom_for_three() {
    let settings = Settings::standard().tall(1025);
    settings.open(Page::Behaviour);
    settings.click_on(Role::ToggleButton, "One Finger from the Bottom");
    wait_until("bottom-edge-gestures on", || {
        device(&settings).bottom_edge_gestures
    });
}

#[test]
fn frame_rates_shown() {
    let settings = Settings::start(Session::builder().size(1600, 1300)).tall(1260);
    settings.open(Page::Behaviour);
    settings.click_on(Role::ToggleButton, "Frame Rate and Delays");
    wait_until("the overlay on", || performance(&settings).overlay);
}

const CPU: &str = "Prioritize CPU for the Focused App";
const VRAM: &str = "Prioritize VRAM for the Focused App";

#[test]
fn cpu_not_prioritized_for_the_focused_app() {
    let settings = Settings::start(Session::builder().size(1600, 1400).cgroups()).tall(1370);
    settings.open(Page::Behaviour);
    settings.click_on(Role::ToggleButton, CPU);
    wait_until("CPU priority off", || {
        !performance(&settings).cpu_for_focused_app
    });
}

#[test]
fn vram_not_prioritized_for_the_focused_app() {
    let settings = Settings::start(Session::builder().size(1600, 1400).cgroups()).tall(1370);
    settings.open(Page::Behaviour);
    settings.click_on(Role::ToggleButton, VRAM);
    wait_until("VRAM priority off", || {
        !performance(&settings).vram_for_focused_app
    });
}

#[test]
fn no_priority_rows_where_the_system_does_not_support_them() {
    let settings = Settings::start(Session::builder().size(1600, 1400)).tall(1370);
    settings.open(Page::Behaviour);
    settings.click_on(Role::ToggleButton, "Num Lock On at Start");
    wait_until("num-lock-at-start off", || {
        !device(&settings).num_lock_at_start
    });
    let views = settings.access().views(APPLICATION);
    assert!(
        !views
            .iter()
            .any(|view| view.name == CPU || view.name == VRAM)
    );
}

#[test]
fn num_lock_off_at_start() {
    let settings = Settings::start(Session::builder().size(1600, 1500)).tall(1430);
    settings.open(Page::Behaviour);
    settings.click_on(Role::ToggleButton, "Num Lock On at Start");
    wait_until("num-lock-at-start off", || {
        !device(&settings).num_lock_at_start
    });
}

#[test]
fn screenshots_back_in_the_pictures() {
    let settings = Settings::standard().tall(1025);
    settings.open(Page::Behaviour);
    change_screenshots(&settings, |screenshots| {
        "/tmp/shots".clone_into(&mut screenshots.folder);
    });
    settings.click_on(Role::Button, "Save to the Pictures Folder");
    wait_until("the Pictures folder", || {
        screenshots(&settings).folder.is_empty()
    });
}

#[test]
fn screenshots_squeezed_small() {
    let settings = Settings::standard().tall(1025);
    settings.open(Page::Behaviour);
    settings.choose("Compression", &["Down", "Down"]);
    wait_until("small files", || {
        screenshots(&settings).compression == groups::Compression::Small
    });
}

fn recordings() -> Settings {
    let settings = Settings::start(Session::builder().size(1600, 1200)).tall(1170);
    settings.open(Page::Behaviour);
    settings
}

#[test]
fn recordings_back_in_the_videos() {
    let settings = recordings();
    change_screenshots(&settings, |screenshots| {
        "/tmp/recordings".clone_into(&mut screenshots.recording_folder);
    });
    settings.click_on(Role::Button, "Save to the Videos Folder");
    wait_until("the Videos folder", || {
        screenshots(&settings).recording_folder.is_empty()
    });
}

#[test]
fn recordings_of_high_quality() {
    let settings = recordings();
    settings.choose("Quality", &["Down", "Down"]);
    wait_until("high quality", || {
        screenshots(&settings).recording_quality == groups::RecordingQuality::High
    });
}

fn spiral_desktop_installed(session: &Session) {
    use std::os::unix::fs::PermissionsExt;
    let bin = session.directory().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let program = bin.join("spiral-desktop");
    std::fs::write(&program, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let autostart = session.directory().join("config").join("autostart");
    std::fs::create_dir_all(&autostart).unwrap();
    std::fs::write(
        autostart.join("io.github.sachesi.spiral.Desktop.desktop"),
        "[Desktop Entry]\nType=Application\nName=Desktop Icons\nExec=spiral-desktop\nOnlyShowIn=meridian;\n",
    )
    .unwrap();
}

#[test]
fn desktop_icons_toggled_and_hidden_in_the_overview() {
    let settings = Settings::prepared(
        Session::builder().size(1600, 1500),
        spiral_desktop_installed,
    )
    .tall(1430);
    settings.open(Page::Behaviour);
    settings.click_on(Role::ToggleButton, "Icons in the Overview");
    wait_until("overview-shows-desktop-icons off", || {
        !windows(&settings).overview_shows_desktop_icons
    });
    settings.click_on(Role::ToggleButton, "Icons on the Desktop");
    wait_until("desktop icons autostart hidden", || {
        std::fs::read_to_string(
            settings
                .session
                .directory()
                .join("config/autostart/io.github.sachesi.spiral.Desktop.desktop"),
        )
        .is_ok_and(|entry| entry.contains("Hidden=true"))
    });
}
