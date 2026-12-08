//! org.freedesktop.impl.portal.RemoteDesktop: keyboard, pointer and touch
//! control for an app the user allowed it, through the compositor's input
//! emulation. The sessions are the screen cast's, which may cast on them
//! too.

use std::rc::Rc;

use zbus::zvariant::OwnedObjectPath;

use crate::{
    clipboard, options,
    portal::{self, Bus, Call, OBJECT_PATH, Properties, Refusal, Registration, Return},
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
    pub fn export(bus: &Bus, recorder: &Rc<Recorder>) -> Result<Self, Refusal> {
        let recorder = Rc::clone(recorder);
        let registration = bus.register(
            OBJECT_PATH,
            (NAME, INTERFACE),
            |property| match property {
                "AvailableDeviceTypes" => Some(portal::owned(DEVICES_ALL)),
                "version" => Some(portal::owned(VERSION)),
                _ => None,
            },
            move |call| answer(&recorder, call),
        )?;
        Ok(Self {
            _registration: registration,
        })
    }
}

fn answer(recorder: &Rc<Recorder>, call: Call) {
    let method = call.member();
    let answered = match method.as_str() {
        "CreateSession" => call
            .args::<(OwnedObjectPath, OwnedObjectPath, String, Properties)>()
            .and_then(|(_, session, _, _)| recorder.sessions.create(&session, true, call.sender()))
            .map(|()| screencast::succeeded()),
        "SelectDevices" => call
            .args::<(OwnedObjectPath, OwnedObjectPath, String, Properties)>()
            .and_then(|(_, session, _, options)| recorder.select_devices(&session, &options))
            .map(|()| screencast::succeeded()),
        "Start" => {
            match call.args::<(OwnedObjectPath, OwnedObjectPath, String, String, Properties)>() {
                Ok((handle, session, app_id, parent_window, _)) => {
                    let recorder = Rc::clone(recorder);
                    meridian_loop::spawn(async move {
                        let start = Start {
                            handle,
                            session,
                            app_id,
                            parent_window,
                        };
                        let answer = recorder.start(call.bus(), start).await;
                        call.reply(answer);
                    });
                    return;
                }
                Err(refused) => Err(refused),
            }
        }
        "ConnectToEIS" => {
            match call
                .args::<(OwnedObjectPath, String, Properties)>()
                .and_then(|(session, _, _)| connect_to_eis(recorder, &session))
            {
                Ok(connecting) => {
                    meridian_loop::spawn(async move {
                        let answer = connecting.await.map(clipboard::fd_answer).ok_or_else(|| {
                            portal::failed(
                                "the compositor gave no connection to emulate input with",
                            )
                        });
                        call.reply(answer);
                    });
                    return;
                }
                Err(refused) => Err(refused),
            }
        }
        _ => notify(recorder, &call).map(|()| Return::empty()),
    };
    call.reply(answered);
}

fn not_started(path: &str) -> Refusal {
    portal::denied(format!("no started remote desktop session at {path}"))
}

fn connect_to_eis(
    recorder: &Recorder,
    path: &str,
) -> Result<impl Future<Output = Option<std::os::fd::OwnedFd>> + use<>, Refusal> {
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

fn notify(recorder: &Recorder, call: &Call) -> Result<(), Refusal> {
    let (method, path) = (call.member(), call.first_path());
    let session = recorder
        .sessions
        .find(&path)
        .ok_or_else(|| not_started(&path))?;
    let started = session.started.borrow();
    let started = started.as_ref().ok_or_else(|| not_started(&path))?;
    let input = started.input.as_ref().ok_or_else(|| not_started(&path))?;
    if started.eis {
        return Err(portal::denied(format!(
            "the session at {path} sends its input over EIS"
        )));
    }
    let (needs, notify) = parse_notify(started, call)?;
    if started.devices & needs == 0 {
        return Err(portal::denied(format!(
            "the session at {path} was not granted what {method} needs"
        )));
    }
    input.notify(notify);
    Ok(())
}

fn parse_notify(started: &Started, call: &Call) -> Result<(u32, Notify), Refusal> {
    type Pair = (OwnedObjectPath, Properties, f64, f64);
    type Pressed = (OwnedObjectPath, Properties, i32, u32);
    type Touch = (OwnedObjectPath, Properties, u32, u32, f64, f64);
    let key = |code: i32| {
        u32::try_from(code).map_err(|_| portal::invalid(format!("no key or button {code}")))
    };
    let method = call.member();
    Ok(match method.as_str() {
        "NotifyPointerMotion" => {
            let (_, _, dx, dy) = call.args::<Pair>()?;
            (DEVICE_POINTER, Notify::Motion { dx, dy })
        }
        "NotifyPointerMotionAbsolute" => {
            let (_, _, stream, x, y) =
                call.args::<(OwnedObjectPath, Properties, u32, f64, f64)>()?;
            let mapping = started.mapping(stream);
            (DEVICE_POINTER, Notify::MotionAbsolute { mapping, x, y })
        }
        "NotifyPointerButton" => {
            let (_, _, button, state) = call.args::<Pressed>()?;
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
            let (_, options, dx, dy) = call.args::<Pair>()?;
            let finish = options::flag(&options, "finish", false);
            (DEVICE_POINTER, Notify::Axis { dx, dy, finish })
        }
        "NotifyPointerAxisDiscrete" => {
            let (_, _, axis, steps) = call.args::<(OwnedObjectPath, Properties, u32, i32)>()?;
            let vertical = axis == AXIS_VERTICAL;
            (DEVICE_POINTER, Notify::AxisDiscrete { vertical, steps })
        }
        "NotifyKeyboardKeycode" => {
            let (_, _, code, state) = call.args::<Pressed>()?;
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
            let (_, _, keysym, state) = call.args::<Pressed>()?;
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
            let (_, _, stream, slot, x, y) = call.args::<Touch>()?;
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
            let (_, _, stream, slot, x, y) = call.args::<Touch>()?;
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
            let (_, _, slot) = call.args::<(OwnedObjectPath, Properties, u32)>()?;
            (DEVICE_TOUCHSCREEN, Notify::TouchUp { slot })
        }
        _ => return Err(portal::unknown_method(&method)),
    })
}
