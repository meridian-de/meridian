use meridian_config::groups::{self, Mobile};

use super::*;

const UNDER_DOCK: (i32, i32) = (140, 891);
const SWITCH_X: i32 = 1190;
const CLOCK: i32 = 198;
const BATTERY: i32 = 252;
const HEIGHT: (i32, i32) = (1114, 308);
const SIDE_ROOM: (i32, i32) = (1114, 362);
const SEARCH_FIELD: i32 = 481;
const HOME_GRID: (i32, i32) = (1150, 535);
const ICON_SIZE: (i32, i32) = (1150, 590);
const DOCK_STYLE: (i32, i32) = (1150, 708);

fn mobile(settings: &Settings) -> Mobile {
    settings.session.config().get()
}

fn on_a_phone() -> Settings {
    on_a_phone_this_tall(900)
}

fn on_a_phone_this_tall(height: i32) -> Settings {
    Settings::start(
        Session::builder()
            .size(1600, height)
            .device(DeviceType::Phone),
    )
}

#[test]
fn in_the_mobile_layout_its_page_follows_the_dock_s() {
    let settings = on_a_phone_this_tall(1000).at(Page::Dock);
    settings.click(UNDER_DOCK.0, UNDER_DOCK.1);
    settings.click(SWITCH_X, BATTERY);
    wait_until("the percentage written", || {
        mobile(&settings).battery_percentage
    });
}

#[test]
fn out_of_the_mobile_layout_its_page_is_not_listed() {
    // Settings keeps the size it filled the display at, a little in.
    const UNDER_DOCK: (i32, i32) = (148, 900);
    const DO_NOT_DISTURB: (i32, i32) = (1190, 162);
    let settings = on_a_phone_this_tall(1000).at(Page::Dock);
    (settings.session.config())
        .update(|device: &mut groups::DeviceSettings| {
            device.device_type = DeviceType::Desktop;
        })
        .expect("the device type written");
    settings.session.compositor().settle();
    settings.click(UNDER_DOCK.0, UNDER_DOCK.1);
    settings.click(DO_NOT_DISTURB.0, DO_NOT_DISTURB.1);
    wait_until("Do Not Disturb on", || toggles(&settings).do_not_disturb);
    assert!(!mobile(&settings).battery_percentage);
}

#[test]
fn the_clock_leaves_the_system_s_format_for_its_own() {
    let settings = on_a_phone().at(Page::Mobile);
    settings.click(SWITCH_X, CLOCK);
    wait_until("12 hours", || {
        mobile(&settings).clock_format == groups::ClockFormat::TwelveHour
    });
    settings.click(SWITCH_X, CLOCK);
    wait_until("24 hours", || {
        mobile(&settings).clock_format == groups::ClockFormat::TwentyFourHour
    });
}

#[test]
fn side_room_is_set_by_its_slider() {
    let settings = on_a_phone().at(Page::Mobile);
    settings.click(SIDE_ROOM.0, SIDE_ROOM.1);
    wait_until("side room about half its most", || {
        (40..=56).contains(&mobile(&settings).side_room)
    });
}

#[test]
fn the_bar_s_height_is_its_own() {
    let settings = on_a_phone().at(Page::Mobile);
    settings.click(HEIGHT.0, HEIGHT.1);
    wait_until("the height about halfway", || {
        (44..=52).contains(&mobile(&settings).bar_height)
    });
    assert_eq!(
        panel(&settings).height,
        groups::Panel::default().height,
        "the panel's height"
    );
}

#[test]
fn home_s_search_field_is_switched_off() {
    let settings = on_a_phone().at(Page::Mobile);
    settings.click(SWITCH_X, SEARCH_FIELD);
    wait_until("no search field", || !mobile(&settings).home_search);
}

#[test]
fn home_s_grid_is_chosen() {
    let settings = on_a_phone().at(Page::Mobile);
    settings.click_to_open(HOME_GRID.0, HOME_GRID.1);
    settings.keys(&["End", "Return"]);
    wait_until("6x6", || mobile(&settings).home_grid == "6x6");
}

#[test]
fn home_s_icon_size_is_chosen() {
    let settings = on_a_phone().at(Page::Mobile);
    settings.click_to_open(ICON_SIZE.0, ICON_SIZE.1);
    settings.keys(&["End", "Return"]);
    wait_until("large icons", || {
        mobile(&settings).home_icon_size == groups::IconSize::Large
    });
}

#[test]
fn the_dock_s_style_is_kept() {
    let settings = on_a_phone().at(Page::Mobile);
    settings.click_to_open(DOCK_STYLE.0, DOCK_STYLE.1);
    settings.keys(&["End", "Return"]);
    wait_until("a solid dock", || {
        mobile(&settings).dock_style == groups::DockStyle::Solid
    });
}
