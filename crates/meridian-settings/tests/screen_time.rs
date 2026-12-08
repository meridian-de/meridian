use super::*;

fn keep_screen_time(session: &Session) {
    (session.config())
        .update(|privacy: &mut groups::Privacy| privacy.screen_time = true)
        .expect("the privacy settings written");
}

fn write_days(session: &Session, days: &[&[(&str, u64)]]) {
    let mut keyfile = meridian_desktop::KeyFile::new();
    let today = jiff::ZonedDateTime::now().date();
    for (back, apps) in (0..).zip(days) {
        let day = today
            .checked_sub(jiff::Span::new().days(back))
            .expect("valid day")
            .to_string();
        let total: u64 = apps.iter().map(|(_, seconds)| seconds).sum();
        keyfile.set_uint64(&day, "total", total);
        for (app, seconds) in *apps {
            keyfile.set_uint64(&day, app, *seconds);
        }
    }
    let folder = session.directory().join("state/meridian");
    std::fs::create_dir_all(&folder).expect("state dir");
    keyfile
        .save(&folder.join("screen-time"))
        .expect("screen-time keyfile");
}

fn kept(days: &[&[(&str, u64)]]) -> Settings {
    let settings = Settings::prepared(Session::builder().size(1600, 900), |session| {
        keep_screen_time(session);
        write_days(session, days);
    })
    .tall(900);
    settings.open(Page::ScreenTime);
    settings
}

const KEEP: (Role, &str) = (Role::ToggleButton, "Keep Screen Time");
const TODAY_X: i32 = 854;
const YESTERDAY_X: i32 = 768;
/// Up the chart, where a bar of two hours reaches and one of one does
/// not.
const HIGH: i32 = 231;
const LOW: i32 = 301;
/// The second app's icon, the page's background once there is none.
const SECOND_APP: (i32, i32) = (299, 503);
const EMPTY: (i32, i32) = (400, 628);
const CHOSEN: [u8; 3] = [0x0F, 0x8B, 0x8D];

fn two_days() -> Settings {
    kept(&[
        &[("org.meridian.Settings", 5400), ("beside", 1800)],
        &[("beside", 3600)],
    ])
}

#[test]
fn a_removed_app_shows_by_its_kept_icon() {
    let settings = Settings::prepared(Session::builder().size(1600, 900), |session| {
        keep_screen_time(session);
        let mut keyfile = meridian_desktop::KeyFile::new();
        let today = jiff::ZonedDateTime::now().date().to_string();
        keyfile.set_uint64(&today, "total", 600);
        keyfile.set_uint64(&today, "org.example.Gone", 600);
        let folder = session.directory().join("state/meridian");
        std::fs::create_dir_all(&folder).expect("state dir");
        keyfile
            .save(&folder.join("screen-time"))
            .expect("screen-time keyfile");
        kept_app(session, "org.example.Gone");
    })
    .tall(900);
    settings.open(Page::ScreenTime);
    settings.wait_kept_icon(283..316, 430..520);
}

#[test]
fn keeping_screen_time() {
    let settings = Settings::standard().tall(900);
    settings.open(Page::ScreenTime);
    settings.click_on(KEEP.0, KEEP.1);
    wait_until("screen time kept", || privacy(&settings).screen_time);
}

#[test]
fn turning_screen_time_off_asks_first() {
    let settings = two_days();
    let (x, y) = settings.place(KEEP.0, KEEP.1);
    settings.click_to_open(x, y);
    assert!(privacy(&settings).screen_time);
    settings.keys(&["Escape"]);
    settings.wait_still();
    assert!(privacy(&settings).screen_time);
    assert_eq!(settings.pixel(TODAY_X, HIGH), CHOSEN, "the week went");
    let (x, y) = settings.place(KEEP.0, KEEP.1);
    settings.click_to_open(x, y);
    settings.keys(&["Tab", "Return"]);
    wait_until("screen time forgotten", || !privacy(&settings).screen_time);
}

#[test]
fn each_day_has_a_bar_as_long_as_its_time() {
    let settings = two_days();
    assert_eq!(settings.pixel(TODAY_X, HIGH), CHOSEN);
    assert_ne!(settings.pixel(YESTERDAY_X, HIGH), CHOSEN);
    assert_ne!(
        settings.pixel(YESTERDAY_X, LOW),
        settings.pixel(EMPTY.0, EMPTY.1)
    );
}

#[test]
fn the_days_follow_what_is_written_down_while_shown() {
    let settings = kept(&[&[("beside", 3600)], &[("beside", 7200)]]);
    assert_ne!(settings.pixel(TODAY_X, HIGH), CHOSEN);
    write_days(
        &settings.session,
        &[&[("beside", 7200)], &[("beside", 7200)]],
    );
    wait_until("today's bar grown", || {
        settings.pixel(TODAY_X, HIGH) == CHOSEN
    });
}

#[test]
fn a_day_chosen_shows_its_apps() {
    let settings = two_days();
    assert_ne!(
        settings.pixel(SECOND_APP.0, SECOND_APP.1),
        settings.pixel(EMPTY.0, EMPTY.1)
    );
    settings.click(YESTERDAY_X, LOW);
    wait_until("yesterday chosen", || {
        settings.pixel(YESTERDAY_X, LOW) == CHOSEN
    });
    assert_eq!(
        settings.pixel(SECOND_APP.0, SECOND_APP.1),
        settings.pixel(EMPTY.0, EMPTY.1)
    );
}
