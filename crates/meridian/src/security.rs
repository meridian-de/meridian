//! Sandboxed clients, which connect through a security context and are kept
//! from every global that reaches past their own windows.
//!
//! A sandbox engine, itself not sandboxed, hands Meridian a listening
//! socket for each sandbox and a file whose hangup ends it; every client
//! connecting there carries the sandbox's identity.

use std::{
    fmt::Write,
    io,
    os::{fd::OwnedFd, unix::net::UnixListener},
    sync::{Arc, Mutex},
};

use rustix::{
    net::{
        AddressFamily, SocketType,
        sockopt::{socket_acceptconn, socket_domain, socket_type},
    },
    rand::{GetRandomFlags, getrandom},
};
use smithay::reexports::{
    calloop::{Interest, Mode, PostAction, generic::Generic},
    wayland_protocols::wp::security_context::v1::server::{
        wp_security_context_manager_v1::{self, WpSecurityContextManagerV1},
        wp_security_context_v1::{self, WpSecurityContextV1},
    },
    wayland_server::{Client, DataInit, DisplayHandle, New, Resource},
};
use smithay::wayland::{Dispatch2, GlobalDispatch2};
use tracing::warn;

use crate::{
    control::Sandbox,
    state::{ClientState, Counted, State},
};

const VERSION: u32 = 1;

pub fn create_global(display: &DisplayHandle) {
    display.create_global::<State, WpSecurityContextManagerV1, _>(VERSION, ManagerGlobal);
}

/// Whether a client may see privileged globals: it did not come through a
/// security context. Every such global Meridian makes is made with this.
pub fn unsandboxed(client: &Client) -> bool {
    sandbox_of(client).is_none()
}

/// The sandbox a client connected from, if it came through a security
/// context.
pub fn sandbox_of(client: &Client) -> Option<&Sandbox> {
    client
        .get_data::<ClientState>()
        .and_then(|data| data.sandbox.as_ref())
}

/// A name no one can guess, 128 random bits, for what a client hands
/// another to stand for something of its.
pub fn unguessable_name() -> String {
    let mut bytes = [0u8; 16];
    let mut filled = 0;
    while filled < bytes.len() {
        filled += getrandom(&mut bytes[filled..], GetRandomFlags::empty())
            .expect("the kernel's random bytes");
    }
    bytes
        .iter()
        .fold(String::with_capacity(32), |mut name, byte| {
            let _ = write!(name, "{byte:02x}");
            name
        })
}

fn listening(fd: &OwnedFd) -> bool {
    socket_acceptconn(fd).unwrap_or(false)
        && socket_domain(fd).is_ok_and(|domain| domain == AddressFamily::UNIX)
        && socket_type(fd).is_ok_and(|kind| kind == SocketType::STREAM)
}

impl State {
    /// Takes in the clients connecting on `listener` as sandboxed by
    /// `sandbox`, until `closed` hangs up.
    fn listen_for_sandbox(&mut self, listener: UnixListener, closed: OwnedFd, sandbox: Sandbox) {
        if let Err(error) = listener.set_nonblocking(true) {
            warn!("a sandbox's socket cannot be listened on: {error}");
            return;
        }
        let accepting = self.loop_handle.insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            move |_, listener, state| {
                // An error accepting one client never stops the others, nor
                // the session.
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let data = ClientState {
                                sandbox: Some(sandbox.clone()),
                                counted: Some(Counted::new(&state.clients)),
                                ..ClientState::default()
                            };
                            if let Err(error) = state.display.insert_client(stream, Arc::new(data))
                            {
                                warn!("sandboxed client refused: {error}");
                            }
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                            ) => {}
                        Err(error) => {
                            warn!("a sandboxed client could not be taken in: {error}");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            },
        );
        let accepting = match accepting {
            Ok(token) => token,
            Err(error) => {
                warn!("could not listen on a sandbox's socket: {}", error.error);
                return;
            }
        };
        let ending = self.loop_handle.insert_source(
            Generic::new(closed, Interest::READ, Mode::Level),
            move |_, _, state| {
                state.loop_handle.remove(accepting);
                Ok(PostAction::Remove)
            },
        );
        if let Err(error) = ending {
            warn!("could not hear a sandbox end: {}", error.error);
            self.loop_handle.remove(accepting);
        }
    }
}

#[derive(Debug)]
struct ManagerGlobal;

impl GlobalDispatch2<WpSecurityContextManagerV1, State> for ManagerGlobal {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WpSecurityContextManagerV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        data_init.init(resource, Manager);
    }

    fn can_view(&self, client: &Client) -> bool {
        unsandboxed(client)
    }
}

#[derive(Debug)]
struct Manager;

impl Dispatch2<WpSecurityContextManagerV1, State> for Manager {
    fn request(
        &self,
        _state: &mut State,
        client: &Client,
        resource: &WpSecurityContextManagerV1,
        request: wp_security_context_manager_v1::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let wp_security_context_manager_v1::Request::CreateListener {
            id,
            listen_fd,
            close_fd,
        } = request
        else {
            return;
        };
        if !unsandboxed(client) {
            data_init.init(id, Context(Mutex::new(None)));
            resource.post_error(
                wp_security_context_manager_v1::Error::Nested,
                "a sandboxed client cannot make a sandbox",
            );
            return;
        }
        if !listening(&listen_fd) {
            data_init.init(id, Context(Mutex::new(None)));
            resource.post_error(
                wp_security_context_manager_v1::Error::InvalidListenFd,
                "the fd is no Unix stream socket listening for connections",
            );
            return;
        }
        data_init.init(
            id,
            Context(Mutex::new(Some(Building {
                listener: UnixListener::from(listen_fd),
                closed: close_fd,
                sandbox: Sandbox {
                    engine: None,
                    app_id: None,
                    instance_id: None,
                },
            }))),
        );
    }
}

#[derive(Debug)]
struct Context(Mutex<Option<Building>>);

#[derive(Debug)]
struct Building {
    listener: UnixListener,
    closed: OwnedFd,
    sandbox: Sandbox,
}

impl Dispatch2<WpSecurityContextV1, State> for Context {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        resource: &WpSecurityContextV1,
        request: wp_security_context_v1::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        if matches!(request, wp_security_context_v1::Request::Destroy) {
            return;
        }
        let mut held = self.0.lock().expect("the security context");
        let Some(building) = held.as_mut() else {
            resource.post_error(
                wp_security_context_v1::Error::AlreadyUsed,
                "the security context was already committed",
            );
            return;
        };
        let (field, value, name) = match request {
            wp_security_context_v1::Request::SetSandboxEngine { name } => {
                (&mut building.sandbox.engine, name, "sandbox engine")
            }
            wp_security_context_v1::Request::SetAppId { app_id } => {
                (&mut building.sandbox.app_id, app_id, "app id")
            }
            wp_security_context_v1::Request::SetInstanceId { instance_id } => (
                &mut building.sandbox.instance_id,
                instance_id,
                "instance id",
            ),
            wp_security_context_v1::Request::Commit => {
                let Building {
                    listener,
                    closed,
                    sandbox,
                } = held.take().expect("the security context being built");
                drop(held);
                state.listen_for_sandbox(listener, closed, sandbox);
                return;
            }
            _ => return,
        };
        if field.is_some() {
            resource.post_error(
                wp_security_context_v1::Error::AlreadySet,
                format!("the security context's {name} was already set"),
            );
            return;
        }
        *field = Some(value);
    }
}
