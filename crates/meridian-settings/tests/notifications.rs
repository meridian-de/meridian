use super::*;

fn own(settings: &Settings) -> meridian_config::groups::Notifications {
    settings.session.config().get()
}

fn with_an_app() -> Settings {
    with_an_app_and(false)
}

fn with_an_app_and(motor: bool) -> Settings {
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 900)
            .config(|notifying: &mut groups::NotifyingApps| {
                notifying.apps = vec![groups::NotifyingApp {
                    name: "tester".to_owned(),
                    id: "Tester".to_owned(),
                }];
            }),
        |session| {
            if motor {
                session.compositor().fake(Fake::Motor(true));
            }
        },
    );
    settings.open(Page::Notifications);
    settings
}

#[test]
fn notification_dots_off() {
    let settings = with_an_app();
    settings.click_on(Role::ToggleButton, "Notification Dots");
    wait_until("dots to be off", || !own(&settings).dots);
}

#[test]
fn do_not_disturb_by_hand() {
    let settings = with_an_app();
    settings.click_on(Role::ToggleButton, "Do Not Disturb");
    wait_until("Do Not Disturb on", || toggles(&settings).do_not_disturb);
}

#[test]
fn do_not_disturb_on_a_schedule() {
    let settings = with_an_app();
    settings.click_on(Role::ToggleButton, "Do Not Disturb on a Schedule");
    wait_until("the schedule to be on", || {
        own(&settings).do_not_disturb_scheduled
    });
    // The hour it starts at, a step later.
    let (x, y) = settings.views(&[(Role::Panel, "From")], Role::Button, "Increase")[0].middle();
    settings.click(x, y);
    wait_until("it to start at eleven", || {
        own(&settings).do_not_disturb_from == 23 * 60
    });
}

const APPS: (Role, &str) = (Role::Panel, "Apps");

fn tester_switch(settings: &Settings, name: &str) {
    settings.click_on(Role::Button, "Tester");
    settings.click_within(&[APPS], Role::ToggleButton, name);
}

#[test]
fn an_app_kept_quiet() {
    let settings = with_an_app();
    tester_switch(&settings, "Sound");
    wait_until("the tester quiet", || {
        own(&settings).apps_without_sound == ["tester"]
    });
}

#[test]
fn an_app_without_its_dot() {
    let settings = with_an_app();
    tester_switch(&settings, "Notification Dot");
    wait_until("the app without its dot", || {
        own(&settings).apps_without_dots == ["tester"]
    });
}

#[test]
fn an_app_whose_notifications_do_not_vibrate() {
    let settings = with_an_app_and(true);
    tester_switch(&settings, "Vibrate");
    wait_until("the app without vibration", || {
        own(&settings).apps_without_vibration == ["tester"]
    });
}
