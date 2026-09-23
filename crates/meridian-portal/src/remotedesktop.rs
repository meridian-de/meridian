//! org.freedesktop.impl.portal.RemoteDesktop: keyboard, pointer and touch
//! control for an app the user allowed it, through the compositor's input
//! emulation. The sessions are the screen cast's, which may cast on them
//! too.

use std::rc::Rc;

use gio::{DBusConnection, DBusMethodInvocation};
use glib::{Variant, VariantDict, prelude::*, variant::ObjectPath};

use crate::{
    clipboard, options,
    portal::{self, OBJECT_PATH, Registration},
    remote_input::Notify,
    screencast::{self, Recorder, Start},
    session::{DEVICE_KEYBOARD, DEVICE_POINTER, DEVICE_TOUCHSCREEN, DEVICES_ALL, Started},
};

const NAME: &str = "org.freedesktop.impl.portal.RemoteDesktop";
const INTERFACE: &str = r#"<node>
  <interface name="org.freedesktop.impl.portal.RemoteDesktop">
    <method name="CreateSession">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="SelectDevices">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="Start">
      <arg type="o" name="handle" direction="in"/>
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="s" name="parent_window" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="response" direction="out"/>
      <arg type="a{sv}" name="results" direction="out"/>
    </method>
    <method name="NotifyPointerMotion">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="d" name="dx" direction="in"/>
      <arg type="d" name="dy" direction="in"/>
    </method>
    <method name="NotifyPointerMotionAbsolute">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="stream" direction="in"/>
      <arg type="d" name="x" direction="in"/>
      <arg type="d" name="y" direction="in"/>
    </method>
    <method name="NotifyPointerButton">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="i" name="button" direction="in"/>
      <arg type="u" name="state" direction="in"/>
    </method>
    <method name="NotifyPointerAxis">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="d" name="dx" direction="in"/>
      <arg type="d" name="dy" direction="in"/>
    </method>
    <method name="NotifyPointerAxisDiscrete">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="axis" direction="in"/>
      <arg type="i" name="steps" direction="in"/>
    </method>
    <method name="NotifyKeyboardKeycode">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="i" name="keycode" direction="in"/>
      <arg type="u" name="state" direction="in"/>
    </method>
    <method name="NotifyKeyboardKeysym">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="i" name="keysym" direction="in"/>
      <arg type="u" name="state" direction="in"/>
    </method>
    <method name="NotifyTouchDown">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="stream" direction="in"/>
      <arg type="u" name="slot" direction="in"/>
      <arg type="d" name="x" direction="in"/>
      <arg type="d" name="y" direction="in"/>
    </method>
    <method name="NotifyTouchMotion">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="stream" direction="in"/>
      <arg type="u" name="slot" direction="in"/>
      <arg type="d" name="x" direction="in"/>
      <arg type="d" name="y" direction="in"/>
    </method>
    <method name="NotifyTouchUp">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="u" name="slot" direction="in"/>
    </method>
    <method name="ConnectToEIS">
      <arg type="o" name="session_handle" direction="in"/>
      <arg type="s" name="app_id" direction="in"/>
      <arg type="a{sv}" name="options" direction="in"/>
      <arg type="h" name="fd" direction="out"/>
    </method>
    <property name="AvailableDeviceTypes" type="u" access="read"/>
    <property name="version" type="u" access="read"/>
  </interface>
</node>"#;
const VERSION: u32 = 2;
const AXIS_VERTICAL: u32 = 0;

pub struct RemoteDesktop {
    _registration: Registration,
}

impl RemoteDesktop {
    pub fn export(
        connection: &DBusConnection,
        recorder: &Rc<Recorder>,
    ) -> Result<Self, glib::Error> {
        let recorder = Rc::clone(recorder);
        let id = connection
            .register_object(OBJECT_PATH, &portal::interface(INTERFACE, NAME))
            .method_call(move |connection, _, _, _, method, parameters, invocation| {
                answer(&recorder, &connection, method, &parameters, invocation);
            })
            .property(|_, _, _, _, property| match property {
                "AvailableDeviceTypes" => DEVICES_ALL.to_variant(),
                _ => VERSION.to_variant(),
            })
            .build()?;
        Ok(Self {
            _registration: Registration::new(connection, id),
        })
    }
}

fn answer(
    recorder: &Rc<Recorder>,
    connection: &DBusConnection,
    method: &str,
    parameters: &Variant,
    invocation: DBusMethodInvocation,
) {
    let answered = match method {
        "CreateSession" => {
            portal::arguments::<(ObjectPath, ObjectPath, String, VariantDict)>(method, parameters)
                .and_then(|(_, session, _, _)| recorder.sessions.create(&session, true))
                .map(|()| Some(screencast::succeeded()))
        }
        "SelectDevices" => {
            portal::arguments::<(ObjectPath, ObjectPath, String, VariantDict)>(method, parameters)
                .and_then(|(_, session, _, options)| recorder.select_devices(&session, &options))
                .map(|()| Some(screencast::succeeded()))
        }
        "Start" => {
            match portal::arguments::<(ObjectPath, ObjectPath, String, String, VariantDict)>(
                method, parameters,
            ) {
                Ok((handle, session, app_id, parent_window, _)) => {
                    let (recorder, connection) = (Rc::clone(recorder), connection.clone());
                    glib::spawn_future_local(async move {
                        let start = Start {
                            handle,
                            session,
                            app_id,
                            parent_window,
                        };
                        match recorder.start(&connection, start).await {
                            Ok(answer) => invocation.return_value(answer.as_ref()),
                            Err(error) => invocation.return_gerror(error),
                        }
                    });
                    return;
                }
                Err(error) => Err(error),
            }
        }
        "ConnectToEIS" => {
            match portal::arguments::<(ObjectPath, String, VariantDict)>(method, parameters)
                .and_then(|(session, _, _)| connect_to_eis(recorder, &session))
            {
                Ok(connecting) => {
                    glib::spawn_future_local(async move {
                        match connecting.await {
                            Some(fd) => clipboard::return_fd(invocation, fd),
                            None => invocation.return_gerror(glib::Error::new(
                                gio::DBusError::Failed,
                                "the compositor gave no connection to emulate input with",
                            )),
                        }
                    });
                    return;
                }
                Err(error) => Err(error),
            }
        }
        _ => notify(recorder, method, parameters).map(|()| None),
    };
    match answered {
        Ok(answer) => invocation.return_value(answer.as_ref()),
        Err(error) => invocation.return_gerror(error),
    }
}

fn not_started(path: &str) -> glib::Error {
    glib::Error::new(
        gio::DBusError::AccessDenied,
        &format!("no started remote desktop session at {path}"),
    )
}

fn connect_to_eis(
    recorder: &Recorder,
    path: &str,
) -> Result<impl Future<Output = Option<std::os::fd::OwnedFd>> + use<>, glib::Error> {
    let session = recorder
        .sessions
        .find(path)
        .ok_or_else(|| not_started(path))?;
    let mut started = session.started.borrow_mut();
    let started = started.as_mut().ok_or_else(|| not_started(path))?;
    let input = started.input.as_ref().ok_or_else(|| not_started(path))?;
    started.eis = true;
    Ok(input.connect())
}

fn notify(recorder: &Recorder, method: &str, parameters: &Variant) -> Result<(), glib::Error> {
    let path = portal::first_path(parameters);
    let session = recorder
        .sessions
        .find(&path)
        .ok_or_else(|| not_started(&path))?;
    let started = session.started.borrow();
    let started = started.as_ref().ok_or_else(|| not_started(&path))?;
    let input = started.input.as_ref().ok_or_else(|| not_started(&path))?;
    if started.eis {
        return Err(glib::Error::new(
            gio::DBusError::AccessDenied,
            &format!("the session at {path} sends its input over EIS"),
        ));
    }
    let (needs, notify) = parse_notify(started, method, parameters)?;
    if started.devices & needs == 0 {
        return Err(glib::Error::new(
            gio::DBusError::AccessDenied,
            &format!("the session at {path} was not granted what {method} needs"),
        ));
    }
    input.notify(notify);
    Ok(())
}

fn parse_notify(
    started: &Started,
    method: &str,
    parameters: &Variant,
) -> Result<(u32, Notify), glib::Error> {
    type Pair = (ObjectPath, VariantDict, f64, f64);
    type Pressed = (ObjectPath, VariantDict, i32, u32);
    type Touch = (ObjectPath, VariantDict, u32, u32, f64, f64);
    let key = |code: i32| {
        u32::try_from(code).map_err(|_| {
            glib::Error::new(
                gio::DBusError::InvalidArgs,
                &format!("no key or button {code}"),
            )
        })
    };
    Ok(match method {
        "NotifyPointerMotion" => {
            let (_, _, dx, dy) = portal::arguments::<Pair>(method, parameters)?;
            (DEVICE_POINTER, Notify::Motion { dx, dy })
        }
        "NotifyPointerMotionAbsolute" => {
            let (_, _, stream, x, y) =
                portal::arguments::<(ObjectPath, VariantDict, u32, f64, f64)>(method, parameters)?;
            let mapping = started.mapping(stream);
            (DEVICE_POINTER, Notify::MotionAbsolute { mapping, x, y })
        }
        "NotifyPointerButton" => {
            let (_, _, button, state) = portal::arguments::<Pressed>(method, parameters)?;
            let button = key(button)?;
            (
                DEVICE_POINTER,
                Notify::Button {
                    button,
                    pressed: state != 0,
                },
            )
        }
        "NotifyPointerAxis" => {
            let (_, options, dx, dy) = portal::arguments::<Pair>(method, parameters)?;
            let finish = options::flag(&options, "finish", false);
            (DEVICE_POINTER, Notify::Axis { dx, dy, finish })
        }
        "NotifyPointerAxisDiscrete" => {
            let (_, _, axis, steps) =
                portal::arguments::<(ObjectPath, VariantDict, u32, i32)>(method, parameters)?;
            let vertical = axis == AXIS_VERTICAL;
            (DEVICE_POINTER, Notify::AxisDiscrete { vertical, steps })
        }
        "NotifyKeyboardKeycode" => {
            let (_, _, code, state) = portal::arguments::<Pressed>(method, parameters)?;
            let code = key(code)?;
            (
                DEVICE_KEYBOARD,
                Notify::Key {
                    code,
                    pressed: state != 0,
                },
            )
        }
        "NotifyKeyboardKeysym" => {
            let (_, _, keysym, state) = portal::arguments::<Pressed>(method, parameters)?;
            let keysym = keysym.cast_unsigned();
            (
                DEVICE_KEYBOARD,
                Notify::Keysym {
                    keysym,
                    pressed: state != 0,
                },
            )
        }
        "NotifyTouchDown" => {
            let (_, _, stream, slot, x, y) = portal::arguments::<Touch>(method, parameters)?;
            let mapping = started.mapping(stream);
            (
                DEVICE_TOUCHSCREEN,
                Notify::TouchDown {
                    mapping,
                    slot,
                    x,
                    y,
                },
            )
        }
        "NotifyTouchMotion" => {
            let (_, _, stream, slot, x, y) = portal::arguments::<Touch>(method, parameters)?;
            let mapping = started.mapping(stream);
            (
                DEVICE_TOUCHSCREEN,
                Notify::TouchMotion {
                    mapping,
                    slot,
                    x,
                    y,
                },
            )
        }
        "NotifyTouchUp" => {
            let (_, _, slot) =
                portal::arguments::<(ObjectPath, VariantDict, u32)>(method, parameters)?;
            (DEVICE_TOUCHSCREEN, Notify::TouchUp { slot })
        }
        _ => return Err(portal::unknown_method(method)),
    })
}
