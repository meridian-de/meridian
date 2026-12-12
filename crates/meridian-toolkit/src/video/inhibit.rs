//! Playback sleep and idle inhibition over D-Bus.
//!
//! Uses `org.freedesktop.portal.Inhibit` when available and falls back to
//! `org.freedesktop.ScreenSaver`. Held only while video playback is active,
//! released on pause, stop, end of stream, or drop, and silently disabled when
//! no session bus or inhibition service is reachable.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use zbus::zvariant::{OwnedObjectPath, Value};

use super::worker::SharedState;

const PORTAL_SERVICE: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_INHIBIT: &str = "org.freedesktop.portal.Inhibit";
const PORTAL_REQUEST: &str = "org.freedesktop.portal.Request";

const SCREENSAVER_SERVICE: &str = "org.freedesktop.ScreenSaver";
const SCREENSAVER_PATH: &str = "/org/freedesktop/ScreenSaver";
const SCREENSAVER_IFACE: &str = "org.freedesktop.ScreenSaver";

/// `org.freedesktop.portal.Inhibit` flags: suspend (4) | idle (8).
const INHIBIT_FLAGS: u32 = 4 | 8;
const INHIBIT_REASON: &str = "Playing video";

enum Hold {
    Portal(OwnedObjectPath),
    ScreenSaver(u32),
}

struct Running {
    stop: Arc<AtomicBool>,
    wake: async_channel::Sender<()>,
}

impl Running {
    fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
        self.wake.close();
    }
}

#[derive(Default)]
struct Slot {
    bus_override: Option<zbus::Connection>,
    running: Option<Running>,
}

/// Manages session sleep/idle inhibition for one [`super::VideoPlayer`].
pub(super) struct SleepInhibitor {
    shared: Arc<SharedState>,
    app_name: String,
    slot: Mutex<Slot>,
}

impl SleepInhibitor {
    pub(super) fn new(shared: Arc<SharedState>, app_name: String) -> Self {
        Self {
            shared,
            app_name,
            slot: Mutex::new(Slot::default()),
        }
    }

    /// Starts watching playback state if not already started and wakes the
    /// watcher so an active play state acquires inhibition promptly.
    pub(super) fn ensure_started(&self) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(running) = &slot.running {
            let _ = running.wake.try_send(());
            return;
        }
        let bus = slot.bus_override.clone();
        slot.running = Some(self.spawn_watcher(bus));
    }

    /// Injects a private test D-Bus connection and starts watching immediately.
    #[cfg(any(test, feature = "testing"))]
    pub(super) fn attach_bus(&self, bus: zbus::Connection) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(prev) = slot.running.take() {
            prev.shutdown();
        }
        slot.bus_override = Some(bus.clone());
        slot.running = Some(self.spawn_watcher(Some(bus)));
    }

    fn spawn_watcher(&self, bus: Option<zbus::Connection>) -> Running {
        let (tx, rx) = async_channel::bounded::<()>(1);
        self.shared
            .watchers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(tx.clone());
        let _ = tx.try_send(());
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::clone(&self.shared);
        let app_name = self.app_name.clone();
        let stop_flag = Arc::clone(&stop);
        meridian_loop::spawn_off_thread(move || {
            zbus::block_on(run_inhibit_loop(bus, shared, app_name, rx, stop_flag));
        });
        Running { stop, wake: tx }
    }
    /// Stops the watcher and releases any held inhibition immediately.
    pub(super) fn shutdown(&self) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(running) = slot.running.take() {
            running.shutdown();
        }
    }
}

impl Drop for SleepInhibitor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Default)]
struct HoldState {
    hold: Option<Hold>,
    attempted: bool,
}

async fn run_inhibit_loop(
    bus_override: Option<zbus::Connection>,
    shared: Arc<SharedState>,
    app_name: String,
    rx: async_channel::Receiver<()>,
    stop: Arc<AtomicBool>,
) {
    let Some(bus) = connect_bus(bus_override).await else {
        return;
    };
    let mut state = HoldState::default();
    while rx.recv().await.is_ok() {
        if stop.load(Ordering::Acquire) {
            break;
        }
        sync_hold(&bus, &shared, &app_name, &stop, &mut state).await;
    }
    release_hold(&bus, &mut state.hold).await;
}

async fn connect_bus(bus_override: Option<zbus::Connection>) -> Option<zbus::Connection> {
    if let Some(bus) = bus_override {
        return Some(bus);
    }
    match meridian_loop::bus::session().await {
        Ok(bus) => Some(bus),
        Err(error) => {
            tracing::debug!("sleep inhibition unavailable: {error}");
            None
        }
    }
}

async fn sync_hold(
    bus: &zbus::Connection,
    shared: &SharedState,
    app_name: &str,
    stop: &AtomicBool,
    state: &mut HoldState,
) {
    let playing = shared.playing.load(Ordering::Acquire);
    if playing && state.hold.is_none() && !state.attempted {
        state.attempted = true;
        state.hold = acquire_hold(bus, app_name).await;
        let still_playing = shared.playing.load(Ordering::Acquire);
        if stop.load(Ordering::Acquire) || !still_playing {
            release_hold(bus, &mut state.hold).await;
            if !still_playing {
                state.attempted = false;
            }
        }
    } else if !playing {
        state.attempted = false;
        if state.hold.is_some() {
            release_hold(bus, &mut state.hold).await;
        }
    }
}

async fn acquire_hold(bus: &zbus::Connection, app_name: &str) -> Option<Hold> {
    match acquire_portal(bus).await {
        Ok(path) => return Some(Hold::Portal(path)),
        Err(error) => {
            tracing::debug!("portal sleep inhibition unavailable, trying ScreenSaver: {error}");
        }
    }
    match acquire_screensaver(bus, app_name).await {
        Ok(cookie) => Some(Hold::ScreenSaver(cookie)),
        Err(error) => {
            tracing::debug!("ScreenSaver sleep inhibition unavailable: {error}");
            None
        }
    }
}

async fn acquire_portal(bus: &zbus::Connection) -> zbus::Result<OwnedObjectPath> {
    static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);
    let token = format!(
        "meridian_video_{}",
        NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)
    );
    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("reason", Value::from(INHIBIT_REASON));
    options.insert("handle_token", Value::from(token));
    let reply = bus
        .call_method(
            Some(PORTAL_SERVICE),
            PORTAL_PATH,
            Some(PORTAL_INHIBIT),
            "Inhibit",
            &("", INHIBIT_FLAGS, options),
        )
        .await?;
    reply.body().deserialize()
}

async fn acquire_screensaver(bus: &zbus::Connection, app_name: &str) -> zbus::Result<u32> {
    let name = if app_name.is_empty() {
        "Meridian Video"
    } else {
        app_name
    };
    let reply = bus
        .call_method(
            Some(SCREENSAVER_SERVICE),
            SCREENSAVER_PATH,
            Some(SCREENSAVER_IFACE),
            "Inhibit",
            &(name, INHIBIT_REASON),
        )
        .await?;
    reply.body().deserialize()
}

async fn release_hold(bus: &zbus::Connection, hold: &mut Option<Hold>) {
    let Some(active) = hold.take() else {
        return;
    };
    let result = match active {
        Hold::Portal(path) => bus
            .call_method(
                Some(PORTAL_SERVICE),
                path.as_str(),
                Some(PORTAL_REQUEST),
                "Close",
                &(),
            )
            .await
            .map(|_| ()),
        Hold::ScreenSaver(cookie) => bus
            .call_method(
                Some(SCREENSAVER_SERVICE),
                SCREENSAVER_PATH,
                Some(SCREENSAVER_IFACE),
                "UnInhibit",
                &(cookie,),
            )
            .await
            .map(|_| ()),
    };
    if let Err(error) = result {
        tracing::debug!("sleep inhibition release failed: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use meridian_testing::{Bus, Service};

    use super::*;

    const FAILING_SCREENSAVER_XML: &str = r#"<node><interface name="org.freedesktop.ScreenSaver">
      <method name="Inhibit">
        <arg type="s" direction="in"/>
        <arg type="s" direction="in"/>
        <arg type="u" direction="out"/>
      </method>
    </interface></node>"#;

    #[test]
    fn failed_inhibit_retries_only_after_pause_transition() {
        let dir = tempfile::tempdir().expect("bus dir");
        let bus = Bus::start(dir.path());
        let screensaver = Service::builder(SCREENSAVER_SERVICE)
            .object(SCREENSAVER_PATH, FAILING_SCREENSAVER_XML, |_| {
                Err((
                    "org.freedesktop.DBus.Error.Failed".to_owned(),
                    "unavailable".to_owned(),
                ))
            })
            .start(bus.address());

        let conn = zbus::block_on(
            zbus::connection::Builder::address(bus.address())
                .expect("bus address")
                .build(),
        )
        .expect("connect test bus");
        let shared = SharedState::new(
            (640, 360),
            Duration::from_secs(10),
            Vec::new(),
            Vec::new(),
            None,
        );
        let stop = AtomicBool::new(false);
        let mut state = HoldState::default();

        shared.playing.store(true, Ordering::Release);
        for _ in 0..4 {
            zbus::block_on(sync_hold(&conn, &shared, "TestApp", &stop, &mut state));
        }
        assert_eq!(
            screensaver.calls_to("Inhibit").len(),
            1,
            "failed acquisition must not retry on subsequent playback wakeups"
        );

        shared.playing.store(false, Ordering::Release);
        zbus::block_on(sync_hold(&conn, &shared, "TestApp", &stop, &mut state));

        shared.playing.store(true, Ordering::Release);
        for _ in 0..3 {
            zbus::block_on(sync_hold(&conn, &shared, "TestApp", &stop, &mut state));
        }
        assert_eq!(
            screensaver.calls_to("Inhibit").len(),
            2,
            "resuming after pause must retry acquisition once"
        );
    }
}
