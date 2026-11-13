use std::{
    os::fd::OwnedFd,
    sync::{Arc, Mutex, mpsc},
    thread,
};

use gio::{DBusConnection, DBusNodeInfo, prelude::*};
use glib::Variant;

/// A method call a [`Service`] heard.
#[derive(Debug, Clone)]
pub struct Call {
    pub sender: Option<String>,
    pub path: String,
    pub method: String,
    pub parameters: Variant,
}

/// What a service answers a call with: a value, or a D-Bus error's name and
/// message.
pub type Answer = Result<Option<Variant>, (String, String)>;

/// A value, and the file descriptors the handles in it index.
#[derive(Debug, Default)]
pub struct Reply {
    pub value: Option<Variant>,
    pub fds: Vec<OwnedFd>,
}

/// What a service answers a call with, file descriptors and all.
pub type FdAnswer = Result<Reply, (String, String)>;

type Handler = Box<dyn Fn(&Call, &Properties) -> FdAnswer + Send>;

struct Object {
    path: String,
    introspection: String,
    handler: Handler,
    values: Vec<(String, Variant)>,
}

/// The properties of one of a service's objects, as it has them now.
/// Setting one tells whoever follows it, as a real service would.
#[derive(Clone)]
pub struct Properties {
    connection: DBusConnection,
    path: String,
    interface: String,
    values: Arc<Mutex<Vec<(String, Variant)>>>,
}

impl Properties {
    pub fn get(&self, name: &str) -> Option<Variant> {
        self.values
            .lock()
            .expect("the properties")
            .iter()
            .find(|(kept, _)| kept == name)
            .map(|(_, value)| value.clone())
    }

    /// Sets one, telling only those who read it again.
    pub fn set_quietly(&self, name: &str, value: Variant) {
        let mut values = self.values.lock().expect("the properties");
        match values.iter_mut().find(|(kept, _)| kept == name) {
            Some((_, kept)) => *kept = value,
            None => values.push((name.to_owned(), value)),
        }
    }

    /// Sets one, telling whoever follows it: no one once the bus is gone,
    /// as it goes before the services at the end of a test.
    pub fn set(&self, name: &str, value: Variant) {
        let changed = glib::VariantDict::new(None);
        changed.insert_value(name, &value);
        self.set_quietly(name, value);
        let sent = self.connection.emit_signal(
            None,
            &self.path,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            Some(&Variant::tuple_from_iter([
                self.interface.to_variant(),
                changed.end(),
                Vec::<String>::new().to_variant(),
            ])),
        );
        if let Err(error) = sent
            && !error.matches(gio::IOErrorEnum::Closed)
        {
            panic!("the change of {name} not sent: {error}");
        }
    }
}

/// A stand-in for a system or session service, answering on its own thread
/// as the test tells it to, and keeping what it was asked.
pub struct Service {
    calls: Arc<Mutex<Vec<Call>>>,
    connection: DBusConnection,
    properties: Vec<Properties>,
    main_loop: glib::MainLoop,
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
    pub fn connection(&self) -> &DBusConnection {
        &self.connection
    }

    /// The calls heard so far.
    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("the calls heard").clone()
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
    pub fn emit(&self, path: &str, interface: &str, signal: &str, parameters: Option<&Variant>) {
        self.connection
            .emit_signal(None, path, interface, signal, parameters)
            .expect("the signal sent");
        self.connection
            .flush_sync(gio::Cancellable::NONE)
            .expect("the signal flushed");
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.main_loop.quit();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = self.connection.close_sync(gio::Cancellable::NONE);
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
        self.object_with_properties(path, introspection, &[], move |call, _| handler(call))
    }

    /// An object at `path` with the one interface `introspection` holds,
    /// its properties starting as `values`, whose calls `handler` answers.
    /// Setting a writable one is heard as a call to "Set" with its name and
    /// value.
    #[must_use]
    pub fn object_with_properties(
        mut self,
        path: &str,
        introspection: &str,
        values: &[(&str, Variant)],
        handler: impl Fn(&Call, &Properties) -> Answer + Send + 'static,
    ) -> Self {
        self.objects.push(Object {
            path: path.to_owned(),
            introspection: introspection.to_owned(),
            handler: Box::new(move |call, properties| {
                handler(call, properties).map(|value| Reply {
                    value,
                    fds: Vec::new(),
                })
            }),
            values: values
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect(),
        });
        self
    }

    /// As [`ServiceBuilder::object`], for methods that answer with file
    /// descriptors.
    #[must_use]
    pub fn object_passing_fds(
        mut self,
        path: &str,
        introspection: &str,
        handler: impl Fn(&Call) -> FdAnswer + Send + 'static,
    ) -> Self {
        self.objects.push(Object {
            path: path.to_owned(),
            introspection: introspection.to_owned(),
            handler: Box::new(move |call, _| handler(call)),
            values: Vec::new(),
        });
        self
    }

    /// An object at `path` with the one interface `introspection` holds,
    /// with no methods and properties that start as `values`.
    #[must_use]
    pub fn properties(self, path: &str, introspection: &str, values: &[(&str, Variant)]) -> Self {
        self.object_with_properties(path, introspection, values, |call, _| {
            Err((
                "org.freedesktop.DBus.Error.UnknownMethod".to_owned(),
                format!("no method {}", call.method),
            ))
        })
    }

    /// Puts it on the bus at `address`, returning once it owns its name.
    pub fn start(self, address: &str) -> Service {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&calls);
        let address = address.to_owned();
        let (started, starting) = mpsc::channel();
        let thread = thread::spawn(move || {
            let context = glib::MainContext::new();
            let _default = context.acquire().expect("the service's own context");
            context
                .with_thread_default(|| {
                    let main_loop = glib::MainLoop::new(Some(&context), false);
                    let connection = DBusConnection::for_address_sync(
                        &address,
                        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                        None,
                        gio::Cancellable::NONE,
                    )
                    .expect("the service connects");
                    let (_registrations, properties): (Vec<_>, Vec<_>) = self
                        .objects
                        .into_iter()
                        .map(|object| register(&connection, object, Arc::clone(&heard)))
                        .unzip();
                    connection
                        .call_sync(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus",
                            "RequestName",
                            Some(&(self.name.as_str(), 4u32).to_variant()),
                            None,
                            gio::DBusCallFlags::NONE,
                            -1,
                            gio::Cancellable::NONE,
                        )
                        .expect("the service takes its name");
                    // Handed out once it runs: a quit before then is lost.
                    let mut started =
                        Some((started, (main_loop.clone(), connection.clone(), properties)));
                    glib::idle_source_new(None, glib::Priority::DEFAULT, move || {
                        if let Some((started, service)) = started.take() {
                            let _ = started.send(service);
                        }
                        glib::ControlFlow::Break
                    })
                    .attach(Some(&context));
                    main_loop.run();
                })
                .expect("the service's context made the default");
        });
        let (main_loop, connection, properties) = starting.recv().expect("the service started");
        Service {
            calls,
            connection,
            properties,
            main_loop,
            thread: Some(thread),
        }
    }
}

fn register(
    connection: &DBusConnection,
    object: Object,
    heard: Arc<Mutex<Vec<Call>>>,
) -> (gio::RegistrationId, Properties) {
    let node = DBusNodeInfo::for_xml(&object.introspection).expect("well formed introspection");
    let interface = node
        .interfaces()
        .first()
        .cloned()
        .expect("an interface to serve");
    let properties = Properties {
        connection: connection.clone(),
        path: object.path.clone(),
        interface: interface.name().to_string(),
        values: Arc::new(Mutex::new(object.values)),
    };
    let handler = object.handler;
    let (read, written, called) = (properties.clone(), properties.clone(), properties.clone());
    let set_heard = Arc::clone(&heard);
    let registration = connection
        .register_object(&object.path, &interface)
        .property(move |_, _, _, _, name| read.get(name).unwrap_or_else(|| false.to_variant()))
        .set_property(move |_, sender, path, _, name, value| {
            written.set(name, value.clone());
            set_heard.lock().expect("the calls heard").push(Call {
                sender: sender.map(str::to_owned),
                path: path.to_owned(),
                method: "Set".to_owned(),
                parameters: (name, &value).to_variant(),
            });
            true
        })
        .method_call(move |_, sender, path, _, method, parameters, invocation| {
            let call = Call {
                sender: sender.map(str::to_owned),
                path: path.to_owned(),
                method: method.to_owned(),
                parameters,
            };
            let answer = handler(&call, &called);
            heard.lock().expect("the calls heard").push(call);
            match answer {
                Ok(Reply { value, fds }) if fds.is_empty() => {
                    invocation.return_value(value.as_ref());
                }
                Ok(Reply { value, fds }) => invocation.return_value_with_unix_fd_list(
                    value.as_ref(),
                    Some(&gio::UnixFDList::from_array(fds)),
                ),
                Err((name, message)) => invocation.return_dbus_error(&name, &message),
            }
        })
        .build()
        .expect("the object registered");
    (registration, properties)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Bus, wait_until};

    const PATH: &str = "/org/meridian/Test";
    const XML: &str = "<node><interface name='org.meridian.Test'>\
                       <property name='Shown' type='b' access='read'/>\
                       </interface></node>";

    #[test]
    fn a_change_once_the_bus_is_gone_is_kept_and_told_to_no_one() {
        let directory = tempfile::tempdir().expect("a directory for the bus");
        let bus = Bus::start(directory.path());
        let service = Service::builder("org.meridian.Test")
            .properties(PATH, XML, &[("Shown", false.to_variant())])
            .start(bus.address());
        drop(bus);
        wait_until("the service's connection to close", || {
            service.connection().is_closed()
        });
        let properties = service.properties(PATH);
        properties.set("Shown", true.to_variant());
        assert_eq!(properties.get("Shown"), Some(true.to_variant()));
    }
}
