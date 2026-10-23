//! A media player on the session bus, as MPRIS describes one, for testing
//! what shows what plays.

use std::{collections::HashMap, path::PathBuf};

use glib::variant::ToVariant;

use crate::{Service, Session};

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
        ("xesam:title", song.title.to_variant()),
        ("xesam:artist", vec![song.artist.clone()].to_variant()),
        (
            "mpris:trackid",
            glib::variant::ObjectPath::try_from("/org/example/track/1")
                .expect("a track id")
                .to_variant(),
        ),
    ]);
    if let Some(cover) = &song.cover {
        metadata.insert(
            "mpris:artUrl",
            glib::filename_to_uri(cover, None)
                .expect("the cover's address")
                .to_variant(),
        );
    }
    if let Some(length) = song.length {
        metadata.insert("mpris:length", length.to_variant());
    }
    let status = if song.playing { "Playing" } else { "Paused" };
    let can = (true, song.length.is_some());
    on_bus(session, name, (status, song.position), &metadata, can)
}

/// A player with nothing to play, as a browser keeps on the bus while it
/// is open: stopped, its metadata empty, able to do nothing.
pub fn idle_player(session: &Session, name: &str) -> Service {
    on_bus(
        session,
        name,
        ("Stopped", 0),
        &HashMap::new(),
        (false, false),
    )
}

fn on_bus(
    session: &Session,
    name: &str,
    (status, position): (&str, i64),
    metadata: &HashMap<&str, glib::Variant>,
    (can, can_seek): (bool, bool),
) -> Service {
    Service::builder(&format!("org.mpris.MediaPlayer2.{}", name.to_lowercase()))
        .object_with_properties(
            PLAYER_PATH,
            APPLICATION_XML,
            &[
                ("Identity", name.to_variant()),
                ("DesktopEntry", name.to_lowercase().to_variant()),
                ("CanRaise", true.to_variant()),
            ],
            |_, _| Ok(None),
        )
        .object_with_properties(
            PLAYER_PATH,
            PLAYER_XML,
            &[
                ("PlaybackStatus", status.to_variant()),
                ("Metadata", metadata.to_variant()),
                ("Position", position.to_variant()),
                ("CanPlay", can.to_variant()),
                ("CanPause", can.to_variant()),
                ("CanSeek", can_seek.to_variant()),
                ("CanGoNext", can.to_variant()),
                ("CanGoPrevious", can.to_variant()),
            ],
            |_, _| Ok(None),
        )
        .start(session.session_bus().address())
}
