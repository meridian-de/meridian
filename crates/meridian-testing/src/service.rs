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

type Handler = Box<dyn Fn(&Call) -> FdAnswer + Send>;

struct Object {
    path: String,
    introspection: String,
    handler: Handler,
    properties: Vec<(String, Variant)>,
}

/// A stand-in for a system or session service, answering on its own thread
/// as the test tells it to, and keeping what it was asked.
pub struct Service {
    calls: Arc<Mutex<Vec<Call>>>,
    connection: DBusConnection,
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
        self.object_passing_fds(path, introspection, move |call| {
            handler(call).map(|value| Reply {
                value,
                fds: Vec::new(),
            })
        })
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
            handler: Box::new(handler),
            properties: Vec::new(),
        });
        self
    }

    /// An object at `path` with the one interface `introspection` holds,
    /// with no methods and properties that keep the values given.
    #[must_use]
    pub fn properties(
        mut self,
        path: &str,
        introspection: &str,
        values: &[(&str, Variant)],
    ) -> Self {
        self.objects.push(Object {
            path: path.to_owned(),
            introspection: introspection.to_owned(),
            handler: Box::new(|call| {
                Err((
                    "org.freedesktop.DBus.Error.UnknownMethod".to_owned(),
                    format!("no method {}", call.method),
                ))
            }),
            properties: values
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect(),
        });
        self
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
                    let _registrations: Vec<_> = self
                        .objects
                        .into_iter()
                        .map(|object| register(&connection, object, Arc::clone(&heard)))
                        .collect();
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
                    let _ = started.send((main_loop.clone(), connection.clone()));
                    main_loop.run();
                })
                .expect("the service's context made the default");
        });
        let (main_loop, connection) = starting.recv().expect("the service started");
        Service {
            calls,
            connection,
            main_loop,
            thread: Some(thread),
        }
    }
}

fn register(
    connection: &DBusConnection,
    object: Object,
    heard: Arc<Mutex<Vec<Call>>>,
) -> gio::RegistrationId {
    let node = DBusNodeInfo::for_xml(&object.introspection).expect("well formed introspection");
    let interface = node
        .interfaces()
        .first()
        .cloned()
        .expect("an interface to serve");
    let path = object.path.clone();
    let handler = object.handler;
    let properties = object.properties;
    connection
        .register_object(&object.path, &interface)
        .property(move |_, _, _, _, name| {
            properties
                .iter()
                .find(|(kept, _)| kept == name)
                .map_or_else(|| false.to_variant(), |(_, value)| value.clone())
        })
        .method_call(move |_, sender, _, _, method, parameters, invocation| {
            let call = Call {
                sender: sender.map(str::to_owned),
                path: path.clone(),
                method: method.to_owned(),
                parameters,
            };
            let answer = handler(&call);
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
        .expect("the object registered")
}
