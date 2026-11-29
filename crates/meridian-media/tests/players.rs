//! The players followed on a bus of the test's own.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use glib::variant::ToVariant;
use meridian_loop::Loop;
use meridian_media::Players;
use meridian_testing::{Bus, Service};

const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const APPLICATION_XML: &str = r#"<node><interface name="org.mpris.MediaPlayer2">
  <method name="Raise"/>
  <property name="Identity" type="s" access="read"/>
</interface></node>"#;
const PLAYER_XML: &str = r#"<node><interface name="org.mpris.MediaPlayer2.Player">
  <method name="SetPosition"><arg type="o" direction="in"/><arg type="x" direction="in"/></method>
  <signal name="Seeked"><arg type="x"/></signal>
  <property name="PlaybackStatus" type="s" access="read"/>
  <property name="Metadata" type="a{sv}" access="read"/>
  <property name="Position" type="x" access="read"/>
  <property name="CanSeek" type="b" access="read"/>
  <property name="Shuffle" type="b" access="readwrite"/>
  <property name="LoopStatus" type="s" access="readwrite"/>
</interface></node>"#;

fn wait(running: &mut Loop, what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        running
            .turn(Some(Duration::from_millis(5)))
            .expect("the loop turns");
    }
}

fn idle(running: &mut Loop) {
    let until = Instant::now() + Duration::from_millis(300);
    while Instant::now() < until {
        running
            .turn(Some(Duration::from_millis(5)))
            .expect("the loop turns");
    }
}

#[test]
#[expect(
    unsafe_code,
    reason = "the environment is set before any thread reads it"
)]
fn the_player_shown_is_followed_and_asked() {
    let directory = tempfile::tempdir().expect("a directory for the bus");
    let bus = Bus::start(directory.path());
    // SAFETY: the only test in its binary, before it connects to any bus.
    unsafe { std::env::set_var("DBUS_SESSION_BUS_ADDRESS", bus.address()) };
    let metadata = HashMap::from([
        ("xesam:title", "A Song".to_variant()),
        ("xesam:artist", vec!["Someone", "Another"].to_variant()),
        ("mpris:length", 300_000_000u64.to_variant()),
        (
            "mpris:trackid",
            glib::variant::ObjectPath::try_from("/org/example/track/1")
                .expect("a track id")
                .to_variant(),
        ),
    ]);
    let player = Service::builder("org.mpris.MediaPlayer2.example")
        .object_with_properties(
            PATH,
            APPLICATION_XML,
            &[("Identity", "Example".to_variant())],
            |_, _| Ok(None),
        )
        .object_with_properties(
            PATH,
            PLAYER_XML,
            &[
                ("PlaybackStatus", "Playing".to_variant()),
                ("Metadata", metadata.to_variant()),
                ("Position", 42_000_000i64.to_variant()),
                ("CanSeek", true.to_variant()),
                ("Shuffle", false.to_variant()),
                ("LoopStatus", "None".to_variant()),
            ],
            |_, _| Ok(None),
        )
        .start(bus.address());

    let mut running = Loop::new().expect("a loop");
    let players = Players::watch(|| ());
    wait(&mut running, "the player", || players.shown().is_some());
    let shown = players.shown().expect("a player shown");
    assert_eq!(
        (shown.title.as_str(), shown.artist.as_str(), shown.length),
        ("A Song", "Someone, Another", 300_000_000)
    );
    assert!(shown.playing && shown.can_seek);
    assert_eq!(
        (shown.shuffle, shown.repeat.as_deref()),
        (Some(false), Some("None"))
    );
    assert_eq!(zbus::block_on(players.position()), Some(42_000_000));

    players.seek_to(5_000_000);
    wait(&mut running, "the seek", || {
        !player.calls_to("SetPosition").is_empty()
    });
    assert_eq!(
        player.calls_to("SetPosition")[0]
            .parameters
            .print(true)
            .as_str(),
        "(objectpath '/org/example/track/1', int64 5000000)"
    );

    // Set, then heard back as changed.
    players.set_shuffle(true);
    players.set_repeat("Track");
    wait(&mut running, "shuffle and repeat", || {
        players.shown().is_some_and(|shown| {
            shown.shuffle == Some(true) && shown.repeat.as_deref() == Some("Track")
        })
    });

    player.emit(PATH, PLAYER, "Seeked", Some(&(7i64,).to_variant()));
    wait(&mut running, "the jump", || players.jumps() == 1);

    // Another client at the same path does not speak for it.
    let pretender = Service::builder("org.example.Pretender")
        .object_with_properties(
            PATH,
            PLAYER_XML,
            &[("PlaybackStatus", "Playing".to_variant())],
            |_, _| Ok(None),
        )
        .start(bus.address());
    pretender
        .properties_of(PATH, PLAYER)
        .set("PlaybackStatus", "Stopped".to_variant());
    pretender.emit(PATH, PLAYER, "Seeked", Some(&(9i64,).to_variant()));
    idle(&mut running);
    assert!(players.shown().is_some_and(|shown| shown.playing));
    assert_eq!(players.jumps(), 1);

    told_too_long(&mut running, &players, &player);

    drop(player);
    wait(&mut running, "the player gone", || {
        players.shown().is_none()
    });
}

fn told_too_long(running: &mut Loop, players: &Players, player: &Service) {
    let long = HashMap::from([
        ("xesam:title", "é".repeat(512 * 1024).to_variant()),
        (
            "mpris:artUrl",
            format!("file:///{}", "a".repeat(5 * 1024)).to_variant(),
        ),
    ]);
    player
        .properties_of(PATH, PLAYER)
        .set("Metadata", long.to_variant());
    wait(running, "the long title", || {
        players
            .shown()
            .is_some_and(|shown| shown.title.starts_with('é'))
    });
    let shown = players.shown().expect("a player shown");
    assert!(shown.title.len() <= 1024, "{} bytes", shown.title.len());
    assert!(shown.title.len() > 1000);
    assert_eq!(shown.art_url, "");
}
