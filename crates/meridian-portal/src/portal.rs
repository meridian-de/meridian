//! The object xdg-desktop-portal looks for, and what every interface on it
//! shares.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

use futures_util::StreamExt;
use meridian_loop::bus::{self, Outbox, error};
pub use meridian_loop::bus::{Properties, Refusal, Return};
use serde::Serialize;
use zbus::{
    Connection, Message, MessageStream,
    zvariant::{DynamicType, OwnedValue, Value},
};

use crate::{
    access::Access,
    clipboard::Clipboard,
    global_shortcuts::GlobalShortcuts,
    inhibit::Inhibit,
    input_capture::InputCapture,
    remotedesktop::RemoteDesktop,
    screencast::{Recorder, ScreenCast},
    screenshot::Screenshot,
    secret::Secret,
    session::Sessions,
    settings::Settings,
    sharing::Sharing,
    wallpaper::Wallpaper,
    wayland::Wayland,
};

pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.meridian";
/// The frontend expects every interface a backend implements on this path.
pub const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";

/// What a call that asked the user answers with, as the Request interface
/// numbers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Response {
    Success = 0,
    Cancelled = 1,
    Other = 2,
}

/// What a call that asked the user gives back beside its response.
pub type Results = HashMap<String, OwnedValue>;

/// The answer of a call that returns `(ua{sv})`.
pub fn response(response: Response, results: Results) -> Return {
    Return::with((response as u32, results))
}

/// `value` as kept in [`Results`].
pub fn owned<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
    bus::owned(value)
}

pub fn denied(why: impl Into<String>) -> Refusal {
    (error::ACCESS_DENIED, why.into())
}

pub fn invalid(why: impl Into<String>) -> Refusal {
    (error::INVALID_ARGS, why.into())
}

pub fn failed(why: impl Into<String>) -> Refusal {
    (error::FAILED, why.into())
}

pub fn unknown_method(method: &str) -> Refusal {
    (error::UNKNOWN_METHOD, format!("no method {method}"))
}

/// A method call to one of the portal's objects, answered now or later.
pub struct Call {
    message: Message,
    bus: Bus,
}

impl Call {
    pub fn member(&self) -> String {
        self.message
            .header()
            .member()
            .map(|member| member.as_str().to_owned())
            .unwrap_or_default()
    }

    /// The object path called.
    pub fn path(&self) -> String {
        self.message
            .header()
            .path()
            .map(|path| path.as_str().to_owned())
            .unwrap_or_default()
    }

    /// The object path the call starts with, which is the session it is
    /// about for those that take one.
    pub fn first_path(&self) -> String {
        let body = self.message.body();
        let Ok(arguments) = body.deserialize::<zbus::zvariant::Structure<'_>>() else {
            return String::new();
        };
        match arguments.fields().first() {
            Some(Value::ObjectPath(path)) => path.to_string(),
            _ => String::new(),
        }
    }

    /// Its arguments as `T`, as `method` takes them.
    pub fn args<T: serde::de::DeserializeOwned + zbus::zvariant::Type>(
        &self,
    ) -> Result<T, Refusal> {
        bus::args(&self.message)
    }

    pub fn reply(self, answer: Result<Return, Refusal>) {
        self.bus.0.outbox.reply(&self.message, answer);
    }

    pub fn bus(&self) -> &Bus {
        &self.bus
    }

    pub fn sender(&self) -> Option<String> {
        self.message
            .header()
            .sender()
            .map(|name| name.as_str().to_owned())
    }
}

type Handler = Rc<dyn Fn(Call)>;
type Property = Rc<dyn Fn(&str) -> Option<OwnedValue>>;

struct Object {
    id: u64,
    path: String,
    name: &'static str,
    introspection: &'static str,
    handler: Handler,
    property: Property,
}

struct Shared {
    connection: Connection,
    outbox: Outbox,
    objects: RefCell<Vec<Object>>,
    made: Cell<u64>,
}

/// The portal's connection: the objects on it, the calls to them read in
/// one task, and the signals they send, in order.
#[derive(Clone)]
pub struct Bus(Rc<Shared>);

impl Bus {
    /// A session bus connection of its own, and the task answering its
    /// calls, which runs until the bus is dropped.
    pub async fn connect() -> zbus::Result<(Self, impl std::future::Future<Output = ()>)> {
        let connection = zbus::connection::Builder::session()?.build().await?;
        // Read from now on, so that no call made once the name is taken is
        // missed.
        let calls = MessageStream::from(&connection);
        let (outbox, sending) = Outbox::sending(&connection);
        meridian_loop::spawn(sending);
        let bus = Self(Rc::new(Shared {
            connection,
            outbox,
            objects: RefCell::default(),
            made: Cell::new(0),
        }));
        let weak = Rc::downgrade(&bus.0);
        Ok((bus, answer(weak, calls)))
    }

    pub fn connection(&self) -> &Connection {
        &self.0.connection
    }

    /// Puts the interface `name`, described in `introspection`, up at
    /// `path` until the registration is dropped; `handler` answers its
    /// calls, and `property` its properties.
    pub fn register(
        &self,
        path: &str,
        (name, introspection): (&'static str, &'static str),
        property: impl Fn(&str) -> Option<OwnedValue> + 'static,
        handler: impl Fn(Call) + 'static,
    ) -> Result<Registration, Refusal> {
        let mut objects = self.0.objects.borrow_mut();
        if objects
            .iter()
            .any(|object| object.path == path && object.name == name)
        {
            return Err(invalid(format!("{name} is already at {path}")));
        }
        let id = self.0.made.get() + 1;
        self.0.made.set(id);
        objects.push(Object {
            id,
            path: path.to_owned(),
            name,
            introspection,
            handler: Rc::new(handler),
            property: Rc::new(property),
        });
        Ok(Registration {
            bus: Rc::downgrade(&self.0),
            id,
        })
    }

    pub fn emit(
        &self,
        path: &str,
        interface: &str,
        member: &str,
        body: &(impl Serialize + DynamicType),
    ) {
        self.0.outbox.signal(path, interface, member, body);
    }
}

/// An object put up on the bus until dropped.
pub struct Registration {
    bus: Weak<Shared>,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(bus) = self.bus.upgrade() {
            bus.objects
                .borrow_mut()
                .retain(|object| object.id != self.id);
        }
    }
}

async fn answer(bus: Weak<Shared>, mut calls: MessageStream) {
    while let Some(call) = calls.next().await {
        let Some(shared) = bus.upgrade() else {
            return;
        };
        let Ok(call) = call else {
            continue;
        };
        if call.message_type() != zbus::message::Type::MethodCall {
            continue;
        }
        let bus = Bus(shared);
        if let Some(answer) = standard(&bus, &call) {
            bus.0.outbox.reply(&call, answer);
            continue;
        }
        let header = call.header();
        let (path, member) = (
            header.path().map_or("", |path| path.as_str()).to_owned(),
            header
                .member()
                .map_or("", |member| member.as_str())
                .to_owned(),
        );
        let interface = header.interface().map(|name| name.as_str().to_owned());
        drop(header);
        let found = {
            let objects = bus.0.objects.borrow();
            let at: Vec<&Object> = objects
                .iter()
                .filter(|object| object.path == path)
                .collect();
            if at.is_empty() {
                Err((error::UNKNOWN_OBJECT, format!("no object {path}")))
            } else {
                let object = match &interface {
                    Some(interface) => at.iter().find(|object| object.name == interface),
                    None => at.iter().find(|object| {
                        bus::has_method(object.introspection, object.name, &member).is_ok()
                    }),
                };
                match object {
                    Some(object) => bus::has_method(object.introspection, object.name, &member)
                        .map(|()| Rc::clone(&object.handler)),
                    None => Err((
                        error::UNKNOWN_INTERFACE,
                        format!("no interface {} at {path}", interface.unwrap_or_default()),
                    )),
                }
            }
        };
        match found {
            Ok(handler) => handler(Call { message: call, bus }),
            Err(refused) => bus.0.outbox.reply(&call, Err(refused)),
        }
    }
}

fn standard(bus: &Bus, call: &Message) -> Option<Result<Return, Refusal>> {
    let header = call.header();
    let path = header.path()?.as_str();
    let member = header.member()?.as_str();
    let objects = bus.0.objects.borrow();
    match header.interface()?.as_str() {
        bus::PEER => Some(bus::peer(member)),
        bus::INTROSPECTABLE if member == "Introspect" => {
            let mut xml = String::from("<node>");
            for object in objects.iter().filter(|object| object.path == path) {
                let start = format!("<interface name=\"{}\">", object.name);
                if let Some((_, rest)) = object.introspection.split_once(&start)
                    && let Some((described, _)) = rest.split_once("</interface>")
                {
                    xml.push_str(&start);
                    xml.push_str(described);
                    xml.push_str("</interface>");
                }
            }
            let prefix = if path == "/" {
                "/".to_owned()
            } else {
                format!("{path}/")
            };
            let mut children: Vec<&str> = objects
                .iter()
                .filter_map(|object| object.path.strip_prefix(&prefix)?.split('/').next())
                .collect();
            children.sort_unstable();
            children.dedup();
            for child in children {
                xml.push_str("<node name=\"");
                xml.push_str(child);
                xml.push_str("\"/>");
            }
            xml.push_str("</node>");
            Some(Ok(Return::with((xml,))))
        }
        bus::PROPERTIES => {
            let (interface, name) = match member {
                "Get" => bus::args::<(String, String)>(call).ok()?,
                "GetAll" => (bus::args::<(String,)>(call).ok()?.0, String::new()),
                _ => return Some(Err(denied("the portal's properties are read only"))),
            };
            let Some(object) = objects
                .iter()
                .find(|object| object.path == path && object.name == interface)
            else {
                return Some(Err((
                    error::UNKNOWN_INTERFACE,
                    format!("no interface {interface} at {path}"),
                )));
            };
            if member == "Get" {
                return Some(
                    (object.property)(&name)
                        .map(|value| Return::with((value,)))
                        .ok_or((error::UNKNOWN_PROPERTY, format!("no property {name}"))),
                );
            }
            let all: Properties = property_names(object.introspection, object.name)
                .into_iter()
                .filter_map(|name| Some((name.clone(), (object.property)(&name)?)))
                .collect();
            Some(Ok(Return::with((all,))))
        }
        _ => None,
    }
}

fn property_names(introspection: &str, name: &str) -> Vec<String> {
    let start = format!("<interface name=\"{name}\">");
    let Some((_, rest)) = introspection.split_once(&start) else {
        return Vec::new();
    };
    let described = rest
        .split_once("</interface>")
        .map_or(rest, |(described, _)| described);
    described
        .split("<property name=\"")
        .skip(1)
        .filter_map(|after| after.split_once('"').map(|(name, _)| name.to_owned()))
        .collect()
}

/// No properties, for an interface without any.
pub fn no_properties(_: &str) -> Option<OwnedValue> {
    None
}

/// The one property `version`, at `version`.
pub fn version(version: u32) -> impl Fn(&str) -> Option<OwnedValue> {
    move |name| (name == "version").then(|| owned(version))
}

/// The interfaces of the backend, each registered on the bus for as long
/// as it is held.
pub struct Portal {
    _settings: Settings,
    _access: Access,
    _screenshot: Screenshot,
    _screen_cast: ScreenCast,
    _remote_desktop: RemoteDesktop,
    _clipboard: Clipboard,
    _global_shortcuts: GlobalShortcuts,
    _inhibit: Inhibit,
    _input_capture: InputCapture,
    _secret: Secret,
    _sharing: Sharing,
    _wallpaper: Wallpaper,
}

impl Portal {
    /// Puts the interfaces up; those that need the compositor refuse every
    /// call without `wayland`, and the screenshot without `display`.
    pub fn export(
        bus: &Bus,
        wayland: Option<&Rc<Wayland>>,
        display: Option<&meridian_toolkit::Display>,
    ) -> Result<Self, Refusal> {
        let sessions = Sessions::new(bus);
        let recorder = Recorder::new(Rc::clone(&sessions), wayland.cloned());
        Ok(Self {
            _settings: Settings::export(bus)?,
            _access: Access::export(bus)?,
            _screenshot: Screenshot::export(bus, display)?,
            _screen_cast: ScreenCast::export(bus, &recorder)?,
            _remote_desktop: RemoteDesktop::export(bus, &recorder)?,
            _clipboard: Clipboard::export(bus, &sessions)?,
            _global_shortcuts: GlobalShortcuts::export(bus, wayland)?,
            _inhibit: Inhibit::export(bus, wayland)?,
            _input_capture: InputCapture::export(bus, wayland)?,
            _secret: Secret::export(bus)?,
            _sharing: Sharing::export(bus, &sessions)?,
            _wallpaper: Wallpaper::export(bus)?,
        })
    }
}
