//! A client of ext-idle-notify, telling the test when the seat goes idle and
//! when it is used again.

use std::os::unix::net::UnixStream;

use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_seat::WlSeat},
};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1::{self, ExtIdleNotificationV1},
    ext_idle_notifier_v1::ExtIdleNotifierV1,
};

use super::heard::Running;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Idleness {
    Idled,
    Resumed,
}

/// Watches for the seat to go unused for `timeout_ms`; for input alone,
/// whatever holds idle off, when `input_only`.
pub fn watch(stream: UnixStream, timeout_ms: u32, input_only: bool) -> Running<Idleness> {
    let connection = Connection::from_socket(stream.try_clone().unwrap()).expect("a connection");
    let (globals, mut queue) = registry_queue_init::<Watcher>(&connection).expect("the globals");
    let handle = queue.handle();
    let notifier: ExtIdleNotifierV1 = globals
        .bind(&handle, 2..=2, ())
        .expect("ext_idle_notifier_v1");
    let seat: WlSeat = globals.bind(&handle, 1..=9, ()).expect("wl_seat");
    if input_only {
        notifier.get_input_idle_notification(timeout_ms, &seat, &handle, ());
    } else {
        notifier.get_idle_notification(timeout_ms, &seat, &handle, ());
    }
    queue.roundtrip(&mut Watcher(None)).expect("the watch set");
    Running::spawn(stream, move |_, heard| {
        let mut watcher = Watcher(Some(heard));
        while queue.blocking_dispatch(&mut watcher).is_ok() {}
    })
}

struct Watcher(Option<std::sync::mpsc::Sender<Idleness>>);

impl Dispatch<ExtIdleNotificationV1, ()> for Watcher {
    fn event(
        watcher: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let idleness = match event {
            ext_idle_notification_v1::Event::Idled => Idleness::Idled,
            ext_idle_notification_v1::Event::Resumed => Idleness::Resumed,
            _ => return,
        };
        if let Some(heard) = &watcher.0 {
            let _ = heard.send(idleness);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Watcher {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

macro_rules! ignore_events {
    ($($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for Watcher {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(ExtIdleNotifierV1, WlSeat);
