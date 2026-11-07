//! Notifications programs have the shell post for them: one clicked opens
//! the card of the applet it came from, as the shell's own do.

use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

use gio::prelude::*;
use meridian_i18n::gettext;
use serde_json::{Map, Value};

use super::Program;

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";

thread_local! {
    static POSTED: Rc<Posted> = Rc::default();
}

#[derive(Default)]
struct Posted {
    told: RefCell<HashMap<u32, (Weak<Program>, String)>>,
    heard: OnceCell<gio::SignalSubscription>,
}

/// Posts the notification `notice` describes for `program`: in place of
/// the one before of the same id.
pub fn post(program: &Rc<Program>, notice: &Map<String, Value>) {
    let text = |key: &str| {
        notice
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let (id, summary, body) = (text("id"), text("summary"), text("body"));
    let icon = Some(text("icon"))
        .filter(|icon| !icon.is_empty())
        .unwrap_or_else(|| program.icon());
    let icon = if icon.starts_with('/') {
        gio::File::for_path(&icon).uri().into()
    } else {
        icon
    };
    let program = Rc::downgrade(program);
    glib::spawn_future_local(async move {
        let bus = match gio::bus_get_future(gio::BusType::Session).await {
            Ok(bus) => bus,
            Err(error) => {
                tracing::warn!("no session bus to post {summary}: {error}");
                return;
            }
        };
        POSTED.with(|posted| posted.hear(&bus));
        let Some(name) = program.upgrade().map(|program| program.name().to_owned()) else {
            return;
        };
        let replaced = POSTED.with(|posted| posted.earlier(&program, &id));
        let arguments = (
            name,
            replaced,
            icon,
            summary.as_str(),
            body,
            ["default", &gettext("Open")].as_slice(),
            HashMap::<&str, glib::Variant>::new(),
            -1_i32,
        )
            .to_variant();
        let told = bus
            .call_future(
                Some(NOTIFICATIONS),
                NOTIFICATIONS_PATH,
                NOTIFICATIONS,
                "Notify",
                Some(&arguments),
                Some(glib::VariantTy::new("(u)").expect("a variant type")),
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await;
        match told.map(|reply| reply.get::<(u32,)>()) {
            Ok(Some((posted,))) => POSTED.with(|kept| {
                kept.told.borrow_mut().insert(posted, (program, id));
            }),
            Ok(None) => {}
            Err(error) => tracing::warn!("{summary} was not posted: {error}"),
        }
    });
}

impl Posted {
    fn earlier(&self, program: &Weak<Program>, id: &str) -> u32 {
        self.told
            .borrow()
            .iter()
            .find(|(_, (of, given))| Weak::ptr_eq(of, program) && given == id)
            .map_or(0, |(&posted, _)| posted)
    }

    fn hear(self: &Rc<Self>, bus: &gio::DBusConnection) {
        if self.heard.get().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let heard = bus.subscribe_to_signal(
            Some(NOTIFICATIONS),
            Some(NOTIFICATIONS),
            None,
            Some(NOTIFICATIONS_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let Some(posted) = weak.upgrade() else {
                    return;
                };
                let id = signal
                    .parameters
                    .try_child_value(0)
                    .and_then(|id| id.get::<u32>());
                let action = signal
                    .parameters
                    .try_child_value(1)
                    .and_then(|action| action.get::<String>());
                match (signal.signal_name, id) {
                    ("ActionInvoked", Some(id)) if action.as_deref() == Some("default") => {
                        let program = posted.told.borrow().get(&id).map(|(of, _)| of.clone());
                        if let Some(program) = program.and_then(|program| program.upgrade()) {
                            program.ask_open();
                        }
                    }
                    ("NotificationClosed", Some(id)) => {
                        posted.told.borrow_mut().remove(&id);
                    }
                    _ => {}
                }
            },
        );
        let _ = self.heard.set(heard);
    }
}
