//! MPRIS2 (`org.mpris.MediaPlayer2` and `org.mpris.MediaPlayer2.Player`)
//! session D-Bus service for [`super::VideoPlayer`].
//!
//! Opt-in via [`super::VideoPlayer::enable_mpris`]. Publishes playback status,
//! metadata, rate, volume, and position, handles transport commands from
//! session controllers, and silently no-ops when no session bus is reachable.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::Sender,
    },
    time::Duration,
};

use meridian_media::clock::PLAYBACK_RATES;
use zbus::{
    fdo,
    object_server::SignalEmitter,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

use super::{
    inhibit::SleepInhibitor,
    worker::{Command, SharedState},
};

const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";
const MPRIS_PREFIX: &str = "org.mpris.MediaPlayer2.";

/// Application identity advertised over `org.mpris.MediaPlayer2`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MprisIdentity {
    /// Human-readable application name shown by session media controls.
    pub name: String,
    /// Desktop entry basename without `.desktop` (for example `"org.meridian.Reel"`).
    pub desktop_entry: String,
}

impl MprisIdentity {
    /// Creates an MPRIS identity from a display `name` and `desktop_entry` basename.
    pub fn new(name: impl Into<String>, desktop_entry: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            desktop_entry: desktop_entry.into(),
        }
    }

    fn bus_name(&self, seq: u64) -> String {
        let raw = if self.desktop_entry.is_empty() {
            self.name.as_str()
        } else {
            self.desktop_entry.as_str()
        };
        let sanitized = sanitize_bus_segment(raw);
        let pid = std::process::id();
        format!("{MPRIS_PREFIX}{sanitized}.instance{pid}_{seq}")
    }
}

/// Track metadata advertised over `org.mpris.MediaPlayer2.Player.Metadata`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct VideoMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub art_url: Option<String>,
}

impl VideoMetadata {
    /// Creates empty track metadata.
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    #[must_use]
    pub fn artist(mut self, artist: impl Into<String>) -> Self {
        self.artist = Some(artist.into());
        self
    }

    #[must_use]
    pub fn album(mut self, album: impl Into<String>) -> Self {
        self.album = Some(album.into());
        self
    }

    #[must_use]
    pub fn art_url(mut self, art_url: impl Into<String>) -> Self {
        self.art_url = Some(art_url.into());
        self
    }
}

pub(super) struct MprisContext {
    pub shared: Arc<SharedState>,
    pub commands: Arc<Mutex<Sender<Command>>>,
    pub inhibitor: Arc<SleepInhibitor>,
    pub metadata: Arc<Mutex<(VideoMetadata, u64)>>,
    pub media_name: String,
}

struct MprisState {
    context: MprisContext,
    identity: MprisIdentity,
    track_id: OwnedObjectPath,
}

impl MprisState {
    fn send_cmd(&self, cmd: Command) {
        let _ = self
            .context
            .commands
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .send(cmd);
    }

    fn playback_status(&self) -> &'static str {
        if self.context.shared.playing.load(Ordering::Acquire) {
            "Playing"
        } else if self.context.shared.stopped.load(Ordering::Acquire) {
            "Stopped"
        } else {
            "Paused"
        }
    }

    fn current_position_us(&self) -> i64 {
        let ms = self
            .context
            .shared
            .scrub_position_ms()
            .unwrap_or_else(|| self.context.shared.position_ms.load(Ordering::Acquire));
        i64::try_from(ms.saturating_mul(1000)).unwrap_or(i64::MAX)
    }

    fn duration_us(&self) -> i64 {
        let ms = self.context.shared.duration_ms.load(Ordering::Acquire);
        i64::try_from(ms.saturating_mul(1000)).unwrap_or(i64::MAX)
    }

    fn play(&self) {
        self.context.shared.stopped.store(false, Ordering::Release);
        self.context.inhibitor.ensure_started();
        self.send_cmd(Command::Play);
    }

    fn pause(&self) {
        self.context.shared.stopped.store(false, Ordering::Release);
        self.send_cmd(Command::Pause);
    }

    fn stop(&self) {
        self.context.shared.stopped.store(true, Ordering::Release);
        self.context.shared.playing.store(false, Ordering::Release);
        self.send_cmd(Command::Pause);
        let generation = self.context.shared.set_scrub(Duration::ZERO);
        self.send_cmd(Command::Seek(Duration::ZERO, generation));
        self.context.shared.signal();
    }

    fn seek_to(&self, position_us: i64) -> i64 {
        let clamped_us = position_us.clamp(0, self.duration_us());
        let position = Duration::from_micros(clamped_us as u64);
        self.context.shared.stopped.store(false, Ordering::Release);
        let generation = self.context.shared.set_scrub(position);
        self.send_cmd(Command::Seek(position, generation));
        self.context.shared.signal();
        clamped_us
    }

    fn build_metadata(&self) -> HashMap<String, OwnedValue> {
        let (meta, _) = self
            .context
            .metadata
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut map = HashMap::new();
        map.insert(
            "mpris:trackid".to_owned(),
            owned_value(self.track_id.clone()),
        );
        let length_us = self.duration_us();
        if length_us > 0 {
            map.insert("mpris:length".to_owned(), owned_value(length_us));
        }
        let title = meta.title.filter(|t| !t.is_empty()).or_else(|| {
            (!self.context.media_name.is_empty()).then(|| self.context.media_name.clone())
        });
        if let Some(title) = title {
            map.insert("xesam:title".to_owned(), owned_value(title));
        }
        if let Some(artist) = meta.artist.filter(|a| !a.is_empty()) {
            map.insert("xesam:artist".to_owned(), owned_value(vec![artist]));
        }
        if let Some(album) = meta.album.filter(|a| !a.is_empty()) {
            map.insert("xesam:album".to_owned(), owned_value(album));
        }
        if let Some(art_url) = meta.art_url.filter(|u| !u.is_empty()) {
            map.insert("mpris:artUrl".to_owned(), owned_value(art_url));
        }
        map
    }

    fn snapshot(&self) -> MprisSnapshot {
        let metadata_gen = self
            .context
            .metadata
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .1;
        let duration_ms = self.context.shared.duration_ms.load(Ordering::Acquire);
        MprisSnapshot {
            status: self.playback_status(),
            rate_bits: self.context.shared.rate_bits.load(Ordering::Acquire),
            volume_bits: self.context.shared.volume_bits.load(Ordering::Acquire),
            can_seek: duration_ms > 0,
            duration_ms,
            metadata_gen,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MprisSnapshot {
    status: &'static str,
    rate_bits: u32,
    volume_bits: u32,
    can_seek: bool,
    duration_ms: u64,
    metadata_gen: u64,
}

struct RootIface {
    identity: MprisIdentity,
}

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl RootIface {
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn raise(&self) {}

    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn quit(&self) {}

    #[zbus(property)]
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn can_quit(&self) -> bool {
        false
    }

    #[zbus(property)]
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn can_raise(&self) -> bool {
        false
    }

    #[zbus(property)]
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn identity(&self) -> &str {
        &self.identity.name
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        &self.identity.desktop_entry
    }

    #[zbus(property)]
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn supported_uri_schemes(&self) -> Vec<String> {
        #[cfg(feature = "streaming")]
        {
            vec!["file".to_owned(), "http".to_owned(), "https".to_owned()]
        }
        #[cfg(not(feature = "streaming"))]
        {
            vec!["file".to_owned()]
        }
    }

    #[zbus(property)]
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn supported_mime_types(&self) -> Vec<String> {
        #[cfg(feature = "streaming")]
        {
            vec![
                "video/mp4".to_owned(),
                "video/x-matroska".to_owned(),
                "video/webm".to_owned(),
                "application/vnd.apple.mpegurl".to_owned(),
            ]
        }
        #[cfg(not(feature = "streaming"))]
        {
            vec![
                "video/mp4".to_owned(),
                "video/x-matroska".to_owned(),
                "video/webm".to_owned(),
            ]
        }
    }
}

struct PlayerIface {
    state: Arc<MprisState>,
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl PlayerIface {
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn next(&self) {}

    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn previous(&self) {}

    fn pause(&self) {
        self.state.pause();
    }

    fn play_pause(&self) {
        if self.state.context.shared.playing.load(Ordering::Acquire) {
            self.state.pause();
        } else {
            self.state.play();
        }
    }

    fn stop(&self) {
        self.state.stop();
    }

    fn play(&self) {
        self.state.play();
    }

    async fn seek(
        &self,
        offset: i64,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let target = self.state.current_position_us().saturating_add(offset);
        let landed = self.state.seek_to(target);
        let _ = Self::seeked(&emitter, landed).await;
        Ok(())
    }

    async fn set_position(
        &self,
        track_id: ObjectPath<'_>,
        position: i64,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        if track_id.as_str() != self.state.track_id.as_str() {
            return Ok(());
        }
        let duration_us = self.state.duration_us();
        if position < 0 || (duration_us > 0 && position > duration_us) {
            return Ok(());
        }
        let landed = self.state.seek_to(position);
        let _ = Self::seeked(&emitter, landed).await;
        Ok(())
    }

    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn open_uri(&self, uri: &str) {
        let _ = uri;
    }

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> String {
        self.state.playback_status().to_owned()
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        f64::from(self.state.context.shared.rate())
    }

    #[zbus(property)]
    fn set_rate(&self, rate: f64) -> fdo::Result<()> {
        if !rate.is_finite() || rate < 0.0 {
            return Err(fdo::Error::InvalidArgs(format!(
                "invalid playback rate {rate}"
            )));
        }
        if rate == 0.0 {
            self.state.pause();
            return Ok(());
        }
        let clamped = self.state.context.shared.set_rate(rate as f32);
        self.state.send_cmd(Command::SetRate(clamped));
        self.state.context.shared.signal();
        Ok(())
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        self.state.build_metadata()
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        f64::from(self.state.context.shared.volume())
    }

    #[zbus(property)]
    fn set_volume(&self, volume: f64) -> fdo::Result<()> {
        if !volume.is_finite() {
            return Err(fdo::Error::InvalidArgs(format!("invalid volume {volume}")));
        }
        let clamped = self
            .state
            .context
            .shared
            .set_volume(volume.clamp(0.0, 1.0) as f32);
        self.state.send_cmd(Command::SetVolume(clamped));
        self.state.context.shared.signal();
        Ok(())
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.state.current_position_us()
    }

    #[zbus(property)]
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn minimum_rate(&self) -> f64 {
        f64::from(*PLAYBACK_RATES.start())
    }

    #[zbus(property)]
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn maximum_rate(&self) -> f64 {
        f64::from(*PLAYBACK_RATES.end())
    }

    #[zbus(property)]
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn can_go_next(&self) -> bool {
        false
    }

    #[zbus(property)]
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn can_go_previous(&self) -> bool {
        false
    }

    #[zbus(property)]
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn can_play(&self) -> bool {
        true
    }

    #[zbus(property)]
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn can_pause(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.state.duration_us() > 0
    }

    #[zbus(property)]
    #[expect(clippy::unused_self, reason = "zbus::interface requires &self")]
    fn can_control(&self) -> bool {
        true
    }
}

/// Active MPRIS registration for one [`super::VideoPlayer`].
pub(super) struct MprisHandle {
    stop: Arc<AtomicBool>,
    wake: async_channel::Sender<()>,
}

impl MprisHandle {
    pub(super) fn start(
        context: MprisContext,
        identity: MprisIdentity,
        bus_override: Option<zbus::Connection>,
    ) -> (Self, String) {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let bus_name = identity.bus_name(seq);
        let track_id = OwnedObjectPath::try_from(format!("/org/meridian/video/track/{seq}"))
            .expect("static MPRIS track path format is always valid");
        let state = Arc::new(MprisState {
            context,
            identity,
            track_id,
        });
        let (tx, rx) = async_channel::bounded::<()>(1);
        state
            .context
            .shared
            .watchers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(tx.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let name = bus_name.clone();
        meridian_loop::spawn_off_thread(move || {
            zbus::block_on(run_mpris_loop(bus_override, name, state, rx, stop_flag));
        });
        (Self { stop, wake: tx }, bus_name)
    }
}

impl Drop for MprisHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.wake.close();
    }
}

async fn run_mpris_loop(
    bus_override: Option<zbus::Connection>,
    bus_name: String,
    state: Arc<MprisState>,
    rx: async_channel::Receiver<()>,
    stop: Arc<AtomicBool>,
) {
    let Some(bus) = connect_mpris_bus(bus_override).await else {
        return;
    };
    if !register_interfaces(&bus, &bus_name, &state).await {
        return;
    }
    let mut prev = state.snapshot();
    while rx.recv().await.is_ok() {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let next = state.snapshot();
        emit_property_changes(&bus, prev, next).await;
        prev = next;
    }
    unregister_interfaces(&bus, &bus_name).await;
}

async fn connect_mpris_bus(bus_override: Option<zbus::Connection>) -> Option<zbus::Connection> {
    if let Some(bus) = bus_override {
        return Some(bus);
    }
    match zbus::Connection::session().await {
        Ok(bus) => Some(bus),
        Err(error) => {
            tracing::debug!("MPRIS unavailable: {error}");
            None
        }
    }
}

async fn register_interfaces(
    bus: &zbus::Connection,
    bus_name: &str,
    state: &Arc<MprisState>,
) -> bool {
    let root = RootIface {
        identity: state.identity.clone(),
    };
    let player = PlayerIface {
        state: Arc::clone(state),
    };
    let server = bus.object_server();
    if let Err(error) = server.at(MPRIS_PATH, root).await {
        tracing::debug!("failed to register MPRIS root interface: {error}");
        return false;
    }
    if let Err(error) = server.at(MPRIS_PATH, player).await {
        tracing::debug!("failed to register MPRIS player interface: {error}");
        let _ = server.remove::<RootIface, _>(MPRIS_PATH).await;
        return false;
    }
    if let Err(error) = bus.request_name(bus_name).await {
        tracing::debug!("failed to claim MPRIS bus name {bus_name}: {error}");
        unregister_interfaces(bus, bus_name).await;
        return false;
    }
    true
}

async fn unregister_interfaces(bus: &zbus::Connection, bus_name: &str) {
    let _ = bus.release_name(bus_name).await;
    let server = bus.object_server();
    let _ = server.remove::<PlayerIface, _>(MPRIS_PATH).await;
    let _ = server.remove::<RootIface, _>(MPRIS_PATH).await;
}

async fn emit_property_changes(bus: &zbus::Connection, prev: MprisSnapshot, next: MprisSnapshot) {
    if prev == next {
        return;
    }
    let Ok(iface) = bus
        .object_server()
        .interface::<_, PlayerIface>(MPRIS_PATH)
        .await
    else {
        return;
    };
    let guard = iface.get().await;
    let emitter = iface.signal_emitter();
    if prev.status != next.status {
        let _ = guard.playback_status_changed(emitter).await;
    }
    if prev.rate_bits != next.rate_bits {
        let _ = guard.rate_changed(emitter).await;
    }
    if prev.volume_bits != next.volume_bits {
        let _ = guard.volume_changed(emitter).await;
    }
    if prev.can_seek != next.can_seek {
        let _ = guard.can_seek_changed(emitter).await;
    }
    if prev.metadata_gen != next.metadata_gen || prev.duration_ms != next.duration_ms {
        let _ = guard.metadata_changed(emitter).await;
    }
}

fn owned_value<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
    meridian_loop::bus::owned(value)
}

fn sanitize_bus_segment(raw: &str) -> String {
    let mapped: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let trimmed = mapped.trim_start_matches(|c: char| !c.is_ascii_alphabetic());
    if trimmed.is_empty() {
        "player".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bus_name_sanitizes_desktop_entry_and_name() {
        let id = MprisIdentity::new("Reel Player", "org.meridian.Reel");
        let name = id.bus_name(3);
        assert!(name.starts_with("org.mpris.MediaPlayer2.org_meridian_Reel.instance"));
        assert!(name.ends_with("_3"));
        assert!(zbus::names::WellKnownName::try_from(name.as_str()).is_ok());

        let fallback = MprisIdentity::new("123!!!", "");
        let name = fallback.bus_name(1);
        assert!(name.starts_with("org.mpris.MediaPlayer2.player.instance"));
        assert!(zbus::names::WellKnownName::try_from(name.as_str()).is_ok());
    }
}
