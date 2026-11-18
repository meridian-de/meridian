use super::*;

fn settings() -> Settings {
    let settings = Settings::standard();
    settings.open(Page::Behaviour);
    settings
}

#[test]
fn windows_cascaded_as_they_open() {
    let settings = settings();
    settings.click(SWITCH_X, 137);
    wait_until("cascade-windows on", || windows(&settings).cascade_windows);
}

#[test]
fn resizing_with_the_middle_button() {
    let settings = settings();
    settings.click(SWITCH_X, 192);
    wait_until("resize-with-right-button off", || {
        !windows(&settings).resize_with_right_button
    });
}

#[test]
fn no_tiling_at_the_edges() {
    let settings = settings();
    settings.click(SWITCH_X, 247);
    wait_until("edge-tiling off", || !windows(&settings).edge_tiling);
}

const GAPS: i32 = 290;
const GAPS_SWITCH: i32 = 856;

#[test]
fn no_gaps_between_windows() {
    let settings = settings();
    settings.click(GAPS_SWITCH, GAPS);
    wait_until("window-gaps off", || !windows(&settings).window_gaps);
}

#[test]
fn more_room_between_and_around_windows() {
    const MORE_BETWEEN: (i32, i32) = (888, 345);
    const MORE_AROUND: (i32, i32) = (888, 400);
    let settings = settings();
    settings.click(ROW_X, GAPS);
    settings.click(MORE_BETWEEN.0, MORE_BETWEEN.1);
    wait_until("9 pixels", || windows(&settings).tile_gap_inner == 9);
    settings.click(MORE_AROUND.0, MORE_AROUND.1);
    wait_until("9 pixels", || windows(&settings).tile_gap_outer == 9);
}

#[test]
fn windows_opened_in_the_terminal_s_place() {
    let settings = settings();
    settings.click(SWITCH_X, 412);
    wait_until("swallow-terminals on", || {
        windows(&settings).swallow_terminals
    });
}

#[test]
fn no_snap_layouts() {
    let settings = settings();
    settings.click(SWITCH_X, 357);
    wait_until("snap-layouts off", || !windows(&settings).snap_layouts);
}

#[test]
fn no_hot_corner() {
    let settings = settings();
    settings.click(SWITCH_X, 530);
    wait_until("hot-corner off", || !windows(&settings).hot_corner);
}

#[test]
fn the_top_bar_hidden_in_the_overview() {
    let settings = Settings::standard().tall(1025);
    settings.open(Page::Behaviour);
    settings.click(SWITCH_X, 585);
    wait_until("overview-hides-top-bar on", || {
        windows(&settings).overview_hides_top_bar
    });
}

#[test]
fn the_dock_hidden_in_the_overview() {
    let settings = Settings::standard().tall(1025);
    settings.open(Page::Behaviour);
    settings.click(SWITCH_X, 640);
    wait_until("overview-hides-dock on", || {
        windows(&settings).overview_hides_dock
    });
}

#[test]
fn one_finger_from_the_bottom_for_three() {
    let settings = Settings::standard().tall(1025);
    settings.open(Page::Behaviour);
    settings.click(SWITCH_X, 695);
    wait_until("bottom-edge-gestures on", || {
        device(&settings).bottom_edge_gestures
    });
}

#[test]
fn frame_rates_shown() {
    let settings = Settings::start(Session::builder().size(1600, 1300)).tall(1260);
    settings.open(Page::Behaviour);
    settings.click(SWITCH_X, 1130);
    wait_until("the overlay on", || performance(&settings).overlay);
}

/// Where the CPU row is, below the frame rates, and the VRAM row below
/// it.
const CPU: i32 = 1184;
const VRAM: i32 = 1238;

fn wait_priority_rows(settings: &Settings) {
    const ON: [u8; 3] = [0x0F, 0x8B, 0x8D];
    wait_until("the CPU and VRAM rows", || {
        settings.pixel(SWITCH_X - 12, CPU) == ON
    });
}

#[test]
fn cpu_not_prioritized_for_the_focused_app() {
    let settings = Settings::start(Session::builder().size(1600, 1400).cgroups()).tall(1370);
    settings.open(Page::Behaviour);
    wait_priority_rows(&settings);
    settings.click(SWITCH_X, CPU);
    wait_until("CPU priority off", || {
        !performance(&settings).cpu_for_focused_app
    });
}

#[test]
fn vram_not_prioritized_for_the_focused_app() {
    let settings = Settings::start(Session::builder().size(1600, 1400).cgroups()).tall(1370);
    settings.open(Page::Behaviour);
    wait_priority_rows(&settings);
    settings.click(SWITCH_X, VRAM);
    wait_until("VRAM priority off", || {
        !performance(&settings).vram_for_focused_app
    });
}

#[test]
fn no_priority_rows_where_the_system_does_not_support_them() {
    let settings = Settings::start(Session::builder().size(1600, 1400)).tall(1370);
    settings.open(Page::Behaviour);
    settings.session.compositor().settle();
    settings.click(SWITCH_X, CPU);
    settings.click(SWITCH_X, VRAM);
    settings.session.compositor().settle();
    assert_eq!(performance(&settings), groups::Performance::default());
}

#[test]
fn num_lock_off_at_start() {
    const NUM_LOCK: i32 = 1265;
    let settings = Settings::start(Session::builder().size(1600, 1500)).tall(1430);
    settings.open(Page::Behaviour);
    settings.click(SWITCH_X, NUM_LOCK);
    wait_until("num-lock-at-start off", || {
        !device(&settings).num_lock_at_start
    });
}

#[test]
fn screenshots_back_in_the_pictures() {
    const RESET_FOLDER: (i32, i32) = (888, 801);
    let settings = Settings::standard().tall(1025);
    settings.open(Page::Behaviour);
    change_screenshots(&settings, |screenshots| {
        "/tmp/shots".clone_into(&mut screenshots.folder);
    });
    settings.session.compositor().settle();
    settings.click(RESET_FOLDER.0, RESET_FOLDER.1);
    wait_until("the Pictures folder", || {
        screenshots(&settings).folder.is_empty()
    });
}

#[test]
fn screenshots_squeezed_small() {
    const COMPRESSION: i32 = 856;
    let settings = Settings::standard().tall(1025);
    settings.open(Page::Behaviour);
    settings.pick(COMPRESSION, &["Down", "Down"]);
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
    const RESET_FOLDER: (i32, i32) = (888, 974);
    let settings = recordings();
    change_screenshots(&settings, |screenshots| {
        "/tmp/recordings".clone_into(&mut screenshots.recording_folder);
    });
    settings.session.compositor().settle();
    settings.click(RESET_FOLDER.0, RESET_FOLDER.1);
    wait_until("the Videos folder", || {
        screenshots(&settings).recording_folder.is_empty()
    });
}

#[test]
fn recordings_of_high_quality() {
    const QUALITY: i32 = 1029;
    let settings = recordings();
    settings.pick(QUALITY, &["Down", "Down"]);
    wait_until("high quality", || {
        screenshots(&settings).recording_quality == groups::RecordingQuality::High
    });
}
