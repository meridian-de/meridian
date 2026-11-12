//! org.freedesktop.impl.portal.InputCapture: the keyboard and pointer taken
//! for an app the user allowed it, once the pointer crosses a barrier at the
//! edge of the screen, as an app sharing them with another computer does.
//! The compositor takes them and sends them to the app over EIS.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    os::fd::OwnedFd,
    rc::{Rc, Weak},
};

use futures_channel::oneshot;
use futures_util::StreamExt;
use gio::prelude::*;
use gio::{DBusConnection, DBusMethodInvocation};
use glib::{Variant, VariantDict, variant::ObjectPath};
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::accelerator;

use crate::{
    clipboard,
    portal::{self, OBJECT_PATH, Registration, Response},
    protocols::input_capture::{
        meridian_input_capture_session_v1::{self, MeridianInputCaptureSessionV1},
        meridian_input_capture_v1::Capability,
    },
    question::{self, Extra, Question, Text},
    request::Request,
    session,
    wayland::{Sink, Wayland},
};

const NAME: &str = "org.freedesktop.impl.portal.InputCapture";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.InputCapture">
    <method name="CreateSession">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="GetZones">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SetPointerBarriers">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="aa{sv}" name="barriers" direction="in"/>
      <arg type="u" name="zone_set" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="Enable">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="Disable">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="Release">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="ConnectToEIS">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="h" name="fd" direction="out"/>
    </method>
    <signal name="Disabled">
      <arg type="o" name="session_handle" direction="out"/>
      <arg type="a{sv}" name="options" direction="out"/>
    </signal>
    <signal name="Activated">
      <arg type="o" name="session_handle" direction="out"/>
      <arg type="a{sv}" name="options" direction="out"/>
    </signal>
    <signal name="Deactivated">
      <arg type="o" name="session_handle" direction="out"/>
      <arg type="a{sv}" name="options" direction="out"/>
    </signal>
    <signal name="ZonesChanged">
      <arg type="o" name="session_handle" direction="out"/>
      <arg type="a{sv}" name="options" direction="out"/>
    </signal>
    <property name="SupportedCapabilities" type="u" access="read"/>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;
const VERSION: u32 = 1;
const KEYBOARD: u32 = 1;
const POINTER: u32 = 2;
const SUPPORTED: u32 = KEYBOARD | POINTER;

struct CaptureSession {
    compositor: MeridianInputCaptureSessionV1,
    zone_set: Cell<u32>,
    refused: RefCell<Vec<u32>>,
    barriers_set: RefCell<Option<oneshot::Sender<()>>>,
    connecting: RefCell<VecDeque<oneshot::Sender<Option<OwnedFd>>>>,
    _registration: Registration,
    listening: glib::JoinHandle<()>,
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        self.listening.abort();
        self.compositor.destroy();
    }
}

pub struct InputCapture {
    _registration: Registration,
    _captures: Rc<Captures>,
}

struct Captures {
    connection: DBusConnection,
    wayland: Option<Rc<Wayland>>,
    sessions: RefCell<HashMap<String, Rc<CaptureSession>>>,
    weak: Weak<Self>,
}

impl InputCapture {
    pub fn export(
        connection: &DBusConnection,
        wayland: Option<&Rc<Wayland>>,
    ) -> Result<Self, glib::Error> {
        let captures = Rc::new_cyclic(|weak| Captures {
            connection: connection.clone(),
            wayland: wayland.cloned(),
            sessions: RefCell::default(),
            weak: weak.clone(),
        });
        let answering = Rc::clone(&captures);
        let id = connection
            .register_object(OBJECT_PATH, &portal::interface(INTERFACE, NAME))
            .method_call(move |_, _, _, _, method, parameters, invocation| {
                answering.answer(method, &parameters, invocation);
            })
            .property(|_, _, _, _, property| match property {
                "SupportedCapabilities" => SUPPORTED.to_variant(),
                _ => VERSION.to_variant(),
            })
            .build()?;
        Ok(Self {
            _registration: Registration::new(connection, id),
            _captures: captures,
        })
    }
}

fn succeeded(results: &VariantDict) -> Variant {
    portal::response(Response::Success, results)
}

impl Captures {
    fn answer(&self, method: &str, parameters: &Variant, invocation: DBusMethodInvocation) {
        let Some(captures) = self.weak.upgrade() else {
            return;
        };
        let answered = match method {
            "CreateSession" => {
                type Arguments = (ObjectPath, ObjectPath, String, String, VariantDict);
                match portal::arguments::<Arguments>(method, parameters) {
                    Ok((handle, path, app_id, parent_window, options)) => {
                        let asked = number(&options, "capabilities") & SUPPORTED;
                        glib::spawn_future_local(async move {
                            let answer = captures
                                .create(&handle, &path, &app_id, &parent_window, asked)
                                .await;
                            match answer {
                                Ok(answer) => invocation.return_value(Some(&answer)),
                                Err(error) => invocation.return_gerror(error),
                            }
                        });
                        return;
                    }
                    Err(error) => Err(error),
                }
            }
            "GetZones" => portal::arguments::<(ObjectPath, ObjectPath, String, VariantDict)>(
                method, parameters,
            )
            .and_then(|(_, path, _, _)| self.zones(&path))
            .map(Some),
            "SetPointerBarriers" => {
                type Arguments = (
                    ObjectPath,
                    ObjectPath,
                    String,
                    VariantDict,
                    Vec<VariantDict>,
                    u32,
                );
                match portal::arguments::<Arguments>(method, parameters) {
                    Ok((_, path, _, _, barriers, zone_set)) => {
                        glib::spawn_future_local(async move {
                            match captures.set_barriers(&path, &barriers, zone_set).await {
                                Ok(answer) => invocation.return_value(Some(&answer)),
                                Err(error) => invocation.return_gerror(error),
                            }
                        });
                        return;
                    }
                    Err(error) => Err(error),
                }
            }
            "Enable" | "Disable" | "Release" => {
                portal::arguments::<(ObjectPath, String, VariantDict)>(method, parameters)
                    .and_then(|(path, _, options)| self.switch(method, &path, &options))
                    .map(|()| Some(succeeded(&VariantDict::new(None))))
            }
            "ConnectToEIS" => {
                match portal::arguments::<(ObjectPath, String, VariantDict)>(method, parameters)
                    .and_then(|(path, _, _)| self.session(&path))
                {
                    Ok(session) => {
                        let (answer, answered) = oneshot::channel();
                        session.connecting.borrow_mut().push_back(answer);
                        session.compositor.connect();
                        if let Some(wayland) = &self.wayland {
                            wayland.flush();
                        }
                        glib::spawn_future_local(async move {
                            match answered.await.ok().flatten() {
                                Some(fd) => clipboard::return_fd(invocation, fd),
                                None => invocation.return_gerror(glib::Error::new(
                                    gio::DBusError::Failed,
                                    "the compositor gave no connection to receive input on",
                                )),
                            }
                        });
                        return;
                    }
                    Err(error) => Err(error),
                }
            }
            _ => Err(portal::unknown_method(method)),
        };
        match answered {
            Ok(answer) => invocation.return_value(answer.as_ref()),
            Err(error) => invocation.return_gerror(error),
        }
    }

    fn session(&self, path: &str) -> Result<Rc<CaptureSession>, glib::Error> {
        self.sessions.borrow().get(path).cloned().ok_or_else(|| {
            glib::Error::new(
                gio::DBusError::AccessDenied,
                &format!("no input capture session at {path}"),
            )
        })
    }

    async fn create(
        &self,
        handle: &str,
        path: &str,
        app_id: &str,
        parent_window: &str,
        asked: u32,
    ) -> Result<Variant, glib::Error> {
        let none = VariantDict::new(None);
        let Some(wayland) = self.wayland.clone() else {
            return Ok(portal::response(Response::Other, &none));
        };
        if self.sessions.borrow().contains_key(path) {
            return Err(glib::Error::new(
                gio::DBusError::InvalidArgs,
                &format!("there is already a session at {path}"),
            ));
        }
        if asked == 0 || !question::can_ask() {
            return Ok(portal::response(Response::Other, &none));
        }
        let mut request = Request::export(&self.connection, handle)?;
        let granted = request.unless_closed(ask(app_id, parent_window)).await;
        if granted != Some(true) {
            return Ok(portal::response(Response::Cancelled, &none));
        }
        let (sink, mut heard) = Sink::channel();
        let Some(compositor) = wayland.capture_session(Capability::from_bits_truncate(asked), sink)
        else {
            return Ok(portal::response(Response::Other, &none));
        };
        let weak = self.weak.clone();
        let registration = session::export(&self.connection, path, move |path| {
            if let Some(captures) = weak.upgrade() {
                captures.sessions.borrow_mut().remove(path);
                if let Some(wayland) = &captures.wayland {
                    wayland.flush();
                }
            }
        })?;
        let (weak, followed) = (self.weak.clone(), path.to_owned());
        let listening = glib::spawn_future_local(async move {
            while let Some(event) = heard.next().await {
                let Some(captures) = weak.upgrade() else {
                    return;
                };
                captures.heard(&followed, event);
            }
        });
        self.sessions.borrow_mut().insert(
            path.to_owned(),
            Rc::new(CaptureSession {
                compositor,
                zone_set: Cell::new(1),
                refused: RefCell::default(),
                barriers_set: RefCell::default(),
                connecting: RefCell::default(),
                _registration: registration,
                listening,
            }),
        );
        let results = VariantDict::new(None);
        results.insert("capabilities", asked);
        Ok(succeeded(&results))
    }

    fn heard(&self, path: &str, event: meridian_input_capture_session_v1::Event) {
        use meridian_input_capture_session_v1::Event;
        let Ok(session) = self.session(path) else {
            return;
        };
        let emit = |signal: &str, options: &VariantDict| {
            let parameters = Variant::tuple_from_iter([
                ObjectPath::try_from(path)
                    .expect("a session's path")
                    .to_variant(),
                options.end(),
            ]);
            if let Err(error) =
                self.connection
                    .emit_signal(None, OBJECT_PATH, NAME, signal, Some(&parameters))
            {
                tracing::warn!("cannot say {signal}: {error}");
            }
        };
        match event {
            Event::BarrierRefused { barrier_id } => session.refused.borrow_mut().push(barrier_id),
            Event::BarriersDone => {
                if let Some(done) = session.barriers_set.take() {
                    let _ = done.send(());
                }
            }
            Event::Activated {
                activation_id,
                barrier_id,
                x,
                y,
            } => {
                let options = VariantDict::new(None);
                options.insert("activation_id", activation_id);
                options.insert("barrier_id", barrier_id);
                options.insert("cursor_position", (x, y));
                emit("Activated", &options);
            }
            Event::Deactivated {
                activation_id,
                x,
                y,
            } => {
                let options = VariantDict::new(None);
                options.insert("activation_id", activation_id);
                options.insert("cursor_position", (x, y));
                emit("Deactivated", &options);
            }
            Event::Disabled => {
                session.zone_set.set(session.zone_set.get().wrapping_add(1));
                let options = VariantDict::new(None);
                options.insert("zone_set", session.zone_set.get());
                emit("ZonesChanged", &options);
                emit("Disabled", &VariantDict::new(None));
            }
            Event::Connection { fd } => {
                if let Some(waiting) = session.connecting.borrow_mut().pop_front() {
                    let _ = waiting.send(Some(fd));
                }
            }
            Event::Failed => {
                if let Some(waiting) = session.connecting.borrow_mut().pop_front() {
                    let _ = waiting.send(None);
                }
            }
            _ => {}
        }
    }

    fn zones(&self, path: &str) -> Result<Variant, glib::Error> {
        let session = self.session(path)?;
        let zones: Vec<(u32, u32, i32, i32)> = self
            .wayland
            .as_ref()
            .map(|wayland| wayland.outputs())
            .unwrap_or_default()
            .iter()
            .map(|output| {
                let area = &output.area;
                (
                    area.width.unsigned_abs(),
                    area.height.unsigned_abs(),
                    area.x,
                    area.y,
                )
            })
            .collect();
        let results = VariantDict::new(None);
        results.insert("zones", zones);
        results.insert("zone_set", session.zone_set.get());
        Ok(succeeded(&results))
    }

    async fn set_barriers(
        &self,
        path: &str,
        barriers: &[VariantDict],
        zone_set: u32,
    ) -> Result<Variant, glib::Error> {
        let session = self.session(path)?;
        let mut failed: Vec<u32> = Vec::new();
        if zone_set == session.zone_set.get() {
            session.refused.borrow_mut().clear();
            for barrier in barriers {
                let id = number(barrier, "barrier_id");
                match barrier.lookup::<(i32, i32, i32, i32)>("position") {
                    Ok(Some((x1, y1, x2, y2))) if id != 0 => {
                        session.compositor.barrier(id, x1, y1, x2, y2);
                    }
                    _ => failed.push(id),
                }
            }
            let (done, set) = oneshot::channel();
            session.barriers_set.replace(Some(done));
            session.compositor.commit_barriers();
            if let Some(wayland) = &self.wayland {
                wayland.flush();
            }
            let _ = set.await;
            failed.extend(session.refused.take());
        } else {
            failed.extend(barriers.iter().map(|barrier| number(barrier, "barrier_id")));
        }
        let results = VariantDict::new(None);
        results.insert("failed_barriers", failed);
        Ok(succeeded(&results))
    }

    fn switch(&self, method: &str, path: &str, options: &VariantDict) -> Result<(), glib::Error> {
        let session = self.session(path)?;
        let compositor = &session.compositor;
        match method {
            "Enable" => compositor.enable(),
            "Disable" => compositor.disable(),
            _ => {
                let activation = number(options, "activation_id");
                match options
                    .lookup::<(f64, f64)>("cursor_position")
                    .ok()
                    .flatten()
                {
                    Some((x, y)) => compositor.release_at(activation, x, y),
                    None => compositor.release(activation),
                }
            }
        }
        if let Some(wayland) = &self.wayland {
            wayland.flush();
        }
        Ok(())
    }
}

fn number(options: &VariantDict, key: &str) -> u32 {
    options
        .lookup::<u32>(key)
        .ok()
        .flatten()
        .unwrap_or_default()
}

async fn ask(app_id: &str, parent_window: &str) -> bool {
    let back = gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup("org.meridian.keybindings", true))
        .filter(|schema| schema.has_key("restore-shortcuts"))
        .and_then(|_| {
            gio::Settings::new("org.meridian.keybindings")
                .strv("restore-shortcuts")
                .first()
                .map(|accelerator| accelerator::label(accelerator))
        })
        .filter(|back| !back.is_empty());
    let who = question::app_name(app_id);
    let mut body = gettext_f(
        "{app} wants to take the keyboard and mouse when the pointer reaches the edge of the screen, to control another device with them.",
        &[("app", &who)],
    );
    if let Some(back) = back {
        // Translators: the shortcut is written as it is pressed, like Super+Escape.
        let giving_back = gettext_f("{shortcut} gives them back.", &[("shortcut", &back)]);
        body.push(' ');
        body.push_str(&giving_back);
    }
    let text = Text {
        title: gettext("Input Capture"),
        subtitle: gettext("Allow taking the keyboard and mouse?"),
        body,
        deny_label: gettext("Don't Allow"),
        grant_label: gettext("Allow"),
        icon: "input-keyboard-symbolic".to_owned(),
        modal: true,
    };
    let mut question = Question::new(&text, Vec::new(), Extra::Nothing, parent_window);
    question.answer().await.granted
}
