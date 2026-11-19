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

const OUTPUT: (Role, &str) = (Role::Panel, "Output");
const APPS: (Role, &str) = (Role::Dialog, "Apps");

fn output_volume(settings: &Settings) -> View {
    settings.view(&[OUTPUT], Role::Slider, "Volume")
}

fn output_mute(settings: &Settings) -> (i32, i32) {
    settings.place_within(&[OUTPUT], Role::Button, "Mute")
}

fn open_apps(settings: &Settings) {
    let (x, y) = settings.place(Role::Button, "Apps");
    settings.click_to_open(x, y);
}

#[track_caller]
fn called(daemon: &Service, method: &str) -> Variant {
    wait_until(&format!("{method} called"), || {
        !daemon.calls_to(method).is_empty()
    });
    daemon.calls_to(method).pop().unwrap().parameters
}

#[test]
fn on_a_device_with_a_motor_what_vibrates_and_how_strongly_is_set() {
    let (settings, _daemon) = opened(true);
    settings.click_on(Role::ToggleButton, "Keyboard");
    wait_until("keys not vibrating", || !sound(&settings).vibrate_keys);
    let (x, y) = along(&settings.view(&[], Role::Slider, "Strength"), 0.1);
    settings.click(x, y);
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
    let strength = settings.view(&[], Role::Slider, "Strength");
    compositor.hold_dragged(along(&strength, 0.65), along(&strength, 0.1));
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
    settings.choose("Volume Slider", &["End"]);
    wait_until("the slider at the left edge", || {
        sound(&settings).volume_slider_side == groups::Side::Left
    });
}

#[test]
fn without_a_motor_there_is_nothing_of_vibration() {
    let (settings, _daemon) = opened(false);
    settings.click_within(&[(Role::Panel, "Volume Keys")], Role::Button, "Increase");
    wait_until("a step of 6", || sound(&settings).volume_step == 6);
}

#[test]
fn a_sound_theme_picked_is_heard() {
    let (settings, daemon) = open();
    // The last found; the default, Meridian's own, is not installed
    // here and is listed after them.
    settings.choose("Sound Theme", &["End", "Up"]);
    wait_until("the theme picked", || sound(&settings).theme == "zz-sounds");
    assert_eq!(
        called(&daemon, "Play"),
        ("message-new-instant",).to_variant()
    );
}

#[test]
fn the_alert_volume_turned_down_is_heard() {
    let (settings, daemon) = open();
    let (x, y) = along(&settings.view(&[], Role::Slider, "Alert Volume"), 0.1);
    settings.click(x, y);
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
    settings.choose("Output Device", &["Down"]);
    assert_eq!(called(&daemon, "SetDefaultOutput"), ("two",).to_variant());
}

#[test]
fn the_output_turned_up_and_muted() {
    let (settings, daemon) = open();
    let (x, y) = along(&output_volume(&settings), 0.9);
    settings.click(x, y);
    let (volume,): (f64,) = called(&daemon, "SetVolume").get().unwrap();
    assert!(volume > 0.5, "turned to {volume}");
    let (x, y) = output_mute(&settings);
    settings.click(x, y);
    assert_eq!(called(&daemon, "SetMuted"), (true,).to_variant());
}

#[test]
fn louder_than_full() {
    let (settings, _daemon) = open();
    settings.click_on(Role::ToggleButton, "Louder Than 100%");
    wait_until("louder", || sound(&settings).louder);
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
    let volume = output_volume(&settings);
    let reddened = |level: f64| {
        let (x, y) = along(&volume, level / 1.5);
        let [red, green, blue] = settings.pixel(x, y);
        red > 150 && green < 90 && blue < 90
    };
    wait_until("the louder part red", || reddened(1.2) && !reddened(0.8));
}

#[test]
fn a_muted_output_shows_its_icon_in_full() {
    let (settings, daemon) = open();
    let (mute_x, mute_y) = output_mute(&settings);
    let darkest = || {
        (mute_x - 8..mute_x + 8)
            .flat_map(|x| (mute_y - 8..mute_y + 8).map(move |y| (x, y)))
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
    settings.choose("Input Device", &["Up"]);
    assert_eq!(
        called(&daemon, "SetDefaultInput"),
        ("headset",).to_variant()
    );
}

#[test]
fn a_profile_picked() {
    let (settings, daemon) = open();
    settings.choose("Profile", &["Up"]);
    assert_eq!(called(&daemon, "SetOutputProfile"), (2,).to_variant());
}

#[test]
fn the_balance_is_marked_at_its_middle() {
    let (settings, _daemon) = open();
    let balance = settings.view(&[], Role::Slider, "Balance");
    let (middle, y) = balance.middle();
    // Under the knob resting at the middle.
    let (x, y) = (middle - 1, y + 12);
    assert!(settings.pixel(x, y)[0] < 200, "no mark at {x},{y}");
    assert!(
        settings.pixel(x + 4, y)[0] > 220,
        "a mark beside the middle"
    );
}

#[test]
fn the_balance_leant_left() {
    let (settings, daemon) = open();
    let (x, y) = along(&settings.view(&[], Role::Slider, "Balance"), 0.2);
    settings.click(x, y);
    let (balance,): (f64,) = called(&daemon, "SetBalance").get().unwrap();
    assert!(balance < 0.0, "leant to {balance}");
}

#[test]
fn a_speaker_tested() {
    let (settings, daemon) = open();
    let (x, y) = settings.place(Role::Button, "Test");
    settings.click_to_open(x, y);
    settings.click_on(Role::Button, "Front Left");
    assert_eq!(called(&daemon, "TestChannel"), ("FL",).to_variant());
}

#[test]
fn the_level_is_watched_and_shown() {
    let (settings, daemon) = open();
    called(&daemon, "WatchLevels");
    // Lighter than the filled track, which is the accent color.
    let (x, y) = along(&output_volume(&settings), 0.1);
    let lit = |settings: &Settings| {
        let [red, green, blue] = settings.pixel(x, y);
        blue > 200 && red > 120 && green > 170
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
    let volume = output_volume(&settings);
    let lit = |level: f64| {
        let (x, y) = along(&volume, level);
        let [red, green, blue] = settings.pixel(x, y);
        blue > 200 && red > 120 && green > 170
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
    open_apps(&settings);
    let (x, y) = settings.place_within(&[APPS, (Role::Panel, "Player")], Role::Button, "Output");
    settings.click_to_open(x, y);
    settings.click_on(Role::MenuItem, "Speakers Two");
    assert_eq!(
        called(&daemon, "SetStreamTarget"),
        (42u32, "two").to_variant()
    );
}

#[test]
fn an_app_is_shown_with_its_entry_s_icon() {
    let (settings, _daemon) = open();
    open_apps(&settings);
    let (x, y) = settings.place_within(&[APPS], Role::Slider, "Player");
    settings.wait_kept_icon(205..x, y - 20..y + 20);
}

#[test]
fn an_app_recording_turned_down() {
    let (settings, daemon) = open();
    open_apps(&settings);
    let (x, y) = along(&settings.view(&[APPS], Role::Slider, "Recorder"), 0.1);
    settings.click(x, y);
    let (id, volume): (u32, f64) = called(&daemon, "SetStreamVolume").get().unwrap();
    assert_eq!(id, 43);
    assert!(volume < 0.5, "turned to {volume}");
}

#[test]
fn an_app_turned_down_and_muted() {
    let (settings, daemon) = open();
    open_apps(&settings);
    let (x, y) = along(&settings.view(&[APPS], Role::Slider, "Player"), 0.1);
    settings.click(x, y);
    let (id, volume): (u32, f64) = called(&daemon, "SetStreamVolume").get().unwrap();
    assert_eq!(id, 42);
    assert!(volume < 0.5, "turned to {volume}");
    settings.click_within(&[APPS, (Role::Panel, "Player")], Role::Button, "Mute");
    assert_eq!(
        called(&daemon, "SetStreamMuted"),
        (42u32, true).to_variant()
    );
}
