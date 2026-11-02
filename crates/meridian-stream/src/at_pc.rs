//! What a stream asks of the session on the PC: someone there to allow it, and
//! the machine not to sleep under it.

use std::{
    cell::Cell,
    collections::HashMap,
    os::fd::OwnedFd,
    rc::Rc,
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

use gio::prelude::*;
use glib::variant::Handle;
use meridian_i18n::{gettext, gettext_f};

const SCHEMA: &str = "org.meridian.stream";
const CONFIRM: &str = "confirm-connections";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const ALLOW: &str = "allow";
const PATIENCE: Duration = Duration::from_secs(30);
const BUS_TIMEOUT_MS: i32 = 2000;

/// Whether someone at the PC is to allow each connection.
pub fn confirm_connections() -> bool {
    let installed = gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(SCHEMA, true))
        .is_some();
    installed && gio::Settings::new(SCHEMA).boolean(CONFIRM)
}

/// Asks with a notification whether `device` may have the session: the answer
/// comes on what this returns.
pub fn ask_to_allow(device: String) -> Receiver<bool> {
    let (answer, answered) = mpsc::channel();
    thread::spawn(move || {
        let allowed = allowed_by_someone(&device).unwrap_or_else(|error| {
            tracing::warn!("nobody can be asked about {device}: {error}");
            false
        });
        let _ = answer.send(allowed);
    });
    answered
}

fn allowed_by_someone(device: &str) -> Result<bool, glib::Error> {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| notify_and_wait(&context, device))
        .map_err(|error| glib::Error::new(gio::IOErrorEnum::Failed, &error.to_string()))?
}

fn notify_and_wait(context: &glib::MainContext, device: &str) -> Result<bool, glib::Error> {
    let bus = gio::bus_get_sync(gio::BusType::Session, None::<&gio::Cancellable>)?;
    let main_loop = glib::MainLoop::new(Some(context), false);
    let told = Rc::new(Cell::new(None::<u32>));
    let allowed = Rc::new(Cell::new(false));
    let heard = {
        let (told, allowed, main_loop) = (Rc::clone(&told), Rc::clone(&allowed), main_loop.clone());
        bus.subscribe_to_signal(
            Some(NOTIFICATIONS),
            Some(NOTIFICATIONS),
            None,
            Some(NOTIFICATIONS_PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let id = signal
                    .parameters
                    .try_child_value(0)
                    .and_then(|id| id.get::<u32>());
                if id.is_none() || id != told.get() {
                    return;
                }
                match signal.signal_name {
                    "ActionInvoked" => {
                        let action = signal
                            .parameters
                            .try_child_value(1)
                            .and_then(|action| action.get::<String>());
                        allowed.set(action.as_deref() == Some(ALLOW));
                        main_loop.quit();
                    }
                    "NotificationClosed" => main_loop.quit(),
                    _ => {}
                }
            },
        )
    };
    let mut hints: HashMap<&str, glib::Variant> = HashMap::new();
    hints.insert("urgency", 2_u8.to_variant());
    let arguments = (
        gettext("Streaming"),
        0_u32,
        "network-transmit-symbolic",
        gettext("A device wants to stream this session"),
        gettext_f(
            "{device} gave the password and is waiting to be let in.",
            &[("device", glib::markup_escape_text(device).as_str())],
        ),
        vec![
            ALLOW.to_owned(),
            gettext("Allow"),
            "refuse".to_owned(),
            gettext("Refuse"),
        ],
        hints,
        i32::try_from(PATIENCE.as_millis()).unwrap_or(i32::MAX),
    )
        .to_variant();
    let reply = bus.call_sync(
        Some(NOTIFICATIONS),
        NOTIFICATIONS_PATH,
        NOTIFICATIONS,
        "Notify",
        Some(&arguments),
        Some(glib::VariantTy::new("(u)").expect("a type")),
        gio::DBusCallFlags::NONE,
        BUS_TIMEOUT_MS,
        None::<&gio::Cancellable>,
    )?;
    let (id,) = reply.get::<(u32,)>().expect("a number, as asked");
    told.set(Some(id));
    let ending = main_loop.clone();
    let timeout = glib::timeout_source_new(PATIENCE, None, glib::Priority::DEFAULT, move || {
        ending.quit();
        glib::ControlFlow::Break
    });
    timeout.attach(Some(context));
    main_loop.run();
    timeout.destroy();
    drop(heard);
    let _ = bus.call_sync(
        Some(NOTIFICATIONS),
        NOTIFICATIONS_PATH,
        NOTIFICATIONS,
        "CloseNotification",
        Some(&(id,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        BUS_TIMEOUT_MS,
        None::<&gio::Cancellable>,
    );
    Ok(allowed.get())
}

/// Keeps the machine from sleeping until what this returns is closed: with its
/// monitors dark and nobody at them, it would otherwise take itself for idle.
pub fn keep_awake() -> Result<OwnedFd, glib::Error> {
    let bus = gio::bus_get_sync(gio::BusType::System, None::<&gio::Cancellable>)?;
    let (reply, fds) = bus.call_with_unix_fd_list_sync(
        Some("org.freedesktop.login1"),
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
        "Inhibit",
        Some(&("sleep", "Meridian", "Streaming this session", "block").to_variant()),
        Some(glib::VariantTy::new("(h)").expect("a type")),
        gio::DBusCallFlags::NONE,
        BUS_TIMEOUT_MS,
        None::<&gio::UnixFDList>,
        None::<&gio::Cancellable>,
    )?;
    let (Handle(index),) = reply.get::<(Handle,)>().expect("a handle, as asked");
    fds.ok_or_else(|| glib::Error::new(gio::IOErrorEnum::InvalidData, "no file passed"))?
        .get(index)
}
