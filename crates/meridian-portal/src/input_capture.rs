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
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::accelerator;
use zbus::zvariant::{ObjectPath, OwnedObjectPath};

use crate::{
    clipboard, options,
    portal::{self, Bus, Call, OBJECT_PATH, Properties, Refusal, Registration, Response, Return},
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
    bus: Bus,
    wayland: Option<Rc<Wayland>>,
    sessions: RefCell<HashMap<String, Rc<CaptureSession>>>,
    weak: Weak<Self>,
}

impl InputCapture {
    pub fn export(bus: &Bus, wayland: Option<&Rc<Wayland>>) -> Result<Self, Refusal> {
        let captures = Rc::new_cyclic(|weak| Captures {
            bus: bus.clone(),
            wayland: wayland.cloned(),
            sessions: RefCell::default(),
            weak: weak.clone(),
        });
        let answering = Rc::clone(&captures);
        let registration = bus.register(
            OBJECT_PATH,
            (NAME, INTERFACE),
            |property| match property {
                "SupportedCapabilities" => Some(portal::owned(SUPPORTED)),
                "version" => Some(portal::owned(VERSION)),
                _ => None,
            },
            move |call| answering.answer(call),
        )?;
        Ok(Self {
            _registration: registration,
            _captures: captures,
        })
    }
}

fn succeeded(
    results: impl IntoIterator<Item = (&'static str, zbus::zvariant::OwnedValue)>,
) -> Return {
    let results = results
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
    portal::response(Response::Success, results)
}

impl Captures {
    fn answer(&self, call: Call) {
        let Some(captures) = self.weak.upgrade() else {
            return;
        };
        let method = call.member();
        let answered = match method.as_str() {
            "CreateSession" => {
                type Arguments = (OwnedObjectPath, OwnedObjectPath, String, String, Properties);
                match call.args::<Arguments>() {
                    Ok((handle, path, app_id, parent_window, options)) => {
                        let asked = number(&options, "capabilities") & SUPPORTED;
                        glib::spawn_future_local(async move {
                            let answer = captures
                                .create(
                                    handle.as_str(),
                                    path.as_str(),
                                    &app_id,
                                    &parent_window,
                                    asked,
                                )
                                .await;
                            call.reply(answer);
                        });
                        return;
                    }
                    Err(refused) => Err(refused),
                }
            }
            "GetZones" => call
                .args::<(OwnedObjectPath, OwnedObjectPath, String, Properties)>()
                .and_then(|(_, path, _, _)| self.zones(path.as_str())),
            "SetPointerBarriers" => {
                type Arguments = (
                    OwnedObjectPath,
                    OwnedObjectPath,
                    String,
                    Properties,
                    Vec<Properties>,
                    u32,
                );
                match call.args::<Arguments>() {
                    Ok((_, path, _, _, barriers, zone_set)) => {
                        glib::spawn_future_local(async move {
                            let answer = captures
                                .set_barriers(path.as_str(), &barriers, zone_set)
                                .await;
                            call.reply(answer);
                        });
                        return;
                    }
                    Err(refused) => Err(refused),
                }
            }
            "Enable" | "Disable" | "Release" => call
                .args::<(OwnedObjectPath, String, Properties)>()
                .and_then(|(path, _, options)| self.switch(&method, path.as_str(), &options))
                .map(|()| succeeded([])),
            "ConnectToEIS" => {
                match call
                    .args::<(OwnedObjectPath, String, Properties)>()
                    .and_then(|(path, _, _)| self.session(path.as_str()))
                {
                    Ok(session) => {
                        let (answer, answered) = oneshot::channel();
                        session.connecting.borrow_mut().push_back(answer);
                        session.compositor.connect();
                        if let Some(wayland) = &self.wayland {
                            wayland.flush();
                        }
                        glib::spawn_future_local(async move {
                            let answer = answered
                                .await
                                .ok()
                                .flatten()
                                .map(clipboard::fd_answer)
                                .ok_or_else(|| {
                                    portal::failed(
                                        "the compositor gave no connection to receive input on",
                                    )
                                });
                            call.reply(answer);
                        });
                        return;
                    }
                    Err(refused) => Err(refused),
                }
            }
            _ => Err(portal::unknown_method(&method)),
        };
        call.reply(answered);
    }

    fn session(&self, path: &str) -> Result<Rc<CaptureSession>, Refusal> {
        self.sessions
            .borrow()
            .get(path)
            .cloned()
            .ok_or_else(|| portal::denied(format!("no input capture session at {path}")))
    }

    async fn create(
        &self,
        handle: &str,
        path: &str,
        app_id: &str,
        parent_window: &str,
        asked: u32,
    ) -> Result<Return, Refusal> {
        let none = || portal::Results::new();
        let Some(wayland) = self.wayland.clone() else {
            return Ok(portal::response(Response::Other, none()));
        };
        if self.sessions.borrow().contains_key(path) {
            return Err(portal::invalid(format!(
                "there is already a session at {path}"
            )));
        }
        if asked == 0 || !question::can_ask() {
            return Ok(portal::response(Response::Other, none()));
        }
        let mut request = Request::export(&self.bus, handle)?;
        let granted = request.unless_closed(ask(app_id, parent_window)).await;
        if granted != Some(true) {
            return Ok(portal::response(Response::Cancelled, none()));
        }
        let (sink, mut heard) = Sink::channel();
        let Some(compositor) = wayland.capture_session(Capability::from_bits_truncate(asked), sink)
        else {
            return Ok(portal::response(Response::Other, none()));
        };
        let weak = self.weak.clone();
        let registration = session::export(&self.bus, path, move |path| {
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
        Ok(succeeded([("capabilities", portal::owned(asked))]))
    }

    fn heard(&self, path: &str, event: meridian_input_capture_session_v1::Event) {
        use meridian_input_capture_session_v1::Event;
        let Ok(session) = self.session(path) else {
            return;
        };
        let emit = |signal: &str, options: &[(&str, zbus::zvariant::OwnedValue)]| {
            let options: Properties = options
                .iter()
                .map(|(key, value)| ((*key).to_owned(), value.clone()))
                .collect();
            let session = ObjectPath::try_from(path).expect("a session's path");
            self.bus
                .emit(OBJECT_PATH, NAME, signal, &(session, options));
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
                emit(
                    "Activated",
                    &[
                        ("activation_id", portal::owned(activation_id)),
                        ("barrier_id", portal::owned(barrier_id)),
                        ("cursor_position", portal::owned((x, y))),
                    ],
                );
            }
            Event::Deactivated {
                activation_id,
                x,
                y,
            } => {
                emit(
                    "Deactivated",
                    &[
                        ("activation_id", portal::owned(activation_id)),
                        ("cursor_position", portal::owned((x, y))),
                    ],
                );
            }
            Event::Disabled => {
                session.zone_set.set(session.zone_set.get().wrapping_add(1));
                emit(
                    "ZonesChanged",
                    &[("zone_set", portal::owned(session.zone_set.get()))],
                );
                emit("Disabled", &[]);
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

    fn zones(&self, path: &str) -> Result<Return, Refusal> {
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
        Ok(succeeded([
            ("zones", portal::owned(zones)),
            ("zone_set", portal::owned(session.zone_set.get())),
        ]))
    }

    async fn set_barriers(
        &self,
        path: &str,
        barriers: &[Properties],
        zone_set: u32,
    ) -> Result<Return, Refusal> {
        let session = self.session(path)?;
        let mut failed: Vec<u32> = Vec::new();
        if zone_set == session.zone_set.get() {
            session.refused.borrow_mut().clear();
            for barrier in barriers {
                let id = number(barrier, "barrier_id");
                match options::option::<(i32, i32, i32, i32)>(barrier, "position") {
                    Some((x1, y1, x2, y2)) if id != 0 => {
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
        Ok(succeeded([("failed_barriers", portal::owned(failed))]))
    }

    fn switch(&self, method: &str, path: &str, options: &Properties) -> Result<(), Refusal> {
        let session = self.session(path)?;
        let compositor = &session.compositor;
        match method {
            "Enable" => compositor.enable(),
            "Disable" => compositor.disable(),
            _ => {
                let activation = number(options, "activation_id");
                match options::option::<(f64, f64)>(options, "cursor_position") {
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

fn number(options: &Properties, key: &str) -> u32 {
    options::option(options, key).unwrap_or_default()
}

async fn ask(app_id: &str, parent_window: &str) -> bool {
    let back = (meridian_config::Store::desktop())
        .get::<meridian_config::groups::Shortcuts>()
        .of("restore-shortcuts")
        .first()
        .map(|accelerator| accelerator::label(accelerator))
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
