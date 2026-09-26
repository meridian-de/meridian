//! The shell's part of GTK's own connection to the compositor: every window
//! in the session, where it is and the icon it set, the workspaces, and the
//! glass and idle inhibitors that go on the shell's own surfaces, which is
//! why it has to be GTK's connection and not one of its own.
//!
//! What the compositor sends for this module goes to a queue of its own. GDK
//! and Mesa read the socket too, and whichever of them reads also takes this
//! queue's events off it, so a thread takes part in every read the way
//! libwayland lets several readers share one socket, and moves them on to the
//! queue, which wakes the main loop to dispatch them.

use gtk::gdk;
use std::{
    cell::RefCell,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::fs::FileExt,
    },
    rc::{Rc, Weak},
    sync::Arc,
    task::Poll,
    thread,
};

use gdk_wayland::prelude::*;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::WaylandError,
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry::WlRegistry, wl_seat::WlSeat, wl_surface::WlSurface},
};
use wayland_protocols::{
    ext::workspace::v1::client::{
        ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1},
        ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1},
        ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
    },
    wp::idle_inhibit::zv1::client::{
        zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
        zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
    },
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

use crate::{
    LOG_DOMAIN,
    protocols::{
        glass::{
            meridian_glass_manager_v1::MeridianGlassManagerV1, meridian_glass_v1::MeridianGlassV1,
        },
        window_boxes::{
            meridian_window_box_v1::{self, MeridianWindowBoxV1},
            meridian_window_boxes_v1::MeridianWindowBoxesV1,
        },
        window_icons::{
            meridian_window_icon_v1::{self, MeridianWindowIconV1},
            meridian_window_icons_v1::MeridianWindowIconsV1,
        },
    },
};

/// A box in layout or surface coordinates.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn intersects(&self, other: &Self) -> bool {
        self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }
}

/// A window, as the shell sees it.
#[derive(Debug, Clone)]
pub struct Window {
    /// The same for as long as the window is open.
    pub id: u32,
    pub title: String,
    pub app_id: String,
    pub activated: bool,
    pub minimized: bool,
    /// Higher for windows that had the focus more recently; 0 for one that
    /// has not had it since the shell started.
    pub last_active: u64,
    /// Its frame in layout coordinates, once the compositor has said.
    pub frame: Option<Rect>,
    /// How round its corners are in the layout, 0 while they are square.
    pub corners: i32,
    /// The icon it set for itself: a name from the icon theme, an image,
    /// both or neither.
    pub icon_name: Option<String>,
    pub icon_image: Option<gdk::Texture>,
    /// How it looked when it was last minimized, or how it looks now when
    /// the compositor keeps minimized windows drawing.
    pub preview: Option<gdk::Texture>,
}

struct Toplevel {
    window: Window,
    handle: ZwlrForeignToplevelHandleV1,
    frame_watch: Option<MeridianWindowBoxV1>,
    icon_watch: Option<MeridianWindowIconV1>,
    pending_icon_name: Option<String>,
    pending_icon_image: Option<gdk::Texture>,
    picture_buffers: Vec<(u32, Arc<PictureBuffer>)>,
    complete: bool,
}

struct PictureBuffer {
    fd: OwnedFd,
    width: i32,
    height: i32,
    fourcc: u32,
    modifier: u64,
    stride: u32,
    offset: u32,
}

#[derive(Debug, Clone)]
pub struct Workspace {
    pub name: String,
    /// Where it is in the row, which they are shown in the order of.
    pub position: u32,
    pub active: bool,
    handle: ExtWorkspaceHandleV1,
}

impl PartialEq for Workspace {
    fn eq(&self, other: &Self) -> bool {
        self.handle == other.handle
    }
}

/// What changed since listeners last heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Windows came, went or changed.
    Windows,
    /// Windows moved, which changes nothing else about them.
    Moved,
    /// Minimized windows were pictured again, which changes nothing else
    /// about them.
    Pictures,
    Workspaces,
}

#[derive(Default)]
struct Changes {
    windows: bool,
    moved: bool,
    pictures: bool,
    workspaces: bool,
}

struct State {
    handle: QueueHandle<State>,
    boxes: Option<MeridianWindowBoxesV1>,
    icons: Option<MeridianWindowIconsV1>,
    toplevels: Vec<Toplevel>,
    workspaces: Vec<Workspace>,
    next_id: u32,
    activations: u64,
    changes: Changes,
}

type Listener = Rc<dyn Fn(Change)>;

/// What [`Wayland::connect_changed`] gives to stop listening with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListenerId(u64);

pub struct Wayland {
    connection: Connection,
    queue: RefCell<EventQueue<State>>,
    state: RefCell<State>,
    seat: Option<WlSeat>,
    manager: Option<ZwlrForeignToplevelManagerV1>,
    workspace_manager: Option<ExtWorkspaceManagerV1>,
    glass: Option<MeridianGlassManagerV1>,
    idle_inhibit: Option<ZwpIdleInhibitManagerV1>,
    listeners: RefCell<Vec<(ListenerId, Listener)>>,
    next_listener: std::cell::Cell<u64>,
}

impl Wayland {
    /// Binds what the shell uses of the compositor on GTK's connection to
    /// `display`; none when it is not a Wayland display.
    pub fn new(display: &gdk::Display) -> Option<Rc<Self>> {
        let display = display.downcast_ref::<gdk_wayland::WaylandDisplay>()?;
        let backend = display.wl_display()?.backend().upgrade()?;
        let connection = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<State>(&connection)
            .inspect_err(|error| {
                glib::g_warning!(LOG_DOMAIN, "cannot list the compositor's globals: {error}");
            })
            .ok()?;
        let handle = queue.handle();
        let state = State {
            handle: handle.clone(),
            boxes: globals.bind(&handle, 1..=2, ()).ok(),
            icons: globals.bind(&handle, 1..=3, ()).ok(),
            toplevels: Vec::new(),
            workspaces: Vec::new(),
            next_id: 1,
            activations: 0,
            changes: Changes::default(),
        };
        let seat = display
            .default_seat()
            .and_downcast::<gdk_wayland::WaylandSeat>()
            .and_then(|seat| seat.wl_seat());
        let wayland = Rc::new(Self {
            manager: globals.bind(&handle, 1..=3, ()).ok(),
            workspace_manager: globals.bind(&handle, 1..=1, ()).ok(),
            glass: globals.bind(&handle, 1..=1, ()).ok(),
            idle_inhibit: globals.bind(&handle, 1..=1, ()).ok(),
            connection,
            queue: RefCell::new(queue),
            state: RefCell::new(state),
            seat,
            listeners: RefCell::default(),
            next_listener: std::cell::Cell::new(0),
        });
        wayland.flush();
        read_in_background(wayland.connection.clone());
        dispatch_as_events_come(&wayland);
        Some(wayland)
    }

    /// Whether the compositor lets the shell list and manage windows.
    pub fn manages_windows(&self) -> bool {
        self.manager.is_some()
    }

    pub fn has_workspaces(&self) -> bool {
        self.workspace_manager.is_some()
    }

    /// Runs `listener` after each batch of changes the compositor sends.
    pub fn connect_changed(&self, listener: impl Fn(Change) + 'static) -> ListenerId {
        let id = ListenerId(self.next_listener.get());
        self.next_listener.set(id.0 + 1);
        self.listeners.borrow_mut().push((id, Rc::new(listener)));
        id
    }

    pub fn disconnect(&self, id: ListenerId) {
        self.listeners.borrow_mut().retain(|(kept, _)| *kept != id);
    }

    /// Every window the compositor has described, oldest first.
    pub fn windows(&self) -> Vec<Window> {
        self.state
            .borrow()
            .toplevels
            .iter()
            .filter(|toplevel| toplevel.complete)
            .map(|toplevel| toplevel.window.clone())
            .collect()
    }

    pub fn window(&self, id: u32) -> Option<Window> {
        self.state
            .borrow()
            .toplevels
            .iter()
            .find(|toplevel| toplevel.complete && toplevel.window.id == id)
            .map(|toplevel| toplevel.window.clone())
    }

    pub fn activate(&self, id: u32) {
        if let Some(seat) = &self.seat {
            self.with_handle(id, |handle| handle.activate(seat));
        }
    }

    pub fn close(&self, id: u32) {
        self.with_handle(id, ZwlrForeignToplevelHandleV1::close);
    }

    /// Where the window is shown on one of the shell's surfaces, which is
    /// where it minimizes to.
    pub fn set_rectangle(&self, id: u32, surface: &WlSurface, rect: Rect) {
        self.with_handle(id, |handle| {
            handle.set_rectangle(surface, rect.x, rect.y, rect.width, rect.height);
        });
    }

    fn with_handle(&self, id: u32, request: impl FnOnce(&ZwlrForeignToplevelHandleV1)) {
        let state = self.state.borrow();
        if let Some(toplevel) = state
            .toplevels
            .iter()
            .find(|toplevel| toplevel.window.id == id)
        {
            request(&toplevel.handle);
        }
        drop(state);
        self.flush();
    }

    /// The workspaces in their order.
    pub fn workspaces(&self) -> Vec<Workspace> {
        let mut workspaces = self.state.borrow().workspaces.clone();
        workspaces.sort_by_key(|workspace| workspace.position);
        workspaces
    }

    pub fn activate_workspace(&self, workspace: &Workspace) {
        if let Some(manager) = &self.workspace_manager {
            workspace.handle.activate();
            manager.commit();
            self.flush();
        }
    }

    /// Glass for `surface`, when the compositor draws it.
    pub fn glass(&self, surface: &WlSurface) -> Option<MeridianGlassV1> {
        let glass = self
            .glass
            .as_ref()?
            .get_glass(surface, &self.state.borrow().handle, ());
        Some(glass)
    }

    pub fn has_glass(&self) -> bool {
        self.glass.is_some()
    }

    /// Keeps the session from going idle while `surface` is shown.
    pub fn inhibit_idle(&self, surface: &WlSurface) -> Option<ZwpIdleInhibitorV1> {
        let inhibitor =
            self.idle_inhibit
                .as_ref()?
                .create_inhibitor(surface, &self.state.borrow().handle, ());
        self.flush();
        Some(inhibitor)
    }

    pub fn can_inhibit_idle(&self) -> bool {
        self.idle_inhibit.is_some()
    }

    /// Sends what was asked of the compositor.
    pub fn flush(&self) {
        if let Err(error) = self.connection.flush() {
            glib::g_warning!(LOG_DOMAIN, "cannot reach the compositor: {error}");
        }
    }

    fn announce(&self) {
        let changes = std::mem::take(&mut self.state.borrow_mut().changes);
        let listeners: Vec<Listener> = self
            .listeners
            .borrow()
            .iter()
            .map(|(_, listener)| Rc::clone(listener))
            .collect();
        for (changed, change) in [
            (changes.windows, Change::Windows),
            (changes.moved, Change::Moved),
            (changes.pictures, Change::Pictures),
            (changes.workspaces, Change::Workspaces),
        ] {
            if changed {
                for listener in &listeners {
                    listener(change);
                }
            }
        }
    }
}

/// Takes part in every read of the socket, so that events for this queue
/// are moved on to it whoever read them.
fn read_in_background(connection: Connection) {
    let reading = thread::Builder::new()
        .name("wayland".to_owned())
        .spawn(move || {
            loop {
                let Some(guard) = connection.prepare_read() else {
                    // Another reader left events here already.
                    if connection.backend().dispatch_inner_queue().is_err() {
                        return;
                    }
                    continue;
                };
                let fd = guard.connection_fd();
                let mut fds = [rustix::event::PollFd::new(
                    &fd,
                    rustix::event::PollFlags::IN,
                )];
                if rustix::event::poll(&mut fds, None).is_err() {
                    continue;
                }
                match guard.read() {
                    Ok(_) => {}
                    Err(WaylandError::Io(error))
                        if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(_) => return,
                }
            }
        });
    if let Err(error) = reading {
        glib::g_critical!(LOG_DOMAIN, "cannot read from the compositor: {error}");
    }
}

fn dispatch_as_events_come(wayland: &Rc<Wayland>) {
    let weak: Weak<Wayland> = Rc::downgrade(wayland);
    glib::spawn_future_local(futures_util::future::poll_fn(move |context| {
        let Some(wayland) = weak.upgrade() else {
            return Poll::Ready(());
        };
        let polled = {
            let mut queue = wayland.queue.borrow_mut();
            let mut state = wayland.state.borrow_mut();
            queue.poll_dispatch_pending(context, &mut state)
        };
        wayland.announce();
        match polled {
            Poll::Ready(Err(error)) => {
                glib::g_critical!(LOG_DOMAIN, "lost the compositor: {error}");
                Poll::Ready(())
            }
            _ => Poll::Pending,
        }
    }));
}

fn live_texture(
    buffer: Arc<PictureBuffer>,
    release: impl FnOnce() + Send + 'static,
) -> Option<gdk::Texture> {
    let display = gdk::Display::default()?;
    let builder = gdk::DmabufTextureBuilder::new()
        .set_display(&display)
        .set_width(u32::try_from(buffer.width).ok()?)
        .set_height(u32::try_from(buffer.height).ok()?)
        .set_fourcc(buffer.fourcc)
        .set_modifier(buffer.modifier)
        .set_n_planes(1)
        .set_offset(0, buffer.offset)
        .set_stride(0, buffer.stride);
    // SAFETY: the descriptor stays open until GDK is done with the texture,
    // which the release function below holds it for.
    let builder = unsafe { builder.set_fd(0, buffer.fd.as_raw_fd()) };
    // SAFETY: GDK calls this once it no longer reads the descriptor, which
    // is closed only then.
    unsafe {
        builder.build_with_release_func(move || {
            release();
            drop(buffer);
        })
    }
    .inspect_err(|error| {
        glib::g_warning!(LOG_DOMAIN, "cannot show a live picture: {error}");
    })
    .ok()
}

fn read_texture(fd: OwnedFd, width: u32, height: u32, stride: u32) -> Option<gdk::Texture> {
    let file = std::fs::File::from(fd);
    let mut pixels = vec![0; stride as usize * height as usize];
    file.read_exact_at(&mut pixels, 0).ok()?;
    let texture = gdk::MemoryTexture::new(
        i32::try_from(width).ok()?,
        i32::try_from(height).ok()?,
        gdk::MemoryFormat::B8g8r8a8Premultiplied,
        &glib::Bytes::from_owned(pixels),
        stride as usize,
    );
    Some(texture.upcast())
}

impl State {
    fn toplevel(&mut self, handle: &ZwlrForeignToplevelHandleV1) -> Option<&mut Toplevel> {
        self.toplevels
            .iter_mut()
            .find(|toplevel| &toplevel.handle == handle)
    }

    fn add_toplevel(&mut self, handle: ZwlrForeignToplevelHandleV1) {
        let id = self.next_id;
        self.next_id += 1;
        let frame_watch = self
            .boxes
            .as_ref()
            .map(|boxes| boxes.get_box(&handle, &self.handle, id));
        let icon_watch = self
            .icons
            .as_ref()
            .map(|icons| icons.get_icon(&handle, &self.handle, id));
        self.toplevels.push(Toplevel {
            window: Window {
                id,
                title: String::new(),
                app_id: String::new(),
                activated: false,
                minimized: false,
                last_active: 0,
                frame: None,
                corners: 0,
                icon_name: None,
                icon_image: None,
                preview: None,
            },
            handle,
            frame_watch,
            icon_watch,
            pending_icon_name: None,
            pending_icon_image: None,
            picture_buffers: Vec::new(),
            complete: false,
        });
    }

    fn by_id(&mut self, id: u32) -> Option<&mut Toplevel> {
        self.toplevels
            .iter_mut()
            .find(|toplevel| toplevel.window.id == id)
    }

    fn workspace(&mut self, handle: &ExtWorkspaceHandleV1) -> Option<&mut Workspace> {
        self.workspaces
            .iter_mut()
            .find(|workspace| &workspace.handle == handle)
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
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

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } => {
                state.add_toplevel(toplevel);
            }
            zwlr_foreign_toplevel_manager_v1::Event::Finished => {
                state.toplevels.clear();
                state.changes.windows = true;
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::Event;
        if let Event::Closed = event {
            if let Some(index) = state
                .toplevels
                .iter()
                .position(|toplevel| &toplevel.handle == handle)
            {
                let toplevel = state.toplevels.remove(index);
                if let Some(watch) = toplevel.frame_watch {
                    watch.destroy();
                }
                if let Some(watch) = toplevel.icon_watch {
                    watch.destroy();
                }
            }
            handle.destroy();
            state.changes.windows = true;
            return;
        }
        let activations = state.activations;
        let Some(toplevel) = state.toplevel(handle) else {
            return;
        };
        let mut activated = false;
        let mut done = false;
        match event {
            Event::Title { title } => toplevel.window.title = title,
            Event::AppId { app_id } => toplevel.window.app_id = app_id,
            Event::State { state: states } => {
                let states: Vec<u32> = states
                    .chunks_exact(4)
                    .map(|bytes| u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
                    .collect();
                let has = |wanted: zwlr_foreign_toplevel_handle_v1::State| {
                    states.contains(&(wanted as u32))
                };
                let was_activated = toplevel.window.activated;
                toplevel.window.activated = has(zwlr_foreign_toplevel_handle_v1::State::Activated);
                toplevel.window.minimized = has(zwlr_foreign_toplevel_handle_v1::State::Minimized);
                if toplevel.window.activated && !was_activated {
                    toplevel.window.last_active = activations + 1;
                    activated = true;
                }
            }
            Event::Done => {
                toplevel.complete = true;
                done = true;
            }
            _ => {}
        }
        if activated {
            state.activations += 1;
        }
        state.changes.windows |= done;
    }
}

impl Dispatch<MeridianWindowBoxV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &MeridianWindowBoxV1,
        event: meridian_window_box_v1::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(toplevel) = state.by_id(*id) else {
            return;
        };
        match event {
            meridian_window_box_v1::Event::Box {
                x,
                y,
                width,
                height,
            } => {
                toplevel.window.frame = Some(Rect {
                    x,
                    y,
                    width,
                    height,
                });
            }
            meridian_window_box_v1::Event::Corners { radius } => toplevel.window.corners = radius,
        }
        let complete = toplevel.complete;
        state.changes.moved |= complete;
    }
}

impl Dispatch<MeridianWindowIconV1, u32> for State {
    fn event(
        state: &mut Self,
        watch: &MeridianWindowIconV1,
        event: meridian_window_icon_v1::Event,
        id: &u32,
        connection: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(toplevel) = state.by_id(*id) else {
            return;
        };
        let complete = toplevel.complete;
        let changed = match event {
            meridian_window_icon_v1::Event::Name { name } => {
                toplevel.pending_icon_name = Some(name);
                false
            }
            meridian_window_icon_v1::Event::Image {
                fd,
                width,
                height,
                stride,
            } => {
                toplevel.pending_icon_image = read_texture(fd, width, height, stride);
                false
            }
            meridian_window_icon_v1::Event::Preview {
                fd,
                width,
                height,
                stride,
            } => {
                toplevel.window.preview = read_texture(fd, width, height, stride);
                state.changes.pictures |= complete;
                false
            }
            meridian_window_icon_v1::Event::PictureBuffer {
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
                let (Ok(width), Ok(height)) = (i32::try_from(width), i32::try_from(height)) else {
                    return;
                };
                // Buffers of another size are not drawn into again.
                toplevel
                    .picture_buffers
                    .retain(|(_, buffer)| (buffer.width, buffer.height) == (width, height));
                let buffer = PictureBuffer {
                    fd,
                    width,
                    height,
                    fourcc: format,
                    modifier: u64::from(modifier_hi) << 32 | u64::from(modifier_lo),
                    stride,
                    offset,
                };
                toplevel.picture_buffers.push((index, Arc::new(buffer)));
                false
            }
            meridian_window_icon_v1::Event::Picture { index } => {
                let Some((_, buffer)) = toplevel
                    .picture_buffers
                    .iter()
                    .find(|(given, _)| *given == index)
                else {
                    return;
                };
                let watch = watch.clone();
                let connection = connection.clone();
                let release = move || {
                    watch.release(index);
                    let _ = connection.flush();
                };
                if let Some(texture) = live_texture(Arc::clone(buffer), release) {
                    toplevel.window.preview = Some(texture);
                    state.changes.pictures |= complete;
                }
                false
            }
            meridian_window_icon_v1::Event::Done => {
                toplevel.window.icon_name = toplevel.pending_icon_name.take();
                toplevel.window.icon_image = toplevel.pending_icon_image.take();
                toplevel.complete
            }
        };
        state.changes.windows |= changed;
    }
}

impl Dispatch<ExtWorkspaceManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtWorkspaceManagerV1,
        event: ext_workspace_manager_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_workspace_manager_v1::Event::Workspace { workspace } => {
                state.workspaces.push(Workspace {
                    name: String::new(),
                    position: 0,
                    active: false,
                    handle: workspace,
                });
            }
            ext_workspace_manager_v1::Event::Done => state.changes.workspaces = true,
            ext_workspace_manager_v1::Event::Finished => {
                state.workspaces.clear();
                state.changes.workspaces = true;
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, ExtWorkspaceManagerV1, [
        ext_workspace_manager_v1::EVT_WORKSPACE_GROUP_OPCODE => (ExtWorkspaceGroupHandleV1, ()),
        ext_workspace_manager_v1::EVT_WORKSPACE_OPCODE => (ExtWorkspaceHandleV1, ()),
    ]);
}

impl Dispatch<ExtWorkspaceGroupHandleV1, ()> for State {
    fn event(
        _: &mut Self,
        group: &ExtWorkspaceGroupHandleV1,
        event: ext_workspace_group_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Every workspace is in the one group, whichever outputs it is on.
        if let ext_workspace_group_handle_v1::Event::Removed = event {
            group.destroy();
        }
    }
}

impl Dispatch<ExtWorkspaceHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &ExtWorkspaceHandleV1,
        event: ext_workspace_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_workspace_handle_v1::Event::Removed = event {
            state
                .workspaces
                .retain(|workspace| &workspace.handle != handle);
            handle.destroy();
            return;
        }
        let Some(workspace) = state.workspace(handle) else {
            return;
        };
        match event {
            ext_workspace_handle_v1::Event::Name { name } => workspace.name = name,
            ext_workspace_handle_v1::Event::Coordinates { coordinates } => {
                if let Some(bytes) = coordinates.first_chunk::<4>() {
                    workspace.position = u32::from_ne_bytes(*bytes);
                }
            }
            ext_workspace_handle_v1::Event::State { state: flags } => {
                workspace.active = matches!(
                    flags,
                    WEnum::Value(flags) if flags.contains(ext_workspace_handle_v1::State::Active)
                );
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore MeridianWindowBoxesV1);
delegate_noop!(State: ignore MeridianWindowIconsV1);
delegate_noop!(State: ignore MeridianGlassManagerV1);
delegate_noop!(State: ignore MeridianGlassV1);
delegate_noop!(State: ignore ZwpIdleInhibitManagerV1);
delegate_noop!(State: ignore ZwpIdleInhibitorV1);
