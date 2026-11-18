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
    const DOTS: (i32, i32) = (840, 97);
    let settings = with_an_app();
    settings.click(DOTS.0, DOTS.1);
    wait_until("dots to be off", || !own(&settings).dots);
}

#[test]
fn do_not_disturb_by_hand() {
    const DO_NOT_DISTURB: (i32, i32) = (840, 152);
    let settings = with_an_app();
    settings.click(DO_NOT_DISTURB.0, DO_NOT_DISTURB.1);
    wait_until("Do Not Disturb on", || toggles(&settings).do_not_disturb);
}

#[test]
fn do_not_disturb_on_a_schedule() {
    const SCHEDULED: (i32, i32) = (815, 207);
    // Once it is, the hour it starts at, a step later.
    const LATER_FROM: (i32, i32) = (728, 262);
    let settings = with_an_app();
    settings.click(SCHEDULED.0, SCHEDULED.1);
    wait_until("the schedule to be on", || {
        own(&settings).do_not_disturb_scheduled
    });
    settings.click(LATER_FROM.0, LATER_FROM.1);
    wait_until("it to start at eleven", || {
        own(&settings).do_not_disturb_from == 23 * 60
    });
}

const TESTER: (i32, i32) = (600, 396);

#[test]
fn an_app_kept_quiet() {
    // Under it, once it is open: Notifications, Banners, then Sound.
    const SOUND: (i32, i32) = (840, 561);
    let settings = with_an_app();
    settings.click(TESTER.0, TESTER.1);
    settings.click(SOUND.0, SOUND.1);
    wait_until("the tester quiet", || {
        own(&settings).apps_without_sound == ["tester"]
    });
}

#[test]
fn an_app_without_its_dot() {
    // Under it, after On the Lock Screen.
    const DOT: (i32, i32) = (840, 671);
    let settings = with_an_app();
    settings.click(TESTER.0, TESTER.1);
    settings.click(DOT.0, DOT.1);
    wait_until("the app without its dot", || {
        own(&settings).apps_without_dots == ["tester"]
    });
}

#[test]
fn an_app_whose_notifications_do_not_vibrate() {
    // Under it on a device with a motor, after Sound.
    const VIBRATE: (i32, i32) = (840, 616);
    let settings = with_an_app_and(true);
    settings.click(TESTER.0, TESTER.1);
    settings.click(VIBRATE.0, VIBRATE.1);
    wait_until("the app without vibration", || {
        own(&settings).apps_without_vibration == ["tester"]
    });
}
