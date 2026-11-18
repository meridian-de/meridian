use super::*;

// Under the one display and the brightness.
const NIGHT_LIGHT: i32 = 758;
const ONLY_AT_NIGHT: i32 = 813;

fn settings() -> Settings {
    let settings = Settings::standard().tall(900);
    settings.open(Page::Displays);
    settings
}

#[test]
fn night_light_turned_on() {
    let settings = settings();
    settings.click(SWITCH_X, NIGHT_LIGHT);
    wait_until("the night light", || displays(&settings).night_light);
}

#[test]
fn night_light_only_at_night_is_chosen() {
    let settings = settings();
    // All the time unless chosen, and not to be chosen while off.
    settings.click(SWITCH_X, ONLY_AT_NIGHT);
    settings.session.compositor().settle();
    assert!(!displays(&settings).night_light_scheduled);
    settings.click(SWITCH_X, NIGHT_LIGHT);
    wait_until("the night light", || displays(&settings).night_light);
    settings.click(SWITCH_X, ONLY_AT_NIGHT);
    wait_until("only at night", || {
        displays(&settings).night_light_scheduled
    });
}
