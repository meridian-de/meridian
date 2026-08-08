//! A sandbox's side of a security context: a socket that sandboxed clients
//! connect through, vouched for by a client that is not sandboxed.

use std::{
    collections::BTreeSet,
    io::{PipeWriter, pipe},
    os::{
        fd::AsFd,
        unix::net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
};

use wayland_client::{
    Connection, Dispatch, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry,
};
use wayland_protocols::wp::security_context::v1::client::{
    wp_security_context_manager_v1::WpSecurityContextManagerV1,
    wp_security_context_v1::WpSecurityContextV1,
};

pub const ENGINE: &str = "org.flatpak";
pub const APP_ID: &str = "org.example.Boxed";
pub const INSTANCE_ID: &str = "instance-7";

/// The interface of every global a connection is told of.
pub fn globals(stream: UnixStream) -> BTreeSet<String> {
    let connection = Connection::from_socket(stream).expect("a connection");
    let (globals, _queue) = registry_queue_init::<Lister>(&connection).expect("the globals");
    globals
        .contents()
        .clone_list()
        .into_iter()
        .map(|global| global.interface)
        .collect()
}

/// A security context, open until dropped.
pub struct Sandbox {
    socket: PathBuf,
    // Closing it closes the context.
    _open: PipeWriter,
    _connection: Connection,
}

impl Sandbox {
    /// Asks, over a connection that is not sandboxed, for a context
    /// listening at `socket`.
    pub fn new(stream: UnixStream, socket: &Path) -> Self {
        let connection = Connection::from_socket(stream).expect("a connection");
        let (globals, mut queue) = registry_queue_init::<Lister>(&connection).expect("the globals");
        let handle = queue.handle();
        let manager: WpSecurityContextManagerV1 = globals
            .bind(&handle, 1..=1, ())
            .expect("wp_security_context_manager_v1");
        let listener = UnixListener::bind(socket).expect("a socket for the sandbox");
        let (close, open) = pipe().expect("a pipe");
        let context = manager.create_listener(listener.as_fd(), close.as_fd(), &handle, ());
        context.set_sandbox_engine(ENGINE.to_owned());
        context.set_app_id(APP_ID.to_owned());
        context.set_instance_id(INSTANCE_ID.to_owned());
        context.commit();
        queue.roundtrip(&mut Lister).expect("the context made");
        Self {
            socket: socket.to_owned(),
            _open: open,
            _connection: connection,
        }
    }

    pub fn connect(&self) -> UnixStream {
        UnixStream::connect(&self.socket).expect("a connection through the sandbox")
    }
}

struct Lister;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Lister {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpSecurityContextManagerV1, ()> for Lister {
    fn event(
        _: &mut Self,
        _: &WpSecurityContextManagerV1,
        _: <WpSecurityContextManagerV1 as wayland_client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpSecurityContextV1, ()> for Lister {
    fn event(
        _: &mut Self,
        _: &WpSecurityContextV1,
        _: <WpSecurityContextV1 as wayland_client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
