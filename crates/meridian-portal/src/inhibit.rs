//! `org.freedesktop.impl.portal.Inhibit`: holds compositor idle timers and
//! logind suspend off while a portal inhibition request stays open.

use std::{
    cell::RefCell,
    collections::HashMap,
    future,
    os::fd::OwnedFd,
    pin::pin,
    rc::{Rc, Weak},
};

use futures_util::{StreamExt as _, future as fut, stream};
use meridian_loop::bus;
use zbus::zvariant::{self, ObjectPath, OwnedObjectPath, OwnedValue};

use crate::{
    options,
    portal::{self, Bus, Call, OBJECT_PATH, Refusal, Registration, Return},
    request::Request,
    session,
    wayland::Wayland,
};

const NAME: &str = "org.freedesktop.impl.portal.Inhibit";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.Inhibit">
    <method name="Inhibit">
      <arg type="o" name="handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="window" direction="in"/>
      <arg type="u" name="flags" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
    </method>
    <method name="CreateMonitor">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="window" direction="in"/>
      <arg type="u" name="response" direction="out"/>
    </method>
    <method name="QueryEndResponse">
      <arg type="o" name="session_handle" direction="in"/>
    </method>
    <signal name="StateChanged">
      <arg type="o" name="session_handle"/>
      <arg type="a{sv}" name="state"/>
    </signal>
  </interface>
</node>"#;

const FLAG_SUSPEND: u32 = 4;
const FLAG_IDLE: u32 = 8;
const SESSION_RUNNING: u32 = 1;
const SESSION_ENDING: u32 = 3;
/// Caps active portal inhibitions so runaway callers cannot exhaust fds or
/// memory.
const MAX_INHIBITS: usize = 256;
const MAX_MONITORS: usize = 64;

const LOGIND_SERVICE: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";

const SCREENSAVER_SERVICE: &str = "org.freedesktop.ScreenSaver";
const SCREENSAVER_PATH: &str = "/org/freedesktop/ScreenSaver";
const SCREENSAVER_INTERFACE: &str = "org.freedesktop.ScreenSaver";

pub struct Inhibit {
    _registration: Registration,
    _state: Rc<State>,
}

struct Monitor {
    _registration: session::Exported,
    _watch: meridian_loop::Task,
}

struct State {
    wayland: Option<Rc<Wayland>>,
    holds: RefCell<HashMap<String, meridian_loop::Task>>,
    monitors: RefCell<HashMap<String, Monitor>>,
}

impl Inhibit {
    pub fn export(bus: &Bus, wayland: Option<&Rc<Wayland>>) -> Result<Self, Refusal> {
        let state = Rc::new(State {
            wayland: wayland.cloned(),
            holds: RefCell::default(),
            monitors: RefCell::default(),
        });
        let handler_state = Rc::clone(&state);
        let registration = bus.register(
            OBJECT_PATH,
            (NAME, INTERFACE),
            portal::no_properties,
            move |call| match call.member().as_str() {
                "Inhibit" => handler_state.inhibit(call),
                "CreateMonitor" => handler_state.create_monitor(call),
                "QueryEndResponse" => call.reply(Ok(Return::empty())),
                other => call.reply(Err(portal::unknown_method(other))),
            },
        )?;
        Ok(Self {
            _registration: registration,
            _state: state,
        })
    }
}

impl State {
    fn inhibit(self: &Rc<Self>, call: Call) {
        type Args = (
            OwnedObjectPath,
            String,
            String,
            u32,
            HashMap<String, OwnedValue>,
        );
        let (handle, app_id, _window, flags, opts) = match call.args::<Args>() {
            Ok(args) => args,
            Err(error) => {
                call.reply(Err(error));
                return;
            }
        };
        if self.holds.borrow().len() >= MAX_INHIBITS {
            call.reply(Err(portal::failed("too many active inhibitions")));
            return;
        }
        let handle = handle.as_str().to_owned();
        let request = match Request::export(call.bus(), &handle) {
            Ok(request) => request,
            Err(error) => {
                call.reply(Err(error));
                return;
            }
        };
        let reason = options::text(&opts, "reason");
        let reason = if reason.is_empty() {
            "Inhibited by application".to_owned()
        } else {
            reason
        };
        let who = if app_id.is_empty() {
            "Meridian".to_owned()
        } else {
            app_id
        };
        let idle_hold = if flags & FLAG_IDLE != 0 {
            self.wayland.as_ref().and_then(Wayland::inhibit_idle)
        } else {
            None
        };
        let suspend = flags & FLAG_SUSPEND != 0;
        let sender = call.sender();
        let connection = call.bus().connection().clone();
        call.reply(Ok(Return::empty()));

        let weak = Rc::downgrade(self);
        let key = handle.clone();
        let task = meridian_loop::Task::start(async move {
            Box::pin(hold_inhibition(
                request, connection, sender, idle_hold, suspend, who, reason,
            ))
            .await;
            if let Some(state) = weak.upgrade() {
                state.holds.borrow_mut().remove(&key);
            }
        });
        self.holds.borrow_mut().insert(handle, task);
    }

    fn create_monitor(self: &Rc<Self>, call: Call) {
        type Args = (OwnedObjectPath, OwnedObjectPath, String, String);
        let (_handle, session_handle, _app_id, _window) = match call.args::<Args>() {
            Ok(args) => args,
            Err(error) => {
                call.reply(Err(error));
                return;
            }
        };
        if self.monitors.borrow().len() >= MAX_MONITORS {
            call.reply(Err(portal::failed("too many active inhibit monitors")));
            return;
        }
        let session_path = session_handle.as_str().to_owned();
        let weak = Rc::downgrade(self);
        let registration = match session::export(call.bus(), &session_path, None, move |path| {
            if let Some(state) = weak.upgrade() {
                state.monitors.borrow_mut().remove(path);
            }
        }) {
            Ok(registration) => registration,
            Err(error) => {
                call.reply(Err(error));
                return;
            }
        };
        let bus = call.bus().clone();
        let sender = call.sender();
        let watch = meridian_loop::Task::start(monitor_session(
            bus,
            session_path.clone(),
            sender,
            Rc::downgrade(self),
        ));
        self.monitors.borrow_mut().insert(
            session_path,
            Monitor {
                _registration: registration,
                _watch: watch,
            },
        );
        call.reply(Ok(Return::with((0u32,))));
    }
}

#[derive(Debug, Clone, Copy)]
enum MonitorEvent {
    ScreensaverActive(bool),
    ScreensaverPresence(bool),
    Shutdown(bool),
}

fn emit_state(bus: &Bus, session_path: &str, screensaver_active: bool, session_state: u32) {
    if let Ok(path) = ObjectPath::try_from(session_path) {
        let mut state = HashMap::new();
        state.insert("screensaver-active", portal::owned(screensaver_active));
        state.insert("session-state", portal::owned(session_state));
        bus.emit(OBJECT_PATH, NAME, "StateChanged", &(path, state));
    }
}

async fn query_screensaver_active(connection: &zbus::Connection) -> bool {
    let Ok(reply) = connection
        .call_method(
            Some(SCREENSAVER_SERVICE),
            SCREENSAVER_PATH,
            Some(SCREENSAVER_INTERFACE),
            "GetActive",
            &(),
        )
        .await
    else {
        return false;
    };
    reply.body().deserialize::<bool>().unwrap_or(false)
}

async fn monitor_session(
    bus: Bus,
    session_path: String,
    sender: Option<String>,
    state: Weak<State>,
) {
    let connection = bus.connection().clone();
    let caller_gone = Box::pin(wait_caller_gone(&connection, sender.as_deref()));
    let watch = Box::pin(watch_session_state(bus, session_path.clone()));
    if let fut::Either::Right(_) = fut::select(watch, caller_gone).await
        && let Some(state) = state.upgrade()
    {
        state.monitors.borrow_mut().remove(&session_path);
    }
}

async fn screensaver_signals(
    connection: &zbus::Connection,
) -> stream::LocalBoxStream<'static, MonitorEvent> {
    match bus::signals(
        connection,
        (
            Some(SCREENSAVER_SERVICE),
            SCREENSAVER_PATH,
            SCREENSAVER_INTERFACE,
        ),
        Some("ActiveChanged"),
    )
    .await
    {
        Ok(signals) => signals
            .filter_map(|msg| async move {
                bus::body::<bool>(&msg).map(MonitorEvent::ScreensaverActive)
            })
            .boxed_local(),
        Err(error) => {
            tracing::debug!("cannot watch screensaver signals for inhibit monitor: {error}");
            stream::pending().boxed_local()
        }
    }
}

async fn screensaver_presence(
    connection: &zbus::Connection,
) -> stream::LocalBoxStream<'static, MonitorEvent> {
    match bus::presence(connection, SCREENSAVER_SERVICE).await {
        Ok(presence) => presence
            .map(MonitorEvent::ScreensaverPresence)
            .boxed_local(),
        Err(error) => {
            tracing::debug!("cannot watch screensaver presence for inhibit monitor: {error}");
            stream::pending().boxed_local()
        }
    }
}

async fn shutdown_signals() -> stream::LocalBoxStream<'static, MonitorEvent> {
    let system = match bus::system().await {
        Ok(system) => system,
        Err(error) => {
            tracing::debug!("no system bus for inhibit monitor: {error}");
            return stream::pending().boxed_local();
        }
    };
    match bus::signals(
        &system,
        (Some(LOGIND_SERVICE), LOGIND_PATH, LOGIND_MANAGER),
        Some("PrepareForShutdown"),
    )
    .await
    {
        Ok(signals) => signals
            .filter_map(|msg| async move { bus::body::<bool>(&msg).map(MonitorEvent::Shutdown) })
            .boxed_local(),
        Err(error) => {
            tracing::debug!("cannot watch logind shutdown for inhibit monitor: {error}");
            stream::pending().boxed_local()
        }
    }
}

async fn watch_session_state(bus: Bus, session_path: String) {
    let connection = bus.connection();
    let active_stream = screensaver_signals(connection).await;
    let presence_stream = screensaver_presence(connection).await;
    let shutdown_stream = shutdown_signals().await;

    let mut screensaver_active = query_screensaver_active(connection).await;
    let mut session_state = SESSION_RUNNING;
    emit_state(&bus, &session_path, screensaver_active, session_state);

    let mut events = stream::select(
        stream::select(active_stream, presence_stream),
        shutdown_stream,
    );
    while let Some(event) = events.next().await {
        let next = match event {
            MonitorEvent::ScreensaverActive(active) => (active, session_state),
            MonitorEvent::ScreensaverPresence(false) => (false, session_state),
            MonitorEvent::ScreensaverPresence(true) => {
                (query_screensaver_active(connection).await, session_state)
            }
            MonitorEvent::Shutdown(starting) => (
                screensaver_active,
                if starting {
                    SESSION_ENDING
                } else {
                    SESSION_RUNNING
                },
            ),
        };
        if next != (screensaver_active, session_state) {
            (screensaver_active, session_state) = next;
            emit_state(&bus, &session_path, screensaver_active, session_state);
        }
    }
}

async fn hold_inhibition(
    mut request: Request,
    connection: zbus::Connection,
    sender: Option<String>,
    _idle_hold: Option<crate::wayland::IdleHold>,
    suspend: bool,
    who: String,
    reason: String,
) {
    let caller_gone = Box::pin(wait_caller_gone(&connection, sender.as_deref()));
    let work = Box::pin(async {
        let _sleep_fd = if suspend {
            inhibit_logind_sleep(&who, &reason).await
        } else {
            None
        };
        future::pending::<()>().await;
    });
    let raced = async {
        let _ = fut::select(work, caller_gone).await;
    };
    let _ = request.unless_closed(raced).await;
}

async fn inhibit_logind_sleep(who: &str, reason: &str) -> Option<OwnedFd> {
    let system = bus::system()
        .await
        .inspect_err(|error| tracing::warn!("no system bus for sleep inhibition: {error}"))
        .ok()?;
    let reply = system
        .call_method(
            Some(LOGIND_SERVICE),
            LOGIND_PATH,
            Some(LOGIND_MANAGER),
            "Inhibit",
            &("sleep", who, reason, "block"),
        )
        .await
        .inspect_err(|error| tracing::warn!("logind refused sleep inhibition: {error}"))
        .ok()?;
    let fd: zvariant::OwnedFd = reply
        .body()
        .deserialize()
        .inspect_err(|error| tracing::warn!("unexpected logind Inhibit reply: {error}"))
        .ok()?;
    Some(fd.into())
}

async fn wait_caller_gone(connection: &zbus::Connection, sender: Option<&str>) {
    let Some(sender) = sender else {
        future::pending::<()>().await;
        return;
    };
    let Ok(presence) = bus::presence(connection, sender).await else {
        future::pending::<()>().await;
        return;
    };
    let mut presence = pin!(presence);
    while let Some(owned) = presence.next().await {
        if !owned {
            return;
        }
    }
}
