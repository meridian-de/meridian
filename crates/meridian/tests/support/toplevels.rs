//! Clients listing the windows, as panels and docks do: through
//! ext-foreign-toplevel-list, and through wlr-foreign-toplevel-management,
//! which also asks things of them.

use std::{
    collections::HashMap,
    fs::File,
    io::Write,
    os::{
        fd::AsFd,
        unix::{fs::FileExt, net::UnixStream},
    },
    sync::{Arc, Mutex, mpsc::Sender},
    time::{Duration, Instant},
};

use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::ObjectId,
    event_created_child,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer, wl_compositor::WlCompositor, wl_output::WlOutput, wl_registry,
        wl_seat::WlSeat, wl_shm, wl_shm_pool::WlShmPool, wl_surface::WlSurface,
    },
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};

use gbm::{BufferObject, BufferObjectFlags, Device as GbmDevice, Format as GbmFormat};
use meridian::control::{Switch, WindowInfo};

use super::{
    Session, Solid, close_to,
    heard::{Listener, Running},
    solid::render_node,
    wait_until,
};

mod protocols {
    #![allow(
        clippy::wildcard_imports,
        reason = "wayland-scanner's code needs the interfaces in scope, where an expect is never fulfilled"
    )]

    pub mod window_boxes {
        use wayland_client;
        use wayland_protocols_wlr::foreign_toplevel::v1::client::*;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            use wayland_protocols_wlr::foreign_toplevel::v1::client::__interfaces::*;
            wayland_scanner::generate_interfaces!("../../protocols/meridian-window-boxes-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("../../protocols/meridian-window-boxes-v1.xml");
    }

    pub mod window_icons {
        use wayland_client;
        use wayland_protocols_wlr::foreign_toplevel::v1::client::*;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            use wayland_protocols_wlr::foreign_toplevel::v1::client::__interfaces::*;
            wayland_scanner::generate_interfaces!("../../protocols/meridian-window-icons-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("../../protocols/meridian-window-icons-v1.xml");
    }
}

use protocols::{
    window_boxes::{
        meridian_window_box_v1::{self, MeridianWindowBoxV1},
        meridian_window_boxes_v1::MeridianWindowBoxesV1,
    },
    window_icons::{
        meridian_window_icon_v1::{self, MeridianWindowIconV1},
        meridian_window_icons_v1::MeridianWindowIconsV1,
    },
};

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
    /// The list will tell of no more windows.
    Finished,
}

/// A client of ext-foreign-toplevel-list, hearing each window as its
/// details are complete.
pub fn list(stream: UnixStream) -> Running<Listed> {
    listing(stream, false)
}

/// As [`list`], asking the list to stop right after binding it.
pub fn stopped_list(stream: UnixStream) -> Running<Listed> {
    listing(stream, true)
}

fn listing(stream: UnixStream, stopped: bool) -> Running<Listed> {
    let (_connection, mut queue) = start::<Lister>(&stream, |globals, handle| {
        let list: ExtForeignToplevelListV1 = globals
            .bind(handle, 1..=1, ())
            .expect("ext_foreign_toplevel_list_v1");
        if stopped {
            list.stop();
        }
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
        lister: &mut Self,
        _: &ExtForeignToplevelListV1,
        event: ext_foreign_toplevel_list_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Finished = event {
            let _ = lister.heard.send(Listed::Finished);
        }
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
    Closed {
        app_id: String,
    },
    /// Where a window is: x, y, width and height.
    Box {
        app_id: String,
        frame: (i32, i32, i32, i32),
    },
    /// How round a window's corners are.
    Corners {
        app_id: String,
        radius: i32,
    },
    /// Whether a window is tiled.
    Tiled {
        app_id: String,
        tiled: bool,
    },
    /// A window's ext-foreign-toplevel-list identifier.
    Identifier {
        app_id: String,
        identifier: String,
    },
    /// The output and the name of the workspace a window is on.
    Workspace {
        app_id: String,
        output: String,
        name: String,
    },
    Icon {
        app_id: String,
        name: Option<String>,
        image: Option<Picture>,
    },
    /// Whether a window waits to be focused, having asked to be raised by
    /// itself.
    Attention {
        app_id: String,
        wanted: bool,
    },
    /// A picture of a window as it was minimized.
    Preview {
        app_id: String,
        picture: Picture,
    },
    /// A minimized window drawn anew into a buffer on the GPU, which goes
    /// by that index.
    Live {
        app_id: String,
        picture: Picture,
        buffer: u32,
    },
}

/// A picture handed over: its size, and the ARGB of its middle pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub middle: u32,
    /// Near the left end of the top, where a titlebar is.
    pub top_left: u32,
}

impl Picture {
    fn read(fd: std::os::fd::OwnedFd, width: u32, height: u32, stride: u32) -> Self {
        let file = File::from(fd);
        Self::of(width, height, |x, y| {
            let mut pixel = [0; 4];
            file.read_exact_at(&mut pixel, u64::from(y * stride + x * 4))
                .expect("the picture read");
            u32::from_le_bytes(pixel)
        })
    }

    fn map(object: &BufferObject<()>) -> Self {
        let (width, height) = (object.width(), object.height());
        object
            .map(0, 0, width, height, |mapped| {
                let stride = mapped.stride();
                let bytes = mapped.buffer();
                Self::of(width, height, |x, y| {
                    let at = (y * stride + x * 4) as usize;
                    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("a pixel"))
                })
            })
            .expect("the buffer mapped")
    }

    fn of(width: u32, height: u32, pixel: impl Fn(u32, u32) -> u32) -> Self {
        Self {
            width,
            height,
            middle: pixel(width / 2, height / 2),
            top_left: pixel(width / 8, 4),
        }
    }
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
    bar: Option<WlSurface>,
}

/// How tall a dock's bar is.
pub const BAR: i32 = 48;

impl Dock {
    pub fn new(stream: UnixStream) -> Self {
        Self::start(stream, false)
    }

    /// A dock with a bar along the bottom to show icons on.
    pub fn with_bar(stream: UnixStream) -> Self {
        Self::start(stream, true)
    }

    fn start(stream: UnixStream, bar: bool) -> Self {
        let mut seat = None;
        let (mut boxes, mut icons) = (None, None);
        let mut shown = None;
        let (connection, mut queue) = start::<Docked>(&stream, |globals, handle| {
            let _: ZwlrForeignToplevelManagerV1 = globals
                .bind(handle, 1..=3, ())
                .expect("zwlr_foreign_toplevel_manager_v1");
            seat = Some(globals.bind(handle, 1..=9, ()).expect("wl_seat"));
            boxes = globals.bind(handle, 1..=5, ()).ok();
            icons = globals.bind(handle, 1..=4, ()).ok();
            if bar {
                let compositor: WlCompositor =
                    globals.bind(handle, 4..=6, ()).expect("wl_compositor");
                let shm: wl_shm::WlShm = globals.bind(handle, 1..=1, ()).expect("wl_shm");
                let layers: ZwlrLayerShellV1 = globals
                    .bind(handle, 1..=4, ())
                    .expect("zwlr_layer_shell_v1");
                let surface = compositor.create_surface(handle, ());
                let layer = layers.get_layer_surface(
                    &surface,
                    None,
                    zwlr_layer_shell_v1::Layer::Top,
                    "dock".to_owned(),
                    handle,
                    (),
                );
                layer.set_anchor(
                    zwlr_layer_surface_v1::Anchor::Bottom
                        | zwlr_layer_surface_v1::Anchor::Left
                        | zwlr_layer_surface_v1::Anchor::Right,
                );
                layer.set_size(0, BAR.unsigned_abs());
                layer.set_exclusive_zone(BAR);
                surface.commit();
                shown = Some((surface, shm));
            }
            // Only the outputs a client knows of are told it.
            for output in globals.contents().clone_list() {
                if output.interface == "wl_output" {
                    let _: WlOutput = globals.registry().bind(output.name, 1, handle, ());
                }
            }
        });
        let handles = Arc::new(Mutex::new(Vec::new()));
        let shared = Arc::clone(&handles);
        let bar_surface = shown.as_ref().map(|(surface, _)| surface.clone());
        let bar_drawn = shown;
        let running = Running::spawn(stream, move |_, heard| {
            let mut docked = Docked {
                heard,
                handles: shared,
                toplevels: HashMap::new(),
                boxes,
                icons,
                pending_icons: HashMap::new(),
                gpu: None,
                picture_buffers: HashMap::new(),
                bar: bar_drawn,
            };
            while queue.blocking_dispatch(&mut docked).is_ok() {}
        });
        Self {
            running,
            connection,
            seat: seat.expect("wl_seat"),
            handles,
            bar: bar_surface,
        }
    }

    /// Shows the icon of the window with this app id at a place on the bar.
    #[track_caller]
    pub fn show_icon(&self, app_id: &str, (x, y, width, height): (i32, i32, i32, i32)) {
        let bar = self.bar.as_ref().expect("a dock with a bar");
        let handles = self.handles.lock().unwrap();
        let (_, handle) = handles
            .iter()
            .find(|(listed, _)| listed == app_id)
            .unwrap_or_else(|| panic!("the dock has no window {app_id}"));
        handle.set_rectangle(bar, x, y, width, height);
        self.connection.flush().expect("the request sent");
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
    boxes: Option<MeridianWindowBoxesV1>,
    icons: Option<MeridianWindowIconsV1>,
    pending_icons: HashMap<ObjectId, (Option<String>, Option<Picture>)>,
    gpu: Option<GbmDevice<File>>,
    picture_buffers: HashMap<u32, BufferObject<()>>,
    bar: Option<(WlSurface, wl_shm::WlShm)>,
}

impl Docked {
    fn app_id(&self, handle: &ObjectId) -> String {
        self.toplevels
            .get(handle)
            .map(|toplevel| toplevel.app_id.clone())
            .unwrap_or_default()
    }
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
        queue: &QueueHandle<Self>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::{Event, State};
        if !docked.toplevels.contains_key(&handle.id()) {
            if let Some(boxes) = &docked.boxes {
                boxes.get_box(handle, queue, handle.id());
            }
            if let Some(icons) = &docked.icons {
                icons.get_icon(handle, queue, handle.id());
            }
        }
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

impl Dispatch<MeridianWindowBoxesV1, ()> for Docked {
    fn event(
        _: &mut Self,
        _: &MeridianWindowBoxesV1,
        _: <MeridianWindowBoxesV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<MeridianWindowBoxV1, ObjectId> for Docked {
    fn event(
        docked: &mut Self,
        _: &MeridianWindowBoxV1,
        event: meridian_window_box_v1::Event,
        handle: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let app_id = docked.app_id(handle);
        let told = match event {
            meridian_window_box_v1::Event::Box {
                x,
                y,
                width,
                height,
            } => Told::Box {
                app_id,
                frame: (x, y, width, height),
            },
            meridian_window_box_v1::Event::Corners { radius } => Told::Corners { app_id, radius },
            meridian_window_box_v1::Event::Tiled { tiled } => Told::Tiled {
                app_id,
                tiled: tiled != 0,
            },
            meridian_window_box_v1::Event::Identifier { identifier } => {
                Told::Identifier { app_id, identifier }
            }
            meridian_window_box_v1::Event::Workspace { output, name } => Told::Workspace {
                app_id,
                output,
                name,
            },
        };
        let _ = docked.heard.send(told);
    }
}

impl Dispatch<MeridianWindowIconsV1, ()> for Docked {
    fn event(
        _: &mut Self,
        _: &MeridianWindowIconsV1,
        _: <MeridianWindowIconsV1 as Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<MeridianWindowIconV1, ObjectId> for Docked {
    fn event(
        docked: &mut Self,
        icon: &MeridianWindowIconV1,
        event: meridian_window_icon_v1::Event,
        handle: &ObjectId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use meridian_window_icon_v1::Event;
        let pending = docked.pending_icons.entry(handle.clone()).or_default();
        match event {
            Event::Name { name } => pending.0 = Some(name),
            Event::Image {
                fd,
                width,
                height,
                stride,
            } => pending.1 = Some(Picture::read(fd, width, height, stride)),
            Event::Done => {
                let (name, image) = docked.pending_icons.remove(handle).unwrap_or_default();
                let app_id = docked.app_id(handle);
                let _ = docked.heard.send(Told::Icon {
                    app_id,
                    name,
                    image,
                });
            }
            Event::Attention { wanted } => {
                let app_id = docked.app_id(handle);
                let _ = docked.heard.send(Told::Attention {
                    app_id,
                    wanted: wanted != 0,
                });
            }
            Event::Preview {
                fd,
                width,
                height,
                stride,
            } => {
                let app_id = docked.app_id(handle);
                let _ = docked.heard.send(Told::Preview {
                    app_id,
                    picture: Picture::read(fd, width, height, stride),
                });
            }
            Event::PictureBuffer {
                index,
                fd,
                width,
                height,
                format,
                modifier_hi,
                modifier_lo,
                stride,
                offset,
            } => {
                assert_eq!(format, GbmFormat::Argb8888 as u32);
                assert_eq!((modifier_hi, modifier_lo, offset), (0, 0, 0), "not linear");
                let object = docked
                    .gpu
                    .get_or_insert_with(render_node)
                    .import_buffer_object_from_dma_buf(
                        fd.as_fd(),
                        width,
                        height,
                        stride,
                        GbmFormat::Argb8888,
                        BufferObjectFlags::RENDERING,
                    )
                    .expect("the buffer imported");
                docked.picture_buffers.insert(index, object);
            }
            Event::Picture { index } => {
                let picture = Picture::map(&docked.picture_buffers[&index]);
                icon.release(index);
                let app_id = docked.app_id(handle);
                let _ = docked.heard.send(Told::Live {
                    app_id,
                    picture,
                    buffer: index,
                });
            }
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for Docked {
    fn event(
        docked: &mut Self,
        layer: &ZwlrLayerSurfaceV1,
        event: zwlr_layer_surface_v1::Event,
        (): &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        let zwlr_layer_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        else {
            return;
        };
        layer.ack_configure(serial);
        let Some((surface, shm)) = &docked.bar else {
            return;
        };
        let (width, height) = (
            i32::try_from(width).unwrap().max(1),
            i32::try_from(height).unwrap().max(1),
        );
        let pixels: Vec<u8> = (0..width * height)
            .flat_map(|_| 0xFF20_2020_u32.to_le_bytes())
            .collect();
        let mut file = tempfile::tempfile().expect("a file for shared memory");
        file.write_all(&pixels).expect("pixels written");
        let pool = shm.create_pool(file.as_fd(), width * height * 4, queue, ());
        let buffer = pool.create_buffer(
            0,
            width,
            height,
            width * 4,
            wl_shm::Format::Argb8888,
            queue,
            (),
        );
        pool.destroy();
        surface.attach(Some(&buffer), 0, 0);
        surface.commit();
    }
}

macro_rules! ignored_by_the_dock {
    ($($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for Docked {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignored_by_the_dock!(
    WlCompositor,
    WlSurface,
    wl_shm::WlShm,
    WlShmPool,
    WlBuffer,
    ZwlrLayerShellV1,
);

/// A window over a dock's bar, its icon shown on the bar below it.
pub struct Iconic {
    pub window: WindowInfo,
    pub dock: Dock,
    pub client: Running,
}

impl Iconic {
    pub fn new(session: &Session, color: u32) -> Self {
        let dock = Dock::with_bar(session.connect());
        let (client, window) = session.open_window(Solid::new("iconic", color));
        wait_until(
            || {
                dock.handles
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(id, _)| id == "iconic")
            },
            "the dock told of the window",
        );
        dock.show_icon("iconic", (100, 4, 40, 40));
        wait_until(
            || session.window(window.id).icon.is_some(),
            "the icon's place",
        );
        Self {
            window,
            dock,
            client,
        }
    }

    /// Minimizes the window or brings it back, and whether it is seen bent
    /// on the way: the top of what it shows as wide as ever while further
    /// down it has narrowed.
    pub fn seen_bent(&self, session: &Session, minimize: bool, color: [u8; 3]) -> bool {
        const TITLEBAR: i32 = 40;
        let window = &self.window;
        let (top, bottom) = (window.y + TITLEBAR + 10, window.y + window.height - 10);
        let switch = if minimize { Switch::On } else { Switch::Off };
        session.minimize(window.id, switch);
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            let shot = session.screenshot();
            let (width, _) = session.size;
            let across = |y: i32| {
                (0..width)
                    .filter(|&x| close_to(shot.pixel(x, y), color))
                    .count()
            };
            let (top, bottom) = (across(top), across(bottom));
            let full = usize::try_from(window.width - 4).unwrap();
            if top >= full && bottom > 0 && bottom + 40 < full {
                return true;
            }
        }
        false
    }
}
