//! The connection to Meridian, read on the thread's glib loop as its
//! events come.

use std::{
    cell::RefCell,
    os::{fd::AsRawFd, unix::net::UnixStream},
    rc::Rc,
};

use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle,
    backend::WaylandError,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_compositor::WlCompositor, wl_registry::WlRegistry},
};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;

use crate::protocol::meridian_canvas_manager_v1::MeridianCanvasManagerV1;

/// Why there is no connection to Meridian.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot reach the compositor: {0}")]
    Connect(#[from] wayland_client::ConnectError),
    #[error("cannot list the compositor's globals: {0}")]
    Globals(#[from] wayland_client::globals::GlobalError),
    #[error("the compositor has no {0}")]
    Missing(&'static str),
}

/// A connection to Meridian. Its events are read on the thread-default
/// glib main context, which has to run for anything to show.
#[derive(Clone)]
pub struct Display(Rc<Shared>);

pub(crate) struct Shared {
    pub(crate) connection: Connection,
    queue: RefCell<EventQueue<Heard>>,
    heard: RefCell<Heard>,
    pub(crate) handle: QueueHandle<Heard>,
    pub(crate) globals: Globals,
    changed: RefCell<Vec<Box<dyn Fn()>>>,
}

pub(crate) struct Globals {
    pub(crate) compositor: WlCompositor,
    pub(crate) layer_shell: ZwlrLayerShellV1,
    pub(crate) canvases: MeridianCanvasManagerV1,
}

#[derive(Debug, Default)]
pub(crate) struct Heard {
    pub(crate) changed: bool,
}

impl Display {
    /// Connects to the compositor `WAYLAND_DISPLAY` names.
    ///
    /// # Errors
    /// When there is none, or it lacks a global the toolkit needs.
    pub fn connect() -> Result<Self, Error> {
        Self::on(Connection::connect_to_env()?)
    }

    /// Talks to the compositor over `stream`.
    ///
    /// # Errors
    /// When it lacks a global the toolkit needs.
    pub fn from_socket(stream: UnixStream) -> Result<Self, Error> {
        Self::on(Connection::from_socket(stream)?)
    }

    fn on(connection: Connection) -> Result<Self, Error> {
        let (globals, queue) = registry_queue_init::<Heard>(&connection)?;
        let handle = queue.handle();
        let bound = Globals {
            compositor: globals
                .bind(&handle, 4..=6, ())
                .map_err(|_| Error::Missing("wl_compositor"))?,
            layer_shell: globals
                .bind(&handle, 1..=4, ())
                .map_err(|_| Error::Missing("zwlr_layer_shell_v1"))?,
            canvases: globals
                .bind(&handle, 1..=1, ())
                .map_err(|_| Error::Missing("meridian_canvas_manager_v1"))?,
        };
        let display = Self(Rc::new(Shared {
            connection,
            queue: RefCell::new(queue),
            heard: RefCell::default(),
            handle,
            globals: bound,
            changed: RefCell::default(),
        }));
        display.read_as_events_come();
        Ok(display)
    }

    pub(crate) fn shared(&self) -> &Shared {
        &self.0
    }

    /// Calls `changed` each time events come that change what a surface
    /// was told, its size among them.
    pub fn on_change(&self, changed: impl Fn() + 'static) {
        self.0.changed.borrow_mut().push(Box::new(changed));
    }

    /// Sends what was asked for.
    pub fn flush(&self) {
        if let Err(error) = self.0.connection.flush() {
            tracing::warn!("cannot reach the compositor: {error}");
        }
    }

    /// Waits for the compositor to answer all asked so far, taking its
    /// events on the way.
    pub fn roundtrip(&self) {
        let result = {
            let mut heard = self.0.heard.borrow_mut();
            self.0.queue.borrow_mut().roundtrip(&mut heard)
        };
        if let Err(error) = result {
            tracing::warn!("the compositor did not answer: {error}");
        }
        self.tell();
    }

    fn read_as_events_come(&self) {
        let fd = self.0.connection.backend().poll_fd().as_raw_fd();
        // Run only on this thread, by the context it is attached to.
        let weak = glib::thread_guard::ThreadGuard::new(Rc::downgrade(&self.0));
        let source = glib_unix::fd_source_new(
            fd,
            glib::IOCondition::IN,
            Some("wayland"),
            glib::Priority::DEFAULT,
            move |_, condition| {
                let Some(shared) = weak.get_ref().upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if condition.intersects(glib::IOCondition::HUP | glib::IOCondition::ERR) {
                    tracing::error!("lost the compositor");
                    return glib::ControlFlow::Break;
                }
                Self(shared).read();
                glib::ControlFlow::Continue
            },
        );
        source.attach(Some(&glib::MainContext::ref_thread_default()));
    }

    fn read(&self) {
        {
            let mut queue = self.0.queue.borrow_mut();
            if let Some(guard) = queue.prepare_read()
                && let Err(error) = guard.read()
                && !matches!(&error, WaylandError::Io(io)
                    if io.kind() == std::io::ErrorKind::WouldBlock)
            {
                tracing::warn!("cannot read from the compositor: {error}");
            }
            let mut heard = self.0.heard.borrow_mut();
            if let Err(error) = queue.dispatch_pending(&mut heard) {
                tracing::warn!("cannot take the compositor's events: {error}");
            }
        }
        self.flush();
        self.tell();
    }

    fn tell(&self) {
        if std::mem::take(&mut self.0.heard.borrow_mut().changed) {
            for changed in self.0.changed.borrow().iter() {
                changed();
            }
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Heard {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

wayland_client::delegate_noop!(Heard: ignore WlCompositor);
wayland_client::delegate_noop!(Heard: ignore ZwlrLayerShellV1);
wayland_client::delegate_noop!(Heard: ignore MeridianCanvasManagerV1);
