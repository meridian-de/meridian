//! `org.freedesktop.ScreenSaver` on the session bus: lets applications inhibit
//! idle dimming, blanking and locking, releasing their cookies automatically
//! when their bus connection leaves the bus.

use std::{
    collections::HashMap,
    pin::pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use futures_util::StreamExt as _;
use meridian_loop::bus;
use zbus::{
    Connection,
    fdo::{self, RequestNameFlags},
    message::Header,
};

const NAME: &str = "org.freedesktop.ScreenSaver";
const PRIMARY_PATH: &str = "/org/freedesktop/ScreenSaver";
const SHORT_PATH: &str = "/ScreenSaver";
/// Caps total active cookies across the session so runaway callers cannot grow
/// memory without bound.
const MAX_INHIBITS: usize = 256;
/// Caps active cookies per bus connection so one misbehaving client cannot
/// exhaust the session's table.
const MAX_INHIBITS_PER_CALLER: usize = 64;

/// Events delivered from D-Bus callers to the main loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Inhibited(bool),
    Lock,
}

#[derive(Default)]
struct State {
    next_cookie: u32,
    entries: HashMap<u32, String>,
    per_sender: HashMap<String, usize>,
}

impl State {
    fn add(&mut self, sender: String) -> Result<(u32, bool), fdo::Error> {
        if self.entries.len() >= MAX_INHIBITS
            || self.per_sender.get(&sender).copied().unwrap_or(0) >= MAX_INHIBITS_PER_CALLER
        {
            return Err(fdo::Error::LimitsExceeded(
                "too many active screen saver inhibitions".to_owned(),
            ));
        }
        let was_empty = self.entries.is_empty();
        let mut cookie = self.next_cookie;
        loop {
            cookie = cookie.wrapping_add(1);
            if cookie != 0 && !self.entries.contains_key(&cookie) {
                break;
            }
        }
        self.next_cookie = cookie;
        *self.per_sender.entry(sender.clone()).or_default() += 1;
        self.entries.insert(cookie, sender);
        Ok((cookie, was_empty))
    }

    fn remove(&mut self, cookie: u32, sender: &str) -> Result<bool, fdo::Error> {
        if self.entries.get(&cookie).map(String::as_str) != Some(sender) {
            return Err(fdo::Error::InvalidArgs(
                "unknown inhibition cookie".to_owned(),
            ));
        }
        self.entries.remove(&cookie);
        if let Some(count) = self.per_sender.get_mut(sender) {
            *count -= 1;
            if *count == 0 {
                self.per_sender.remove(sender);
            }
        }
        Ok(self.entries.is_empty())
    }

    fn remove_sender(&mut self, sender: &str) -> bool {
        if self.per_sender.remove(sender).is_none() {
            return false;
        }
        let was_non_empty = !self.entries.is_empty();
        self.entries.retain(|_, owner| owner != sender);
        was_non_empty && self.entries.is_empty()
    }

    fn tracked_senders(&self) -> Vec<String> {
        self.per_sender.keys().cloned().collect()
    }

    fn prune_senders(&mut self, gone: &[String]) -> bool {
        let mut ended = false;
        for sender in gone {
            ended |= self.remove_sender(sender);
        }
        ended
    }
}

struct Shared {
    state: Mutex<State>,
    locked: Arc<AtomicBool>,
    events: async_channel::Sender<Event>,
}

impl Shared {
    fn add(&self, sender: String) -> fdo::Result<u32> {
        let mut state = self.state.lock().expect("screen saver state");
        let (cookie, started) = state.add(sender)?;
        if started {
            let _ = self.events.try_send(Event::Inhibited(true));
        }
        Ok(cookie)
    }

    fn remove(&self, cookie: u32, sender: &str) -> fdo::Result<()> {
        let mut state = self.state.lock().expect("screen saver state");
        if state.remove(cookie, sender)? {
            let _ = self.events.try_send(Event::Inhibited(false));
        }
        Ok(())
    }

    fn remove_sender(&self, sender: &str) {
        let mut state = self.state.lock().expect("screen saver state");
        if state.remove_sender(sender) {
            let _ = self.events.try_send(Event::Inhibited(false));
        }
    }

    fn prune_senders(&self, gone: &[String]) {
        let mut state = self.state.lock().expect("screen saver state");
        if state.prune_senders(gone) {
            let _ = self.events.try_send(Event::Inhibited(false));
        }
    }

    fn is_inhibited(&self) -> bool {
        !self
            .state
            .lock()
            .expect("screen saver state")
            .entries
            .is_empty()
    }
}

#[derive(Clone)]
struct ScreenSaverIface(Arc<Shared>);

#[zbus::interface(name = "org.freedesktop.ScreenSaver")]
impl ScreenSaverIface {
    #[expect(
        clippy::needless_pass_by_value,
        reason = "zbus injects the message header by value"
    )]
    fn inhibit(
        &self,
        #[zbus(header)] header: Header<'_>,
        application_name: &str,
        reason_for_inhibit: &str,
    ) -> fdo::Result<u32> {
        let sender = header
            .sender()
            .map(|name| name.as_str().to_owned())
            .ok_or_else(|| fdo::Error::Failed("missing bus sender".to_owned()))?;
        tracing::debug!(
            sender = %sender,
            app = application_name,
            reason = reason_for_inhibit,
            "screen saver inhibited"
        );
        self.0.add(sender)
    }

    #[zbus(name = "UnInhibit")]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "zbus injects the message header by value"
    )]
    fn un_inhibit(&self, #[zbus(header)] header: Header<'_>, cookie: u32) -> fdo::Result<()> {
        let sender = header
            .sender()
            .map(zbus::names::UniqueName::as_str)
            .ok_or_else(|| fdo::Error::Failed("missing bus sender".to_owned()))?;
        self.0.remove(cookie, sender)
    }

    fn get_active(&self) -> bool {
        self.0.locked.load(Ordering::Relaxed)
    }

    fn lock(&self) {
        let _ = self.0.events.try_send(Event::Lock);
    }

    #[expect(
        clippy::unused_self,
        reason = "zbus interface methods require a receiver"
    )]
    fn simulate_user_activity(&self) {}

    #[zbus(signal)]
    async fn active_changed(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        active: bool,
    ) -> zbus::Result<()>;
}

/// Active `org.freedesktop.ScreenSaver` service on the session bus.
pub struct ScreenSaver {
    bus: Connection,
    locked: Arc<AtomicBool>,
    _watch: meridian_loop::Task,
    _dispatch: meridian_loop::Task,
}

impl ScreenSaver {
    pub fn start(bus: Connection, locked: bool, on_event: impl Fn(Event) + 'static) -> Self {
        let locked = Arc::new(AtomicBool::new(locked));
        let (events_tx, events_rx) = async_channel::unbounded();
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            locked: Arc::clone(&locked),
            events: events_tx,
        });
        let watch = meridian_loop::Task::start(serve_and_watch(bus.clone(), Arc::clone(&shared)));
        let dispatch = meridian_loop::Task::start(async move {
            while let Ok(event) = events_rx.recv().await {
                let event = match event {
                    Event::Inhibited(_) => Event::Inhibited(shared.is_inhibited()),
                    Event::Lock => Event::Lock,
                };
                on_event(event);
            }
        });
        Self {
            bus,
            locked,
            _watch: watch,
            _dispatch: dispatch,
        }
    }

    pub fn set_locked(&self, locked: bool) {
        if self.locked.swap(locked, Ordering::Relaxed) == locked {
            return;
        }
        let bus = self.bus.clone();
        meridian_loop::spawn(async move {
            for path in [PRIMARY_PATH, SHORT_PATH] {
                if let Ok(iface) = bus
                    .object_server()
                    .interface::<_, ScreenSaverIface>(path)
                    .await
                    && let Err(error) =
                        ScreenSaverIface::active_changed(iface.signal_emitter(), locked).await
                {
                    tracing::warn!("could not emit ScreenSaver ActiveChanged on {path}: {error}");
                }
            }
        });
    }
}

fn disconnected_sender<'a>(name: &str, old: &'a str, new: &str) -> Option<&'a str> {
    (name.starts_with(':') && new.is_empty() && !old.is_empty()).then_some(old)
}

async fn reconcile_senders(bus: &Connection, shared: &Arc<Shared>) {
    let tracked = shared
        .state
        .lock()
        .expect("screen saver state")
        .tracked_senders();
    if tracked.is_empty() {
        return;
    }
    let dbus = match fdo::DBusProxy::builder(bus)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
    {
        Ok(dbus) => dbus,
        Err(error) => {
            tracing::warn!(
                "could not build D-Bus proxy to reconcile screen saver senders: {error}"
            );
            return;
        }
    };
    let mut gone = Vec::new();
    for sender in tracked {
        let Ok(name) = zbus::names::BusName::try_from(sender.as_str()) else {
            gone.push(sender);
            continue;
        };
        match dbus.name_has_owner(name).await {
            Ok(false) => gone.push(sender),
            Ok(true) => {}
            Err(error) => {
                tracing::warn!("could not check screen saver sender {sender}: {error}");
            }
        }
    }
    if gone.is_empty() {
        return;
    }
    shared.prune_senders(&gone);
}

async fn serve_and_watch(bus: Connection, shared: Arc<Shared>) {
    let owners = match bus::signals_with_overflow(
        &bus,
        (None, "/org/freedesktop/DBus", "org.freedesktop.DBus"),
        Some("NameOwnerChanged"),
    )
    .await
    {
        Ok(owners) => owners,
        Err(error) => {
            tracing::warn!("cannot follow bus disconnects for {NAME}: {error}");
            return;
        }
    };
    let iface = ScreenSaverIface(Arc::clone(&shared));
    for path in [PRIMARY_PATH, SHORT_PATH] {
        if let Err(error) = bus.object_server().at(path, iface.clone()).await {
            tracing::warn!("cannot expose {NAME} at {path}: {error}");
            return;
        }
    }
    if let Err(error) = bus
        .request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into())
        .await
    {
        tracing::warn!("cannot claim {NAME} on the session bus: {error}");
        return;
    }
    let mut owners = pin!(owners);
    while let Some(event) = owners.next().await {
        match event {
            bus::SignalEvent::Overflow => {
                reconcile_senders(&bus, &shared).await;
            }
            bus::SignalEvent::Message(signal) => {
                if signal
                    .header()
                    .sender()
                    .is_none_or(|sender| sender.as_str() != "org.freedesktop.DBus")
                {
                    continue;
                }
                let Ok((name, old, new)) = signal.body().deserialize::<(String, String, String)>()
                else {
                    continue;
                };
                if let Some(departed) = disconnected_sender(&name, &old, &new) {
                    shared.remove_sender(departed);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{State, disconnected_sender};

    #[test]
    fn cookies_track_ownership_and_sender_exit() {
        let mut state = State::default();
        let (first, started) = state.add(":1.10".to_owned()).unwrap();
        assert!(started);
        let (second, started_again) = state.add(":1.10".to_owned()).unwrap();
        assert!(!started_again);
        assert_ne!(first, second);
        assert!(state.remove(first, ":1.99").is_err());
        assert!(!state.remove(first, ":1.10").unwrap());
        assert!(state.remove_sender(":1.10"));
        assert!(!state.remove_sender(":1.10"));
    }

    #[test]
    fn releasing_well_known_name_keeps_unique_sender_inhibitions() {
        let mut state = State::default();
        let (cookie, started) = state.add(":1.42".to_owned()).unwrap();
        assert!(started);

        assert_eq!(
            disconnected_sender("org.mpris.MediaPlayer2.player", ":1.42", ""),
            None
        );
        assert_eq!(disconnected_sender(":1.42", ":1.42", ""), Some(":1.42"));
        assert_eq!(disconnected_sender(":1.42", ":1.42", ":1.99"), None);

        // Cookie remains intact after well-known name release and is dropped on disconnect.
        assert!(state.remove(cookie, ":1.99").is_err());
        assert!(state.remove_sender(":1.42"));
    }

    #[test]
    fn overflow_reconciliation_prunes_only_disconnected_senders() {
        let mut state = State::default();
        let _ = state.add(":1.10".to_owned()).unwrap();
        let _ = state.add(":1.20".to_owned()).unwrap();

        let tracked = state.tracked_senders();
        let gone: Vec<String> = tracked
            .into_iter()
            .filter(|sender| sender == ":1.10")
            .collect();
        assert!(!state.prune_senders(&gone));
        assert_eq!(state.tracked_senders(), vec![":1.20".to_owned()]);

        assert!(state.prune_senders(&[":1.20".to_owned()]));
        assert_eq!(state.tracked_senders(), [""; 0]);
    }

    fn test_message(member: &str, sender: &str) -> zbus::Message {
        zbus::Message::method_call(super::PRIMARY_PATH, member)
            .expect("method call builder")
            .sender(sender)
            .expect("sender")
            .build(&())
            .expect("message")
    }

    #[test]
    fn concurrent_inhibit_and_un_inhibit_keep_event_order() {
        use std::sync::{Arc, Barrier, Mutex, atomic::AtomicBool};

        const ROUNDS: u32 = 5_000;
        let (events_tx, events_rx) = async_channel::unbounded();
        let shared = Arc::new(super::Shared {
            state: Mutex::default(),
            locked: Arc::new(AtomicBool::new(false)),
            events: events_tx,
        });
        let iface_inhibit = super::ScreenSaverIface(Arc::clone(&shared));
        let iface_release = super::ScreenSaverIface(Arc::clone(&shared));
        let start = Arc::new(Barrier::new(2));
        let finish = Arc::new(Barrier::new(2));
        let (peer_start, peer_finish) = (Arc::clone(&start), Arc::clone(&finish));

        let uninhibitor = std::thread::spawn(move || {
            let msg = test_message("UnInhibit", ":1.10");
            for round in 1..=ROUNDS {
                peer_start.wait();
                while iface_release.un_inhibit(msg.header(), round).is_err() {
                    std::hint::spin_loop();
                }
                peer_finish.wait();
            }
        });

        let msg = test_message("Inhibit", ":1.10");
        for round in 1..=ROUNDS {
            start.wait();
            let cookie = iface_inhibit
                .inhibit(msg.header(), "video", "playback")
                .expect("inhibit succeeds");
            assert_eq!(cookie, round);
            finish.wait();

            let mut last = None;
            while let Ok(event) = events_rx.try_recv() {
                if let super::Event::Inhibited(on) = event {
                    last = Some(on);
                }
            }
            assert_eq!(
                last,
                Some(false),
                "round {round} left final event {last:?} while entries are empty"
            );
        }
        uninhibitor.join().expect("uninhibitor thread exits");
    }
}
