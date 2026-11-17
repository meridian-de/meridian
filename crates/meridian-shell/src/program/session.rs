//! What programs written for the second protocol are told of the session:
//! whether the network reaches the internet, the style the shell is drawn
//! in, and the computer waking from sleep. Watched from the first such
//! program on.

use std::cell::{Cell, OnceCell, RefCell};

use futures_util::StreamExt;
use meridian_toolkit::style::{Scheme, Session};
use serde_json::{Value, json};

const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";

struct Watch {
    online: Cell<bool>,
    style: RefCell<Value>,
    looks: Session,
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
    glib::spawn_future_local(async move {
        let mut routes = match meridian_network::Routes::follow() {
            Ok(routes) => routes,
            Err(error) => {
                tracing::warn!("applets are not told of the network coming and going: {error}");
                return;
            }
        };
        while routes.next().await.is_ok() {
            let online = meridian_network::online();
            let changed = WATCH.with(|watch| {
                watch
                    .get()
                    .is_some_and(|watch| watch.online.replace(online) != online)
            });
            if changed {
                tell(&json!({"event": "online", "online": online}));
            }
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
        let sleeps = async {
            let bus = meridian_loop::bus::system().await?;
            let names = (Some(LOGIND), LOGIND_PATH, LOGIND_MANAGER);
            meridian_loop::bus::signals(&bus, names, Some("PrepareForSleep")).await
        };
        let mut sleeps = match sleeps.await {
            Ok(sleeps) => Box::pin(sleeps),
            Err(error) => {
                tracing::warn!("applets are not told of waking from sleep: {error}");
                return;
            }
        };
        while let Some(signal) = sleeps.next().await {
            if meridian_loop::bus::body::<(bool,)>(&signal) == Some((false,)) {
                tell(&json!({"event": "resumed"}));
            }
        }
    });
    Watch {
        online: Cell::new(meridian_network::online()),
        style: RefCell::new(style(&looks)),
        looks,
    }
}

fn style(looks: &Session) -> Value {
    let choices = looks.choices().for_shell();
    let scheme = match choices.scheme {
        Scheme::Dark => "dark",
        Scheme::Light => "light",
    };
    json!({"event": "style", "scheme": scheme, "accent": format!("#{:06x}", choices.accent)})
}
