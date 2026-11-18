use glib::{Variant, prelude::*};
use meridian_config::groups;

use super::*;

fn sound(settings: &Settings) -> groups::Sound {
    settings.session.config().get()
}

const DAEMON: &str = "org.meridian.Daemon";
const AUDIO_PATH: &str = "/org/meridian/Audio";
const AUDIO_XML: &str = r#"<node><interface name="org.meridian.Audio">
  <method name="SetVolume"><arg type="d" direction="in"/></method>
  <method name="SetMuted"><arg type="b" direction="in"/></method>
  <method name="SetDefaultOutput"><arg type="s" direction="in"/></method>
  <method name="SetInputMuted"><arg type="b" direction="in"/></method>
  <method name="SetDefaultInput"><arg type="s" direction="in"/></method>
  <method name="SetInputVolume"><arg type="d" direction="in"/></method>
  <method name="SetStreamVolume"><arg type="u" direction="in"/><arg type="d" direction="in"/></method>
  <method name="SetStreamMuted"><arg type="u" direction="in"/><arg type="b" direction="in"/></method>
  <method name="SetStreamTarget"><arg type="u" direction="in"/><arg type="s" direction="in"/></method>
  <method name="SetBalance"><arg type="d" direction="in"/></method>
  <method name="SetOutputProfile"><arg type="i" direction="in"/></method>
  <method name="SetInputProfile"><arg type="i" direction="in"/></method>
  <method name="Play"><arg type="s" direction="in"/></method>
  <method name="TestChannel"><arg type="s" direction="in"/></method>
  <method name="WatchLevels"/>
  <method name="UnwatchLevels"/>
  <signal name="Levels"><arg type="d"/><arg type="d"/></signal>
  <property name="Available" type="b" access="read"/>
  <property name="Volume" type="d" access="read"/>
  <property name="Muted" type="b" access="read"/>
  <property name="Outputs" type="a(ss)" access="read"/>
  <property name="DefaultOutput" type="s" access="read"/>
  <property name="HasInput" type="b" access="read"/>
  <property name="InputMuted" type="b" access="read"/>
  <property name="Inputs" type="a(ss)" access="read"/>
  <property name="DefaultInput" type="s" access="read"/>
  <property name="InputVolume" type="d" access="read"/>
  <property name="Streams" type="a(usssdbs)" access="read"/>
  <property name="RecordingStreams" type="a(usssdbs)" access="read"/>
  <property name="Balance" type="d" access="read"/>
  <property name="Channels" type="as" access="read"/>
  <property name="OutputProfiles" type="a(is)" access="read"/>
  <property name="OutputProfile" type="i" access="read"/>
  <property name="InputProfiles" type="a(is)" access="read"/>
  <property name="InputProfile" type="i" access="read"/>
</interface></node>"#;

fn daemon(session: &Session) -> Service {
    Service::builder(DAEMON)
        .object_with_properties(
            AUDIO_PATH,
            AUDIO_XML,
            &[
                ("Available", true.to_variant()),
                ("Volume", 0.5.to_variant()),
                ("Muted", false.to_variant()),
                (
                    "Outputs",
                    vec![("one", "Speakers One"), ("two", "Speakers Two")].to_variant(),
                ),
                ("DefaultOutput", "one".to_variant()),
                ("HasInput", true.to_variant()),
                ("InputMuted", false.to_variant()),
                (
                    "Inputs",
                    vec![("headset", "Headset"), ("microphone", "Microphone")].to_variant(),
                ),
                ("DefaultInput", "microphone".to_variant()),
                ("InputVolume", 0.5.to_variant()),
                (
                    "Streams",
                    vec![(42u32, "Player", "", "zz-player", 0.5, false, "")].to_variant(),
                ),
                (
                    "RecordingStreams",
                    vec![(43u32, "Recorder", "", "", 0.5, false, "")].to_variant(),
                ),
                ("Balance", 0.0.to_variant()),
                ("Channels", vec!["FL", "FR"].to_variant()),
                (
                    "OutputProfiles",
                    vec![(2, "Digital Stereo"), (1, "Analog Stereo")].to_variant(),
                ),
                ("OutputProfile", 1.to_variant()),
                ("InputProfiles", Vec::<(i32, String)>::new().to_variant()),
                ("InputProfile", (-1).to_variant()),
            ],
            |_, _| Ok(None),
        )
        .start(session.session_bus().address())
}

fn open() -> (Settings, Service) {
    opened(false)
}

fn opened(motor: bool) -> (Settings, Service) {
    let mut started = None;
    let settings = Settings::prepared(Session::builder().size(1600, 1700), |session| {
        if motor {
            session.compositor().fake(Fake::Motor(true));
        }
        started = Some(daemon(session));
        // The player's entry, with a red icon; GIO leaves out an entry
        // whose program is not there.
        let applications = session.directory().join("share/applications");
        std::fs::create_dir_all(&applications).unwrap();
        let icon = applications.join("zz-player.png");
        meridian_testing::Image {
            width: 64,
            height: 64,
            pixels: [0xE0, 0x20, 0x20, 0xFF].repeat(64 * 64),
        }
        .write_png(&icon)
        .unwrap();
        std::fs::write(
            applications.join("zz-player.desktop"),
            format!(
                "[Desktop Entry]\nType=Application\nName=Player\nExec=true\nIcon={}\n",
                icon.display()
            ),
        )
        .unwrap();
        let theme = session.directory().join("data/sounds/zz-sounds");
        std::fs::create_dir_all(&theme).unwrap();
        std::fs::write(
            theme.join("index.theme"),
            "[Sound Theme]
Name=Zz Sounds
Directories=stereo
",
        )
        .unwrap();
    })
    .tall(1700);
    settings.open(Page::Sound);
    settings.session.compositor().settle();
    (settings, started.expect("the daemon"))
}

const OUTPUT_DEVICE: i32 = 118;
const OUTPUT_PROFILE: i32 = 172;
const OUTPUT_VOLUME: (i32, i32) = (845, 226);
const OUTPUT_LEVEL: (i32, i32) = (616, 226);
const OUTPUT_TRACK: (i32, i32) = (588, 867);
const OUTPUT_MUTE: (i32, i32) = (889, 226);
const BALANCE: (i32, i32) = (700, 280);
const TEST: (i32, i32) = (881, 334);
const FRONT_LEFT: (i32, i32) = (370, 866);
const LOUDER: (i32, i32) = (887, 388);
const INPUT_DEVICE: i32 = 507;
const APPS: (i32, i32) = (600, 640);
const PLAYER_VOLUME: (i32, i32) = (395, 727);
const PLAYER_MUTE: (i32, i32) = (578, 727);
const PLAYER_DEVICE: (i32, i32) = (680, 727);
const SPEAKERS_TWO: (i32, i32) = (680, 843);
const RECORDER_VOLUME: (i32, i32) = (395, 845);
const SOUND_THEME: i32 = 810;
const ALERT_VOLUME: (i32, i32) = (655, 865);

#[track_caller]
fn called(daemon: &Service, method: &str) -> Variant {
    wait_until(&format!("{method} called"), || {
        !daemon.calls_to(method).is_empty()
    });
    daemon.calls_to(method).pop().unwrap().parameters
}

const VIBRATE_KEYS: (i32, i32) = (887, 1196);
const STRENGTH: (i32, i32) = (730, 1037);
const VOLUME_STEP_UP: (i32, i32) = (892, 1037);

#[test]
fn on_a_device_with_a_motor_what_vibrates_and_how_strongly_is_set() {
    let (settings, _daemon) = opened(true);
    settings.click(VIBRATE_KEYS.0, VIBRATE_KEYS.1);
    wait_until("keys not vibrating", || !sound(&settings).vibrate_keys);
    settings.click(STRENGTH.0, STRENGTH.1);
    wait_until("weaker", || sound(&settings).vibration_strength < 0.4);
}

#[test]
fn the_strength_is_written_once_let_go() {
    let (settings, _daemon) = opened(true);
    let config = settings.session.config();
    config
        .update::<groups::Sound>(|sound| sound.louder = true)
        .unwrap();
    let compositor = settings.session.compositor();
    compositor.hold_dragged((840, STRENGTH.1), STRENGTH);
    compositor.settle();
    assert!(
        sound(&settings).vibration_strength > 0.99,
        "written while held"
    );
    compositor.release();
    wait_until("weaker", || sound(&settings).vibration_strength < 0.4);
    config.restore("sound").unwrap();
    assert!(sound(&settings).vibration_strength > 0.99);
    assert!(sound(&settings).louder);
}

#[test]
fn on_a_phone_the_volume_slider_goes_to_the_left_edge() {
    // The window fills a phone's display, its rows to the right.
    const VOLUME_SLIDER: (i32, i32) = (900, 1136);
    let mut started = None;
    let settings = Settings::prepared(
        Session::builder()
            .size(1600, 1700)
            .device(DeviceType::Phone),
        |session| started = Some(daemon(session)),
    )
    .tall(1700);
    settings.open(Page::Sound);
    settings.session.compositor().settle();
    settings.click_to_open(VOLUME_SLIDER.0, VOLUME_SLIDER.1);
    settings.keys(&["End", "Return"]);
    wait_until("the slider at the left edge", || {
        sound(&settings).volume_slider_side == groups::Side::Left
    });
}

#[test]
fn without_a_motor_there_is_nothing_of_vibration() {
    let (settings, _daemon) = opened(false);
    settings.click(VOLUME_STEP_UP.0, VOLUME_STEP_UP.1);
    wait_until("a step of 6", || sound(&settings).volume_step == 6);
}

#[test]
fn a_sound_theme_picked_is_heard() {
    let (settings, daemon) = open();
    // The last found; the default, Meridian's own, is not installed
    // here and is listed after them.
    settings.pick(SOUND_THEME, &["End", "Up"]);
    wait_until("the theme picked", || sound(&settings).theme == "zz-sounds");
    assert_eq!(
        called(&daemon, "Play"),
        ("message-new-instant",).to_variant()
    );
}

#[test]
fn the_alert_volume_turned_down_is_heard() {
    let (settings, daemon) = open();
    settings.click(ALERT_VOLUME.0, ALERT_VOLUME.1);
    assert_eq!(
        called(&daemon, "Play"),
        ("message-new-instant",).to_variant()
    );
    let volume = sound(&settings).alert_volume;
    assert!(volume < 0.2, "turned to {volume}");
}

#[test]
fn an_output_picked() {
    let (settings, daemon) = open();
    settings.pick(OUTPUT_DEVICE, &["Down"]);
    assert_eq!(called(&daemon, "SetDefaultOutput"), ("two",).to_variant());
}

#[test]
fn the_output_turned_up_and_muted() {
    let (settings, daemon) = open();
    settings.click(OUTPUT_VOLUME.0, OUTPUT_VOLUME.1);
    let (volume,): (f64,) = called(&daemon, "SetVolume").get().unwrap();
    assert!(volume > 0.5, "turned to {volume}");
    settings.click(OUTPUT_MUTE.0, OUTPUT_MUTE.1);
    assert_eq!(called(&daemon, "SetMuted"), (true,).to_variant());
}

#[test]
fn louder_than_full() {
    let (settings, _daemon) = open();
    settings.click(LOUDER.0, LOUDER.1);
    wait_until("louder", || sound(&settings).louder);
}

fn along(level: f64) -> i32 {
    OUTPUT_TRACK.0 + (f64::from(OUTPUT_TRACK.1 - OUTPUT_TRACK.0) * level) as i32
}

#[test]
fn what_is_louder_than_full_shows_red() {
    let (settings, daemon) = open();
    (settings.session.config())
        .update::<groups::Sound>(|sound| sound.louder = true)
        .unwrap();
    daemon
        .properties(AUDIO_PATH)
        .set("Volume", 1.4.to_variant());
    let red = |level: f64| {
        let [r, g, b] = settings.pixel(along(level / 1.5), OUTPUT_VOLUME.1);
        r > 150 && g < 90 && b < 90
    };
    wait_until("the louder part red", || red(1.2) && !red(0.8));
}

#[test]
fn a_muted_output_shows_its_icon_in_full() {
    let (settings, daemon) = open();
    let darkest = || {
        (OUTPUT_MUTE.0 - 8..OUTPUT_MUTE.0 + 8)
            .flat_map(|x| (OUTPUT_MUTE.1 - 8..OUTPUT_MUTE.1 + 8).map(move |y| (x, y)))
            .map(|(x, y)| settings.pixel(x, y)[0])
            .min()
            .unwrap_or(u8::MAX)
    };
    assert!(darkest() > 0x60, "dim at {}", darkest());
    daemon
        .properties(AUDIO_PATH)
        .set("Muted", true.to_variant());
    wait_until("the icon in full", || darkest() < 0x50);
}

#[test]
fn an_input_picked() {
    let (settings, daemon) = open();
    settings.pick(INPUT_DEVICE, &["Up"]);
    assert_eq!(
        called(&daemon, "SetDefaultInput"),
        ("headset",).to_variant()
    );
}

#[test]
fn a_profile_picked() {
    let (settings, daemon) = open();
    settings.pick(OUTPUT_PROFILE, &["Up"]);
    assert_eq!(called(&daemon, "SetOutputProfile"), (2,).to_variant());
}

#[test]
fn the_balance_is_marked_at_its_middle() {
    let (settings, _daemon) = open();
    assert!(settings.pixel(760, 289)[0] < 200, "no mark");
    assert!(
        settings.pixel(764, 289)[0] > 220,
        "a mark beside the middle"
    );
}

#[test]
fn the_balance_leant_left() {
    let (settings, daemon) = open();
    settings.click(BALANCE.0, BALANCE.1);
    let (balance,): (f64,) = called(&daemon, "SetBalance").get().unwrap();
    assert!(balance < 0.0, "leant to {balance}");
}

#[test]
fn a_speaker_tested() {
    let (settings, daemon) = open();
    settings.click_to_open(TEST.0, TEST.1);
    settings.click(FRONT_LEFT.0, FRONT_LEFT.1);
    assert_eq!(called(&daemon, "TestChannel"), ("FL",).to_variant());
}

#[test]
fn the_level_is_watched_and_shown() {
    let (settings, daemon) = open();
    called(&daemon, "WatchLevels");
    // Lighter than the filled track, which is the accent color.
    let lit = |settings: &Settings| {
        let [r, g, b] = settings.pixel(OUTPUT_LEVEL.0, OUTPUT_LEVEL.1);
        b > 200 && r > 120 && g > 170
    };
    assert!(!lit(&settings));
    wait_until("the level shown", || {
        daemon.emit(
            AUDIO_PATH,
            "org.meridian.Audio",
            "Levels",
            Some(&(1.0, 0.0).to_variant()),
        );
        lit(&settings)
    });
}

#[test]
fn the_level_goes_as_far_as_the_volume_lets_it() {
    let (settings, daemon) = open();
    called(&daemon, "WatchLevels");
    let lit = |level: f64| {
        let [r, g, b] = settings.pixel(along(level), OUTPUT_LEVEL.1);
        b > 200 && r > 120 && g > 170
    };
    // At half the volume, half of full scale lights a quarter.
    wait_until("the level shown", || {
        daemon.emit(
            AUDIO_PATH,
            "org.meridian.Audio",
            "Levels",
            Some(&(0.5, 0.0).to_variant()),
        );
        lit(0.15) && !lit(0.35)
    });
}

#[test]
fn an_app_sent_to_another_output() {
    let (settings, daemon) = open();
    settings.click_to_open(APPS.0, APPS.1);
    settings.click_to_open(PLAYER_DEVICE.0, PLAYER_DEVICE.1);
    settings.click(SPEAKERS_TWO.0, SPEAKERS_TWO.1);
    assert_eq!(
        called(&daemon, "SetStreamTarget"),
        (42u32, "two").to_variant()
    );
}

#[test]
fn an_app_is_shown_with_its_entry_s_icon() {
    let (settings, _daemon) = open();
    settings.click_to_open(APPS.0, APPS.1);
    settings.wait_kept_icon(205..255, PLAYER_VOLUME.1 - 20..PLAYER_VOLUME.1 + 20);
}

#[test]
fn an_app_recording_turned_down() {
    let (settings, daemon) = open();
    settings.click_to_open(APPS.0, APPS.1);
    settings.click(RECORDER_VOLUME.0, RECORDER_VOLUME.1);
    let (id, volume): (u32, f64) = called(&daemon, "SetStreamVolume").get().unwrap();
    assert_eq!(id, 43);
    assert!(volume < 0.5, "turned to {volume}");
}

#[test]
fn an_app_turned_down_and_muted() {
    let (settings, daemon) = open();
    settings.click_to_open(APPS.0, APPS.1);
    settings.click(PLAYER_VOLUME.0, PLAYER_VOLUME.1);
    let (id, volume): (u32, f64) = called(&daemon, "SetStreamVolume").get().unwrap();
    assert_eq!(id, 42);
    assert!(volume < 0.5, "turned to {volume}");
    settings.click(PLAYER_MUTE.0, PLAYER_MUTE.1);
    assert_eq!(
        called(&daemon, "SetStreamMuted"),
        (42u32, true).to_variant()
    );
}
