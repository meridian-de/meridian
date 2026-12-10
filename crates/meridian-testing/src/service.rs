use std::{
    collections::HashMap,
    fmt::Write as _,
    sync::{Arc, Mutex, PoisonError},
    thread,
};

use meridian_loop::bus::{INTROSPECTABLE, PEER, PROPERTIES, error};
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    blocking::{Connection, MessageIterator, connection},
    message::{self, Message},
    zvariant::{DynamicType, OwnedValue, Type, Value},
};

/// Converts `value` into an [`OwnedValue`] for properties and variant arguments.
pub fn value<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
    meridian_loop::bus::owned(value)
}

fn clone_value(value: &OwnedValue) -> OwnedValue {
    value.try_clone().expect("property value has no fd")
}

/// A method call a [`Service`] heard.
#[derive(Debug, Clone)]
pub struct Call {
    pub sender: Option<String>,
    pub path: String,
    pub method: String,
    message: Message,
}

impl Call {
    /// The underlying D-Bus message, including any attached file descriptors.
    pub fn message(&self) -> &Message {
        &self.message
    }

    /// Deserializes the call's body as `T`.
    ///
    /// # Errors
    /// Returns a `zbus` error if the body does not match `T`.
    pub fn try_args<T: DeserializeOwned + Type>(&self) -> zbus::Result<T> {
        self.message.body().deserialize()
    }

    /// Deserializes the call's body as `T`, panicking on mismatch.
    #[track_caller]
    pub fn args<T: DeserializeOwned + Type>(&self) -> T {
        self.try_args().unwrap_or_else(|error| {
            panic!(
                "unexpected arguments for {} on {}: {error}",
                self.method, self.path
            )
        })
    }
}

/// What a [`Service`] answers a call with; file descriptors may be included
/// directly in the serialized body via [`zbus::zvariant::OwnedFd`].
pub struct Reply(Box<dyn FnOnce(message::Builder<'_>) -> zbus::Result<Message> + Send>);

impl Reply {
    pub fn empty() -> Self {
        Self::with(())
    }

    pub fn with<B: Serialize + DynamicType + Send + 'static>(body: B) -> Self {
        Self(Box::new(move |builder| builder.build(&body)))
    }
}

impl Default for Reply {
    fn default() -> Self {
        Self::empty()
    }
}

/// What a service answers a call with: a reply, or a D-Bus error's name and
/// message.
pub type Answer = Result<Reply, (String, String)>;

type Handler = Box<dyn Fn(&Call, &Properties) -> Answer + Send>;

struct Object {
    path: String,
    introspection: String,
    handler: Handler,
    values: Vec<(String, OwnedValue)>,
}

struct Registered {
    path: String,
    interface: String,
    introspection: String,
    handler: Handler,
    properties: Properties,
}

/// The properties of one of a service's objects, as it has them now.
/// Setting one tells whoever follows it, as a real service would.
#[derive(Clone)]
pub struct Properties {
    connection: Connection,
    path: String,
    interface: String,
    values: Arc<Mutex<Vec<(String, OwnedValue)>>>,
}

impl Properties {
    pub fn get(&self, name: &str) -> Option<OwnedValue> {
        self.values
            .lock()
            .expect("the properties")
            .iter()
            .find(|(kept, _)| kept == name)
            .map(|(_, value)| clone_value(value))
    }

    pub fn get_as<T: TryFrom<OwnedValue>>(&self, name: &str) -> Option<T> {
        self.get(name)?.try_into().ok()
    }

    /// Sets one, telling only those who read it again.
    pub fn set_quietly(&self, name: &str, value: OwnedValue) {
        let mut values = self.values.lock().expect("the properties");
        match values.iter_mut().find(|(kept, _)| kept == name) {
            Some((_, kept)) => *kept = value,
            None => values.push((name.to_owned(), value)),
        }
    }

    /// Sets one, telling whoever follows it: no one once the bus is gone,
    /// as it goes before the services at the end of a test.
    pub fn set(&self, name: &str, value: OwnedValue) {
        let sent_value = clone_value(&value);
        self.set_quietly(name, value);
        let changed: HashMap<&str, &Value<'_>> = HashMap::from([(name, &*sent_value)]);
        let sent = self.connection.emit_signal(
            None::<&str>,
            self.path.as_str(),
            PROPERTIES,
            "PropertiesChanged",
            &(self.interface.as_str(), changed, Vec::<&str>::new()),
        );
        if let Err(error) = sent
            && !self.connection.is_closed()
            && !matches!(error, zbus::Error::InputOutput(_))
        {
            panic!("the change of {name} not sent: {error}");
        }
    }

    fn all(&self) -> HashMap<String, OwnedValue> {
        self.values
            .lock()
            .expect("the properties")
            .iter()
            .map(|(name, value)| (name.clone(), clone_value(value)))
            .collect()
    }
}

/// A stand-in for a system or session service, answering on its own thread
/// as the test tells it to, and keeping what it was asked.
pub struct Service {
    calls: Arc<Mutex<Vec<Call>>>,
    connection: Connection,
    properties: Vec<Properties>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Service {
    pub fn builder(name: &str) -> ServiceBuilder {
        ServiceBuilder {
            name: name.to_owned(),
            objects: Vec::new(),
        }
    }

    /// Its connection, for calls made as the service.
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// The calls heard so far.
    pub fn calls(&self) -> Vec<Call> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The calls heard so far to `method`.
    pub fn calls_to(&self, method: &str) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| call.method == method)
            .collect()
    }

    /// The properties of the object at `path`.
    pub fn properties(&self, path: &str) -> &Properties {
        self.properties
            .iter()
            .find(|properties| properties.path == path)
            .unwrap_or_else(|| panic!("no object at {path}"))
    }

    /// The properties of the object at `path` with `interface`, where
    /// objects of several interfaces share the path.
    pub fn properties_of(&self, path: &str, interface: &str) -> &Properties {
        self.properties
            .iter()
            .find(|properties| properties.path == path && properties.interface == interface)
            .unwrap_or_else(|| panic!("no {interface} at {path}"))
    }

    /// Sends a signal from the object at `path`, and waits until it is out.
    pub fn emit<B: Serialize + DynamicType>(
        &self,
        path: &str,
        interface: &str,
        signal: &str,
        body: &B,
    ) {
        self.connection
            .emit_signal(None::<&str>, path, interface, signal, body)
            .expect("the signal sent");
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.connection.clone().close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub struct ServiceBuilder {
    name: String,
    objects: Vec<Object>,
}

impl ServiceBuilder {
    /// An object at `path` with the one interface `introspection` holds,
    /// whose calls `handler` answers.
    #[must_use]
    pub fn object(
        self,
        path: &str,
        introspection: &str,
        handler: impl Fn(&Call) -> Answer + Send + 'static,
    ) -> Self {
        self.object_with_properties(path, introspection, [], move |call, _| handler(call))
    }

    /// An object at `path` with the one interface `introspection` holds,
    /// its properties starting as `values`, whose calls `handler` answers.
    /// Setting a writable one is heard as a call to "Set" with its name and
    /// value.
    #[must_use]
    pub fn object_with_properties<'a>(
        mut self,
        path: &str,
        introspection: &str,
        values: impl IntoIterator<Item = (&'a str, OwnedValue)>,
        handler: impl Fn(&Call, &Properties) -> Answer + Send + 'static,
    ) -> Self {
        self.objects.push(Object {
            path: path.to_owned(),
            introspection: introspection.to_owned(),
            handler: Box::new(handler),
            values: values
                .into_iter()
                .map(|(name, prop)| (name.to_owned(), prop))
                .collect(),
        });
        self
    }

    /// An object at `path` with the one interface `introspection` holds,
    /// with no methods and properties that start as `values`.
    #[must_use]
    pub fn properties<'a>(
        self,
        path: &str,
        introspection: &str,
        values: impl IntoIterator<Item = (&'a str, OwnedValue)>,
    ) -> Self {
        self.object_with_properties(path, introspection, values, |call, _| {
            Err((
                error::UNKNOWN_METHOD.to_owned(),
                format!("no method {}", call.method),
            ))
        })
    }

    /// Puts it on the bus at `address`, returning once it owns its name.
    pub fn start(self, address: &str) -> Service {
        let connection = connection::Builder::address(address)
            .expect("the service's bus address is valid")
            .build()
            .expect("the service connects");
        let messages = MessageIterator::from(&connection);
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "RequestName",
                &(self.name.as_str(), 4u32),
            )
            .expect("the service takes its name");

        let mut registered = Vec::with_capacity(self.objects.len());
        let mut properties = Vec::with_capacity(self.objects.len());
        for object in self.objects {
            let interface = parse_interface_name(&object.introspection);
            let props = Properties {
                connection: connection.clone(),
                path: object.path.clone(),
                interface: interface.clone(),
                values: Arc::new(Mutex::new(object.values)),
            };
            properties.push(props.clone());
            registered.push(Registered {
                path: object.path,
                interface,
                introspection: object.introspection,
                handler: object.handler,
                properties: props,
            });
        }

        let calls = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&calls);
        let serving = connection.clone();
        let thread = thread::spawn(move || serve_loop(messages, &serving, &registered, &heard));
        Service {
            calls,
            connection,
            properties,
            thread: Some(thread),
        }
    }
}

fn serve_loop(
    messages: MessageIterator,
    connection: &Connection,
    objects: &[Registered],
    heard: &Mutex<Vec<Call>>,
) {
    for message in messages {
        let Ok(message) = message else {
            return;
        };
        if message.message_type() != message::Type::MethodCall {
            continue;
        }
        let answer = dispatch_call(&message, objects, heard);
        send_reply(connection, &message, answer);
    }
}

fn send_reply(connection: &Connection, call: &Message, answer: Answer) {
    let header = call.header();
    if header
        .primary()
        .flags()
        .contains(message::Flags::NoReplyExpected)
    {
        return;
    }
    let reply = match answer {
        Ok(reply) => Message::method_return(&header).and_then(|builder| (reply.0)(builder)),
        Err((name, why)) => {
            Message::error(&header, name.as_str()).and_then(|builder| builder.build(&(why,)))
        }
    };
    if let Ok(reply) = reply {
        let _ = connection.send(&reply);
    }
}

fn dispatch_call(message: &Message, objects: &[Registered], heard: &Mutex<Vec<Call>>) -> Answer {
    let header = message.header();
    let path = header.path().map_or("", |path| path.as_str());
    let interface = header.interface().map(zbus::names::InterfaceName::as_str);
    let member = header.member().map_or("", |member| member.as_str());
    match interface {
        Some(PEER) => return dispatch_peer(member),
        Some(INTROSPECTABLE) if member == "Introspect" => {
            return Ok(Reply::with((introspect_xml(objects, path),)));
        }
        Some(PROPERTIES) => return dispatch_properties(message, path, member, objects, heard),
        _ => {}
    }

    let target = find_method_target(objects, path, interface, member)?;
    let call = Call {
        sender: header.sender().map(ToString::to_string),
        path: path.to_owned(),
        method: member.to_owned(),
        message: message.clone(),
    };
    let answer = (target.handler)(&call, &target.properties);
    heard
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(call);
    answer
}

fn dispatch_peer(member: &str) -> Answer {
    match member {
        "Ping" => Ok(Reply::empty()),
        "GetMachineId" => {
            let id = std::fs::read_to_string("/etc/machine-id")
                .or_else(|_| std::fs::read_to_string("/var/lib/dbus/machine-id"))
                .map(|id| id.trim().to_owned())
                .map_err(|_| (error::FAILED.to_owned(), "no machine id".to_owned()))?;
            Ok(Reply::with((id,)))
        }
        _ => Err((
            error::UNKNOWN_METHOD.to_owned(),
            format!("no method {PEER}.{member}"),
        )),
    }
}

fn dispatch_properties(
    message: &Message,
    path: &str,
    member: &str,
    objects: &[Registered],
    heard: &Mutex<Vec<Call>>,
) -> Answer {
    match member {
        "Get" => {
            let (iface, prop): (String, String) = message
                .body()
                .deserialize()
                .map_err(|err| invalid_args(&err))?;
            let object = find_interface(objects, path, &iface)?;
            let val = object.properties.get(&prop).ok_or_else(|| {
                (
                    error::UNKNOWN_PROPERTY.to_owned(),
                    format!("no property {prop}"),
                )
            })?;
            Ok(Reply::with(val))
        }
        "GetAll" => {
            let iface: String = message
                .body()
                .deserialize()
                .map_err(|err| invalid_args(&err))?;
            let object = find_interface(objects, path, &iface)?;
            Ok(Reply::with(object.properties.all()))
        }
        "Set" => {
            let (iface, prop, val): (String, String, OwnedValue) = message
                .body()
                .deserialize()
                .map_err(|err| invalid_args(&err))?;
            let object = find_interface(objects, path, &iface)?;
            let recorded_val = clone_value(&val);
            object.properties.set(&prop, val);
            let synthetic = Message::method_call(path, "Set")
                .and_then(|builder| builder.build(&(prop.as_str(), &recorded_val)))
                .expect("synthetic Set call");
            heard
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Call {
                    sender: message.header().sender().map(ToString::to_string),
                    path: path.to_owned(),
                    method: "Set".to_owned(),
                    message: synthetic,
                });
            Ok(Reply::empty())
        }
        _ => Err((
            error::UNKNOWN_METHOD.to_owned(),
            format!("no method {PROPERTIES}.{member}"),
        )),
    }
}

fn invalid_args(err: &zbus::Error) -> (String, String) {
    (error::INVALID_ARGS.to_owned(), err.to_string())
}

fn find_interface<'a>(
    objects: &'a [Registered],
    path: &str,
    interface: &str,
) -> Result<&'a Registered, (String, String)> {
    let mut at_path = false;
    for object in objects {
        if object.path == path {
            at_path = true;
            if object.interface == interface {
                return Ok(object);
            }
        }
    }
    if at_path {
        Err((
            error::UNKNOWN_INTERFACE.to_owned(),
            format!("no interface {interface}"),
        ))
    } else {
        Err((
            error::UNKNOWN_OBJECT.to_owned(),
            format!("no object {path}"),
        ))
    }
}

fn find_method_target<'a>(
    objects: &'a [Registered],
    path: &str,
    interface: Option<&str>,
    member: &str,
) -> Result<&'a Registered, (String, String)> {
    if let Some(interface) = interface {
        let object = find_interface(objects, path, interface)?;
        if has_method(&object.introspection, member) {
            return Ok(object);
        }
        return Err((
            error::UNKNOWN_METHOD.to_owned(),
            format!("no method {interface}.{member}"),
        ));
    }
    let mut at_path = false;
    for object in objects {
        if object.path == path {
            at_path = true;
            if has_method(&object.introspection, member) {
                return Ok(object);
            }
        }
    }
    if at_path {
        Err((
            error::UNKNOWN_METHOD.to_owned(),
            format!("no method {member}"),
        ))
    } else {
        Err((
            error::UNKNOWN_OBJECT.to_owned(),
            format!("no object {path}"),
        ))
    }
}

fn parse_interface_name(xml: &str) -> String {
    let (_, after_tag) = xml
        .split_once("<interface")
        .expect("introspection has an interface");
    let (_, after_name) = after_tag.split_once("name=").expect("interface has a name");
    let quote = after_name
        .chars()
        .next()
        .filter(|c| matches!(c, '"' | '\''))
        .expect("quoted interface name");
    let rest = &after_name[quote.len_utf8()..];
    let (name, _) = rest
        .split_once(quote)
        .expect("closing quote on interface name");
    name.to_owned()
}

fn strip_node_wrapper(xml: &str) -> &str {
    let trimmed = xml.trim();
    let without_open = trimmed
        .strip_prefix("<node")
        .and_then(|rest| rest.split_once('>'))
        .map_or(trimmed, |(_, inner)| inner);
    without_open
        .strip_suffix("</node>")
        .unwrap_or(without_open)
        .trim()
}

fn has_method(xml: &str, method: &str) -> bool {
    let double = format!("name=\"{method}\"");
    let single = format!("name='{method}'");
    xml.split("<method").skip(1).any(|part| {
        let tag = part.split_once('>').map_or(part, |(tag, _)| tag);
        tag.contains(&double) || tag.contains(&single)
    })
}

fn introspect_xml(objects: &[Registered], path: &str) -> String {
    let mut xml = String::from("<node>");
    for object in objects {
        if object.path == path {
            xml.push_str(strip_node_wrapper(&object.introspection));
        }
    }
    let mut children: Vec<&str> = Vec::new();
    for object in objects {
        let below = if path == "/" {
            object.path.strip_prefix('/')
        } else {
            object
                .path
                .strip_prefix(path)
                .and_then(|rest| rest.strip_prefix('/'))
        };
        if let Some(child) = below.and_then(|below| below.split('/').next())
            && !child.is_empty()
            && !children.contains(&child)
        {
            children.push(child);
        }
    }
    children.sort_unstable();
    for child in children {
        let _ = write!(xml, "<node name=\"{child}\"/>");
    }
    xml.push_str("</node>");
    xml
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use zbus::zvariant::OwnedFd;

    use super::*;
    use crate::{Bus, wait_until};

    const NAME: &str = "org.meridian.Test";
    const PATH: &str = "/org/meridian/Test";
    const XML: &str = "<node><interface name='org.meridian.Test'>\
                       <method name='Echo'><arg type='s' direction='in'/><arg type='s' direction='out'/></method>\
                       <method name='Pipe'><arg type='h' direction='out'/></method>\
                       <method name='Fail'/>\
                       <property name='Shown' type='b' access='readwrite'/>\
                       </interface></node>";
    const EXTRA_XML: &str = r#"<node><interface name="org.meridian.Extra">
                       <method name="PingExtra"/>
                       <property name="Count" type="u" access="read"/>
                       </interface></node>"#;

    #[test]
    fn a_change_once_the_bus_is_gone_is_kept_and_told_to_no_one() {
        let directory = tempfile::tempdir().expect("a directory for the bus");
        let bus = Bus::start(directory.path());
        let service = Service::builder(NAME)
            .properties(PATH, XML, [("Shown", value(false))])
            .start(bus.address());
        drop(bus);
        wait_until("the service's connection to close", || {
            service.connection().is_closed()
        });
        let properties = service.properties(PATH);
        properties.set("Shown", value(true));
        assert_eq!(properties.get("Shown"), Some(value(true)));
    }

    #[test]
    fn multi_interface_introspect_properties_and_signals() {
        let directory = tempfile::tempdir().expect("temp dir");
        let bus = Bus::start(directory.path());
        let service = Service::builder(NAME)
            .properties(PATH, XML, [("Shown", value(false))])
            .object_with_properties(PATH, EXTRA_XML, [("Count", value(7u32))], |_, _| {
                Ok(Reply::empty())
            })
            .start(bus.address());
        let client = bus.connect();
        assert!(bus.has_owner(&client, NAME));

        let root_xml: String = client
            .call_method(Some(NAME), "/", Some(INTROSPECTABLE), "Introspect", &())
            .expect("introspect root")
            .body()
            .deserialize()
            .expect("root xml");
        assert!(root_xml.contains("<node name=\"org\"/>"), "{root_xml}");

        let obj_xml: String = client
            .call_method(Some(NAME), PATH, Some(INTROSPECTABLE), "Introspect", &())
            .expect("introspect object")
            .body()
            .deserialize()
            .expect("object xml");
        assert!(obj_xml.contains("org.meridian.Test"), "{obj_xml}");
        assert!(obj_xml.contains("org.meridian.Extra"), "{obj_xml}");

        let all: HashMap<String, OwnedValue> = client
            .call_method(Some(NAME), PATH, Some(PROPERTIES), "GetAll", &(NAME,))
            .expect("GetAll")
            .body()
            .deserialize()
            .expect("props");
        assert_eq!(all.get("Shown"), Some(&value(false)));

        let count: OwnedValue = client
            .call_method(
                Some(NAME),
                PATH,
                Some(PROPERTIES),
                "Get",
                &("org.meridian.Extra", "Count"),
            )
            .expect("Get Count")
            .body()
            .deserialize()
            .expect("count value");
        assert_eq!(u32::try_from(count), Ok(7));

        let rule = zbus::MatchRule::builder()
            .msg_type(message::Type::Signal)
            .interface(PROPERTIES)
            .expect("iface")
            .member("PropertiesChanged")
            .expect("member")
            .build();
        let mut signals = MessageIterator::for_match_rule(rule, &client, None).expect("rule");

        client
            .call_method(
                Some(NAME),
                PATH,
                Some(PROPERTIES),
                "Set",
                &(NAME, "Shown", Value::from(true)),
            )
            .expect("Set Shown");
        assert_eq!(service.properties(PATH).get_as::<bool>("Shown"), Some(true));
        let set_calls = service.calls_to("Set");
        assert_eq!(set_calls.len(), 1);
        let (name, set_val): (String, OwnedValue) = set_calls[0].args();
        assert_eq!(name, "Shown");
        assert_eq!(bool::try_from(set_val), Ok(true));

        let signal = signals.next().expect("signal").expect("valid signal");
        let (iface, changed, invalidated): (String, HashMap<String, OwnedValue>, Vec<String>) =
            signal.body().deserialize().expect("PropertiesChanged body");
        assert_eq!(iface, NAME);
        assert_eq!(changed.get("Shown"), Some(&value(true)));
        assert_eq!(invalidated, [""; 0]);
    }

    #[test]
    fn methods_reply_with_values_fds_and_errors() {
        let directory = tempfile::tempdir().expect("temp dir");
        let bus = Bus::start(directory.path());
        let service = Service::builder(NAME)
            .object(PATH, XML, |call| match call.method.as_str() {
                "Echo" => {
                    let text: String = call.args();
                    Ok(Reply::with((format!("heard:{text}"),)))
                }
                "Pipe" => {
                    let (reader, writer) = rustix::pipe::pipe().expect("pipe");
                    let mut file = std::fs::File::from(writer);
                    file.write_all(b"fd-ok").expect("write pipe");
                    Ok(Reply::with((OwnedFd::from(reader),)))
                }
                "Fail" => Err(("org.meridian.Error.Refused".to_owned(), "nope".to_owned())),
                _ => Ok(Reply::empty()),
            })
            .start(bus.address());
        let client = bus.connect();

        client
            .call_method(Some(NAME), PATH, Some(PEER), "Ping", &())
            .expect("Peer.Ping");

        let echoed: String = client
            .call_method(Some(NAME), PATH, Some(NAME), "Echo", &("hi",))
            .expect("Echo")
            .body()
            .deserialize()
            .expect("echoed");
        assert_eq!(echoed, "heard:hi");

        let fd: OwnedFd = client
            .call_method(Some(NAME), PATH, Some(NAME), "Pipe", &())
            .expect("Pipe")
            .body()
            .deserialize()
            .expect("fd reply");
        let mut received = String::new();
        std::fs::File::from(std::os::fd::OwnedFd::from(fd))
            .read_to_string(&mut received)
            .expect("read pipe");
        assert_eq!(received, "fd-ok");

        let err = client
            .call_method(Some(NAME), PATH, Some(NAME), "Fail", &())
            .expect_err("Fail errors");
        assert!(
            err.to_string().contains("org.meridian.Error.Refused"),
            "{err}"
        );

        let unknown = client
            .call_method(Some(NAME), PATH, Some(NAME), "Missing", &())
            .expect_err("Missing errors");
        assert!(
            unknown.to_string().contains(error::UNKNOWN_METHOD),
            "{unknown}"
        );

        let cloned_conn = service.connection().clone();
        assert!(bus.has_owner(&cloned_conn, NAME));
        drop(service);
        assert!(cloned_conn.is_closed());
    }
}
