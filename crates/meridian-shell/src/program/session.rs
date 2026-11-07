//! What programs written for the second protocol are told of the session:
//! whether the network reaches the internet, the style the shell is drawn
//! in, and the computer waking from sleep. Watched from the first such
//! program on.

use std::cell::{Cell, OnceCell, RefCell};

use gio::prelude::*;
use meridian_toolkit::style::{Scheme, Session};
use serde_json::{Value, json};

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";

struct Watch {
    online: Cell<bool>,
    style: RefCell<Value>,
    looks: Session,
    waking: OnceCell<gio::SignalSubscription>,
}

thread_local! {
    static WATCH: OnceCell<Watch> = const { OnceCell::new() };
}

/// What a program is told of the session as it starts: whether it is
/// online, and the shell's style. Each change of either is told with
/// `tell` from now on, and each waking from sleep.
pub fn as_it_is(tell: fn(&Value)) -> [Value; 2] {
    WATCH.with(|watch| {
        let watch = watch.get_or_init(|| start(tell));
        [
            json!({"event": "online", "online": watch.online.get()}),
            watch.style.borrow().clone(),
        ]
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
    let looks = Session::open();
    looks.connect_changed(move || {
        let changed = WATCH.with(|watch| {
            let watch = watch.get()?;
            let style = style(&watch.looks);
            let told = watch.style.replace(style.clone());
            (told != style).then_some(style)
        });
        if let Some(style) = changed {
            tell(&style);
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
        style: RefCell::new(style(&looks)),
        looks,
        waking: OnceCell::new(),
    }
}

fn reaches(monitor: &gio::NetworkMonitor) -> bool {
    monitor.connectivity() == gio::NetworkConnectivity::Full
}

fn style(looks: &Session) -> Value {
    let choices = looks.choices().for_shell();
    let scheme = match choices.scheme {
        Scheme::Dark => "dark",
        Scheme::Light => "light",
    };
    json!({"event": "style", "scheme": scheme, "accent": format!("#{:06x}", choices.accent)})
}
