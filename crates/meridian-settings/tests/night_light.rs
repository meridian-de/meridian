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
