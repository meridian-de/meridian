//! A media player on the session bus, as MPRIS describes one, for testing
//! what shows what plays.

use std::{collections::HashMap, path::PathBuf};

use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use crate::{Reply, Service, Session, value};

pub const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";
const APPLICATION_XML: &str = r#"<node><interface name="org.mpris.MediaPlayer2">
  <method name="Raise"/>
  <property name="Identity" type="s" access="read"/>
  <property name="DesktopEntry" type="s" access="read"/>
  <property name="CanRaise" type="b" access="read"/>
</interface></node>"#;
const PLAYER_XML: &str = r#"<node><interface name="org.mpris.MediaPlayer2.Player">
  <method name="PlayPause"/>
  <method name="Next"/>
  <method name="Previous"/>
  <method name="SetPosition"><arg type="o" direction="in"/><arg type="x" direction="in"/></method>
  <property name="PlaybackStatus" type="s" access="read"/>
  <property name="Metadata" type="a{sv}" access="read"/>
  <property name="Position" type="x" access="read"/>
  <property name="CanPlay" type="b" access="read"/>
  <property name="CanPause" type="b" access="read"/>
  <property name="CanSeek" type="b" access="read"/>
  <property name="CanGoNext" type="b" access="read"/>
  <property name="CanGoPrevious" type="b" access="read"/>
</interface></node>"#;

/// What a player plays.
#[derive(Debug, Clone)]
pub struct Song {
    pub title: String,
    pub artist: String,
    pub cover: Option<PathBuf>,
    pub playing: bool,
    /// In microseconds; none for a player that does not tell.
    pub length: Option<i64>,
    pub position: i64,
}

impl Song {
    /// "A Song" by "Someone", playing, with no cover and no length.
    pub fn new() -> Self {
        Self {
            title: "A Song".to_owned(),
            artist: "Someone".to_owned(),
            cover: None,
            playing: true,
            length: None,
            position: 0,
        }
    }
}

impl Default for Song {
    fn default() -> Self {
        Self::new()
    }
}

/// A player on the session bus as `org.mpris.MediaPlayer2.<name>` in lower
/// case, its identity `name`, playing `song`. Its calls are heard, and answered with
/// nothing.
pub fn player(session: &Session, name: &str, song: &Song) -> Service {
    let mut metadata = HashMap::from([
        ("xesam:title", value(song.title.as_str())),
        ("xesam:artist", value(vec![song.artist.clone()])),
        (
            "mpris:trackid",
            value(OwnedObjectPath::try_from("/org/example/track/1").expect("a track id")),
        ),
    ]);
    if let Some(cover) = &song.cover {
        metadata.insert(
            "mpris:artUrl",
            value(meridian_desktop::exec::uri_of_path(cover)),
        );
    }
    if let Some(length) = song.length {
        metadata.insert("mpris:length", value(length));
    }
    let status = if song.playing { "Playing" } else { "Paused" };
    let can = (true, song.length.is_some());
    on_bus(session, name, (status, song.position), metadata, can)
}

/// A player with nothing to play, as a browser keeps on the bus while it
/// is open: stopped, its metadata empty, able to do nothing.
pub fn idle_player(session: &Session, name: &str) -> Service {
    on_bus(
        session,
        name,
        ("Stopped", 0),
        HashMap::new(),
        (false, false),
    )
}

fn on_bus(
    session: &Session,
    name: &str,
    (status, position): (&str, i64),
    metadata: HashMap<&str, OwnedValue>,
    (can, can_seek): (bool, bool),
) -> Service {
    Service::builder(&format!("org.mpris.MediaPlayer2.{}", name.to_lowercase()))
        .object_with_properties(
            PLAYER_PATH,
            APPLICATION_XML,
            [
                ("Identity", value(name)),
                ("DesktopEntry", value(name.to_lowercase())),
                ("CanRaise", value(true)),
            ],
            |_, _| Ok(Reply::empty()),
        )
        .object_with_properties(
            PLAYER_PATH,
            PLAYER_XML,
            [
                ("PlaybackStatus", value(status)),
                ("Metadata", value(metadata)),
                ("Position", value(position)),
                ("CanPlay", value(can)),
                ("CanPause", value(can)),
                ("CanSeek", value(can_seek)),
                ("CanGoNext", value(can)),
                ("CanGoPrevious", value(can)),
            ],
            |_, _| Ok(Reply::empty()),
        )
        .start(session.session_bus().address())
}
