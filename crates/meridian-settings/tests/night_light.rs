use super::*;

const NIGHT_LIGHT: &str = "Night Light";
const ONLY_AT_NIGHT: &str = "Only at Night";

fn settings() -> Settings {
    let settings = Settings::standard().tall(900);
    settings.open(Page::Displays);
    settings
}

#[test]
fn night_light_turned_on() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, NIGHT_LIGHT);
    wait_until("the night light", || displays(&settings).night_light);
}

#[test]
fn night_light_only_at_night_is_chosen() {
    let settings = settings();
    // All the time unless chosen, and not to be chosen while off.
    settings.click_on(Role::ToggleButton, ONLY_AT_NIGHT);
    settings.session.compositor().settle();
    assert!(!displays(&settings).night_light_scheduled);
    settings.click_on(Role::ToggleButton, NIGHT_LIGHT);
    wait_until("the night light", || displays(&settings).night_light);
    settings.click_on(Role::ToggleButton, ONLY_AT_NIGHT);
    wait_until("only at night", || {
        displays(&settings).night_light_scheduled
    });
}

#[test]
fn night_light_hours_keep_period_when_typed_in_twelve_hour_format() {
    let settings = settings();
    settings
        .session
        .config()
        .update(|panel: &mut groups::Panel| panel.clock_format = groups::HourFormat::TwelveHour)
        .expect("12-hour clock written");
    settings.click_on(Role::ToggleButton, NIGHT_LIGHT);
    wait_until("the night light", || displays(&settings).night_light);
    settings.click_on(Role::ToggleButton, ONLY_AT_NIGHT);
    wait_until("only at night", || {
        displays(&settings).night_light_scheduled
    });
    let from = (Role::Panel, "From");
    settings.click_within(&[from], Role::Entry, "Hour");
    settings.session.compositor().chord(&["Control_L", "a"]);
    settings.session.compositor().type_text("9");
    settings.keys(&["Return"]);
    wait_until("from hour set to 9 PM", || {
        displays(&settings).night_light_from == 21
    });
    settings.click_within(&[from], Role::Button, "PM");
    wait_until("from hour switched to 9 AM", || {
        displays(&settings).night_light_from == 9
    });
}
