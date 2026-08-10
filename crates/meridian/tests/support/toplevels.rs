//! Clients listing the windows, as panels and docks do: through
//! ext-foreign-toplevel-list, and through wlr-foreign-toplevel-management,
//! which also asks things of them.

use std::{
    collections::HashMap,
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, mpsc::Sender},
};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::ObjectId,
    event_created_child,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{wl_output::WlOutput, wl_registry, wl_seat::WlSeat},
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

use super::heard::{Listener, Running};

fn start<C: Dispatch<wl_registry::WlRegistry, GlobalListContents> + 'static>(
    stream: &UnixStream,
    bind: impl FnOnce(&GlobalList, &QueueHandle<C>),
) -> (Connection, EventQueue<C>) {
    let connection = Connection::from_socket(stream.try_clone().expect("a handle on the stream"))
        .expect("a connection");
    let (globals, queue) = registry_queue_init::<C>(&connection).expect("the globals");
    bind(&globals, &queue.handle());
    (connection, queue)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listed {
    Toplevel {
        identifier: String,
        app_id: String,
        title: String,
    },
    Closed {
        identifier: String,
    },
}

/// A client of ext-foreign-toplevel-list, hearing each window as its
/// details are complete.
pub fn list(stream: UnixStream) -> Running<Listed> {
    let (_connection, mut queue) = start::<Lister>(&stream, |globals, handle| {
        let _: ExtForeignToplevelListV1 = globals
            .bind(handle, 1..=1, ())
            .expect("ext_foreign_toplevel_list_v1");
    });
    Running::spawn(stream, move |_, heard| {
        let mut lister = Lister {
            heard,
            toplevels: HashMap::new(),
        };
        while queue.blocking_dispatch(&mut lister).is_ok() {}
    })
}

struct Lister {
    heard: Sender<Listed>,
    toplevels: HashMap<ObjectId, (String, String, String)>,
}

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

impl Dispatch<ExtForeignToplevelListV1, ()> for Lister {
    fn event(
        _: &mut Self,
        _: &ExtForeignToplevelListV1,
        _: ext_foreign_toplevel_list_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(Lister, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for Lister {
    fn event(
        lister: &mut Self,
        handle: &ExtForeignToplevelHandleV1,
        event: ext_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_foreign_toplevel_handle_v1::Event;
        let (identifier, app_id, title) = lister.toplevels.entry(handle.id()).or_default();
        match event {
            Event::Identifier { identifier: given } => *identifier = given,
            Event::AppId { app_id: given } => *app_id = given,
            Event::Title { title: given } => *title = given,
            Event::Done => {
                let _ = lister.heard.send(Listed::Toplevel {
                    identifier: identifier.clone(),
                    app_id: app_id.clone(),
                    title: title.clone(),
                });
            }
            Event::Closed => {
                let identifier = identifier.clone();
                lister.toplevels.remove(&handle.id());
                handle.destroy();
                let _ = lister.heard.send(Listed::Closed { identifier });
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct States {
    pub activated: bool,
    pub maximized: bool,
    pub minimized: bool,
    pub fullscreen: bool,
}

/// A window as a dock knows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Toplevel {
    pub app_id: String,
    pub title: String,
    pub states: States,
    /// How many outputs it is on.
    pub outputs: usize,
    /// The title of the window it belongs to.
    pub parent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Told {
    Toplevel(Toplevel),
    Closed { app_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    Activate,
    Minimize,
    Unminimize,
    Maximize,
    Unmaximize,
    Fullscreen,
    Unfullscreen,
    Close,
}

/// A client of wlr-foreign-toplevel-management, as a dock is.
pub struct Dock {
    running: Running<Told>,
    connection: Connection,
    seat: WlSeat,
    handles: Arc<Mutex<Vec<(String, ZwlrForeignToplevelHandleV1)>>>,
}

impl Dock {
    pub fn new(stream: UnixStream) -> Self {
        let mut seat = None;
        let (connection, mut queue) = start::<Docked>(&stream, |globals, handle| {
            let _: ZwlrForeignToplevelManagerV1 = globals
                .bind(handle, 1..=3, ())
                .expect("zwlr_foreign_toplevel_manager_v1");
            seat = Some(globals.bind(handle, 1..=9, ()).expect("wl_seat"));
            // Only the outputs a client knows of are told it.
            for output in globals.contents().clone_list() {
                if output.interface == "wl_output" {
                    let _: WlOutput = globals.registry().bind(output.name, 1, handle, ());
                }
            }
        });
        let handles = Arc::new(Mutex::new(Vec::new()));
        let shared = Arc::clone(&handles);
        let running = Running::spawn(stream, move |_, heard| {
            let mut docked = Docked {
                heard,
                handles: shared,
                toplevels: HashMap::new(),
            };
            while queue.blocking_dispatch(&mut docked).is_ok() {}
        });
        Self {
            running,
            connection,
            seat: seat.expect("wl_seat"),
            handles,
        }
    }

    pub fn heard(&self) -> &Listener<Told> {
        self.running.heard()
    }

    /// Asks something of the window with this app id.
    #[track_caller]
    pub fn ask(&self, app_id: &str, ask: Ask) {
        let handles = self.handles.lock().unwrap();
        let (_, handle) = handles
            .iter()
            .find(|(listed, _)| listed == app_id)
            .unwrap_or_else(|| panic!("the dock has no window {app_id}"));
        match ask {
            Ask::Activate => handle.activate(&self.seat),
            Ask::Minimize => handle.set_minimized(),
            Ask::Unminimize => handle.unset_minimized(),
            Ask::Maximize => handle.set_maximized(),
            Ask::Unmaximize => handle.unset_maximized(),
            Ask::Fullscreen => handle.set_fullscreen(None),
            Ask::Unfullscreen => handle.unset_fullscreen(),
            Ask::Close => handle.close(),
        }
        self.connection.flush().expect("the request sent");
    }
}

struct Docked {
    heard: Sender<Told>,
    handles: Arc<Mutex<Vec<(String, ZwlrForeignToplevelHandleV1)>>>,
    toplevels: HashMap<ObjectId, Toplevel>,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Docked {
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

impl Dispatch<WlSeat, ()> for Docked {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: <WlSeat as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlOutput, ()> for Docked {
    fn event(
        _: &mut Self,
        _: &WlOutput,
        _: <WlOutput as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for Docked {
    fn event(
        _: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        _: zwlr_foreign_toplevel_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }

    event_created_child!(Docked, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for Docked {
    fn event(
        docked: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::{Event, State};
        let toplevel = docked.toplevels.entry(handle.id()).or_default();
        match event {
            Event::Title { title } => toplevel.title = title,
            Event::Parent { parent } => {
                let parent = parent.map(|parent| parent.id());
                let title = parent
                    .and_then(|parent| docked.toplevels.get(&parent))
                    .map(|parent| parent.title.clone());
                docked.toplevels.entry(handle.id()).or_default().parent = title;
            }
            Event::AppId { app_id } => {
                toplevel.app_id.clone_from(&app_id);
                let mut handles = docked.handles.lock().unwrap();
                handles.retain(|(_, known)| known != handle);
                handles.push((app_id, handle.clone()));
            }
            Event::State { state } => {
                let flags = state
                    .chunks_exact(4)
                    .map(|flag| u32::from_ne_bytes(flag.try_into().unwrap()));
                toplevel.states = States::default();
                for flag in flags {
                    match WEnum::<State>::from(flag) {
                        WEnum::Value(State::Activated) => toplevel.states.activated = true,
                        WEnum::Value(State::Maximized) => toplevel.states.maximized = true,
                        WEnum::Value(State::Minimized) => toplevel.states.minimized = true,
                        WEnum::Value(State::Fullscreen) => toplevel.states.fullscreen = true,
                        _ => {}
                    }
                }
            }
            Event::OutputEnter { .. } => toplevel.outputs += 1,
            Event::OutputLeave { .. } => toplevel.outputs -= 1,
            Event::Done => {
                let _ = docked.heard.send(Told::Toplevel(toplevel.clone()));
            }
            Event::Closed => {
                let app_id = std::mem::take(&mut toplevel.app_id);
                docked.toplevels.remove(&handle.id());
                docked
                    .handles
                    .lock()
                    .unwrap()
                    .retain(|(_, known)| known != handle);
                handle.destroy();
                let _ = docked.heard.send(Told::Closed { app_id });
            }
            _ => {}
        }
    }
}
