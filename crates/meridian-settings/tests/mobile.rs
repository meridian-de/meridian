use meridian_config::groups::{self, Mobile};

use super::*;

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
    settings.click_on(Role::PageTab, "Mobile");
    settings.click_on(Role::ToggleButton, "Battery Percentage");
    wait_until("the percentage written", || {
        mobile(&settings).battery_percentage
    });
}

#[test]
fn out_of_the_mobile_layout_its_page_is_not_listed() {
    let settings = on_a_phone_this_tall(1000).at(Page::Dock);
    // Listed while on a phone.
    settings.place(Role::PageTab, "Mobile");
    (settings.session.config())
        .update(|device: &mut groups::DeviceSettings| {
            device.device_type = DeviceType::Desktop;
        })
        .expect("the device type written");
    wait_until("the page gone from the sidebar", || {
        let views = settings.access().views(APPLICATION);
        !views
            .iter()
            .any(|view| view.role == Role::PageTab as u32 && view.name == "Mobile")
    });
}

#[test]
fn the_clock_leaves_the_system_s_format_for_its_own() {
    let settings = on_a_phone().at(Page::Mobile);
    settings.click_on(Role::ToggleButton, "24-Hour Clock");
    wait_until("12 hours", || {
        mobile(&settings).clock_format == groups::ClockFormat::TwelveHour
    });
    settings.click_on(Role::ToggleButton, "24-Hour Clock");
    wait_until("24 hours", || {
        mobile(&settings).clock_format == groups::ClockFormat::TwentyFourHour
    });
}

#[test]
fn side_room_is_set_by_its_slider() {
    let settings = on_a_phone().at(Page::Mobile);
    let (x, y) = along(&settings.view(&[], Role::Slider, "Side Room"), 0.5);
    settings.click(x, y);
    wait_until("side room about half its most", || {
        (40..=56).contains(&mobile(&settings).side_room)
    });
}

#[test]
fn the_bar_s_height_is_its_own() {
    let settings = on_a_phone().at(Page::Mobile);
    let (x, y) = along(&settings.view(&[], Role::Slider, "Height"), 0.5);
    settings.click(x, y);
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
    settings.click_on(Role::ToggleButton, "Search Field");
    wait_until("no search field", || !mobile(&settings).home_search);
}

#[test]
fn home_s_grid_is_chosen() {
    let settings = on_a_phone().at(Page::Mobile);
    settings.choose("Home Grid", &["End"]);
    wait_until("6x6", || mobile(&settings).home_grid == "6x6");
}

#[test]
fn home_s_icon_size_is_chosen() {
    let settings = on_a_phone().at(Page::Mobile);
    settings.choose("Icon Size", &["End"]);
    wait_until("large icons", || {
        mobile(&settings).home_icon_size == groups::IconSize::Large
    });
}

#[test]
fn the_dock_s_style_is_kept() {
    let settings = on_a_phone().at(Page::Mobile);
    settings.choose("Style", &["End"]);
    wait_until("a solid dock", || {
        mobile(&settings).dock_style == groups::DockStyle::Solid
    });
}
