use super::*;

fn settings() -> Settings {
    let settings = Settings::standard().tall(860);
    settings.open(Page::Panel);
    settings
}

#[test]
fn am_pm() {
    let settings = settings();
    settings.pick(309, &["End"]);
    wait_until("a 12-hour clock", || {
        panel(&settings).clock_format == groups::HourFormat::TwelveHour
    });
}

#[test]
fn no_date() {
    let settings = settings();
    settings.click(SWITCH_X, 364);
    wait_until("no date", || !panel(&settings).clock_date);
}

#[test]
fn the_weekday_and_seconds() {
    let settings = settings();
    settings.click(SWITCH_X, 419);
    wait_until("the weekday", || panel(&settings).clock_weekday);
    settings.click(SWITCH_X, 474);
    wait_until("the seconds", || panel(&settings).clock_seconds);
}

#[test]
fn week_numbers_in_the_calendar() {
    let settings = settings();
    settings.click(SWITCH_X, 529);
    wait_until("week numbers on", || panel(&settings).week_numbers);
}
