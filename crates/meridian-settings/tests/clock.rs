use super::*;

fn settings() -> Settings {
    let settings = Settings::standard().tall(860);
    settings.open(Page::Panel);
    settings
}

#[test]
fn am_pm() {
    let settings = settings();
    settings.choose("Time Format", &["End"]);
    wait_until("a 12-hour clock", || {
        panel(&settings).clock_format == groups::HourFormat::TwelveHour
    });
}

#[test]
fn no_date() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Show the Date");
    wait_until("no date", || !panel(&settings).clock_date);
}

#[test]
fn the_weekday_and_seconds() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Show the Weekday");
    wait_until("the weekday", || panel(&settings).clock_weekday);
    settings.click_on(Role::ToggleButton, "Show Seconds");
    wait_until("the seconds", || panel(&settings).clock_seconds);
}

#[test]
fn week_numbers_in_the_calendar() {
    let settings = settings();
    settings.click_on(Role::ToggleButton, "Week Numbers in the Calendar");
    wait_until("week numbers on", || panel(&settings).week_numbers);
}
