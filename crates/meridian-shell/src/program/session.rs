//! What happens in the session that programs written for the second
//! protocol are told: the computer waking from sleep, and the network
//! coming and going. Watched from the first such program on.

use std::cell::{Cell, OnceCell};

use gio::prelude::*;
use serde_json::{Value, json};

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";

struct Watch {
    online: Cell<bool>,
    waking: OnceCell<gio::SignalSubscription>,
}

thread_local! {
    static WATCH: OnceCell<Watch> = const { OnceCell::new() };
}

/// Whether the network reaches the internet, as `{"event": "online"}`
/// tells it, each change of it told with `tell` from now on, and each
/// waking from sleep.
pub fn online(tell: fn(&Value)) -> Value {
    WATCH.with(|watch| {
        let watch = watch.get_or_init(|| start(tell));
        json!({"event": "online", "online": watch.online.get()})
    })
}

fn start(tell: fn(&Value)) -> Watch {
    let monitor = gio::NetworkMonitor::default();
    monitor.connect_network_changed(move |monitor, _| {
        let online = reaches(monitor);
        let changed = WATCH.with(|watch| {
            watch
                .get()
                .is_some_and(|watch| watch.online.replace(online) != online)
        });
        if changed {
            tell(&json!({"event": "online", "online": online}));
        }
    });
    glib::spawn_future_local(async move {
        let bus = match gio::bus_get_future(gio::BusType::System).await {
            Ok(bus) => bus,
            Err(error) => {
                tracing::warn!("applets are not told of waking from sleep: {error}");
                return;
            }
        };
        let subscription = bus.subscribe_to_signal(
            Some(LOGIND),
            Some(LOGIND_MANAGER),
            Some("PrepareForSleep"),
            Some(LOGIND_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if signal.parameters.get::<(bool,)>() == Some((false,)) {
                    tell(&json!({"event": "resumed"}));
                }
            },
        );
        WATCH.with(|watch| {
            if let Some(watch) = watch.get() {
                let _ = watch.waking.set(subscription);
            }
        });
    });
    Watch {
        online: Cell::new(reaches(&monitor)),
        waking: OnceCell::new(),
    }
}

fn reaches(monitor: &gio::NetworkMonitor) -> bool {
    monitor.connectivity() == gio::NetworkConnectivity::Full
}
