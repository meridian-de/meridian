//! The shell's part of GTK's own connection to the compositor: every window
//! in the session, where it is and the icon it set, the workspaces, pictures
//! of GTK's displays, the clipboard, and the idle inhibitors that go on the
//! shell's own surfaces, which is why it has to be GTK's
//! connection and not one of its own.
//!
//! What the compositor sends for this module goes to a queue of its own. GDK
//! and Mesa read the socket too, and whichever of them reads also takes this
//! queue's events off it, so a thread takes part in every read the way
//! libwayland lets several readers share one socket, and moves them on to the
//! queue, which wakes the main loop to dispatch them.

mod clipboard;
mod typing;

use gtk::gdk;
use std::{
    cell::RefCell,
    fs::File,
    future::Future,
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::fs::FileExt,
    },
    rc::{Rc, Weak},
    sync::{Arc, Mutex},
    task::{Poll, Waker},
    thread,
};

use gdk_wayland::prelude::*;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
    backend::WaylandError,
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::{self, WlCallback},
        wl_output::WlOutput,
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::{
    ext::data_control::v1::client::ext_data_control_offer_v1::ExtDataControlOfferV1,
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
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::{
    foreign_toplevel::v1::client::{
        zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
        zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
    },
    screencopy::v1::client::{
        zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
        zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
    },
};

use self::clipboard::Clipboard;
use crate::protocols::{
    window_boxes::{
        meridian_window_box_v1::{self, MeridianWindowBoxV1},
        meridian_window_boxes_v1::MeridianWindowBoxesV1,
    },
    window_icons::{
        meridian_window_icon_v1::{self, MeridianWindowIconV1},
        meridian_window_icons_v1::MeridianWindowIconsV1,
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
    pub fullscreen: bool,
    /// Higher for windows that had the focus more recently; 0 for one that
    /// has not had it since the shell started.
    pub last_active: u64,
    /// Its frame in layout coordinates, once the compositor has said.
    pub frame: Option<Rect>,
    /// How round its corners are in the layout, 0 while they are square.
    pub corners: i32,
    /// Tiled at an edge of its display.
    pub tiled: bool,
    /// The icon it set for itself: a name from the icon theme, an image,
    /// both or neither.
    pub icon_name: Option<String>,
    pub icon_image: Option<gdk::Texture>,
    /// How it looked when it was last minimized, or how it looks now when
    /// the compositor keeps minimized windows drawing.
    pub preview: Option<gdk::Texture>,
    /// Asked to be raised without input from the user, and waits to be
    /// focused.
    pub attention: bool,
    /// The window it is a dialog of.
    pub parent: Option<u32>,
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
    /// A window on it wants attention.
    pub urgent: bool,
    handle: ExtWorkspaceHandleV1,
    group: Option<ExtWorkspaceGroupHandleV1>,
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
    /// Something else was copied, for [`Wayland::take_copied`].
    Copied,
}

#[derive(Default)]
struct Changes {
    windows: bool,
    moved: bool,
    pictures: bool,
    workspaces: bool,
    copied: bool,
}

struct State {
    handle: QueueHandle<State>,
    boxes: Option<MeridianWindowBoxesV1>,
    icons: Option<MeridianWindowIconsV1>,
    toplevels: Vec<Toplevel>,
    workspaces: Vec<Workspace>,
    groups: Vec<(ExtWorkspaceGroupHandleV1, Vec<WlOutput>)>,
    next_id: u32,
    activations: u64,
    copied: Option<ExtDataControlOfferV1>,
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
    idle_inhibit: Option<ZwpIdleInhibitManagerV1>,
    screencopy: Option<ZwlrScreencopyManagerV1>,
    shm: Option<WlShm>,
    clipboard: Option<Clipboard>,
    keyboard: Option<ZwpVirtualKeyboardV1>,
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
                tracing::warn!("cannot list the compositor's globals: {error}");
            })
            .ok()?;
        let handle = queue.handle();
        let state = State {
            handle: handle.clone(),
            boxes: globals.bind(&handle, 1..=3, ()).ok(),
            icons: globals.bind(&handle, 1..=4, ()).ok(),
            toplevels: Vec::new(),
            workspaces: Vec::new(),
            groups: Vec::new(),
            next_id: 1,
            activations: 0,
            copied: None,
            changes: Changes::default(),
        };
        let seat = display
            .default_seat()
            .and_downcast::<gdk_wayland::WaylandSeat>()
            .and_then(|seat| seat.wl_seat());
        let wayland = Rc::new(Self {
            manager: globals.bind(&handle, 1..=3, ()).ok(),
            workspace_manager: globals.bind(&handle, 1..=1, ()).ok(),
            idle_inhibit: globals.bind(&handle, 1..=1, ()).ok(),
            screencopy: globals.bind(&handle, 1..=3, ()).ok(),
            shm: globals.bind(&handle, 1..=1, ()).ok(),
            clipboard: globals
                .bind(&handle, 1..=1, ())
                .ok()
                .zip(seat.as_ref())
                .map(|(manager, seat)| Clipboard::new(manager, seat, &handle)),
            keyboard: globals
                .bind::<ZwpVirtualKeyboardManagerV1, _, _>(&handle, 1..=1, ())
                .ok()
                .zip(seat.as_ref())
                .map(|(manager, seat)| manager.create_virtual_keyboard(seat, &handle, ())),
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

    /// The workspaces of the display `output` is, in their order; of the
    /// first display while it is not known.
    pub fn workspaces_on(&self, output: Option<&WlOutput>) -> Vec<Workspace> {
        let state = self.state.borrow();
        let group = state
            .groups
            .iter()
            .find(|(_, outputs)| output.is_some_and(|output| outputs.contains(output)))
            .or_else(|| state.groups.first())
            .map(|(group, _)| group);
        let mut workspaces: Vec<Workspace> = state
            .workspaces
            .iter()
            .filter(|workspace| workspace.group.as_ref() == group)
            .cloned()
            .collect();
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

    /// A picture of what `output` shows now, with the pointer when
    /// `pointer`, copied into shared memory; none when the compositor gives
    /// no pictures of outputs.
    pub fn picture_output(
        &self,
        output: &WlOutput,
        pointer: bool,
    ) -> Option<impl Future<Output = Result<gdk::Texture, PictureError>> + use<>> {
        let (manager, shm) = (self.screencopy.as_ref()?, self.shm.as_ref()?);
        let shot = Arc::new(Shot {
            shm: shm.clone(),
            progress: Mutex::default(),
        });
        let handle = self.state.borrow().handle.clone();
        manager.capture_output(i32::from(pointer), output, &handle, Arc::clone(&shot));
        self.flush();
        Some(futures_util::future::poll_fn(move |context| {
            let mut progress = shot
                .progress
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(taken) = progress.taken.take() {
                return Poll::Ready(taken.and_then(OutputPicture::texture));
            }
            progress.waker = Some(context.waker().clone());
            Poll::Pending
        }))
    }

    /// Done once what the compositor sent before now is dispatched, for
    /// what comes from it another way, such as an action over the bus.
    pub fn caught_up(&self) -> impl Future<Output = ()> + use<> {
        let caught_up = Arc::new(Mutex::new(CaughtUp::default()));
        self.connection
            .display()
            .sync(&self.state.borrow().handle, Arc::clone(&caught_up));
        self.flush();
        futures_util::future::poll_fn(move |context| {
            let mut caught_up = caught_up
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if caught_up.done {
                return Poll::Ready(());
            }
            caught_up.waker = Some(context.waker().clone());
            Poll::Pending
        })
    }

    /// Sends what was asked of the compositor.
    pub fn flush(&self) {
        if let Err(error) = self.connection.flush() {
            tracing::warn!("cannot reach the compositor: {error}");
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
            (changes.copied, Change::Copied),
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
        tracing::error!("cannot read from the compositor: {error}");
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
                tracing::error!("lost the compositor: {error}");
                Poll::Ready(())
            }
            _ => Poll::Pending,
        }
    }));
}

#[expect(unsafe_code, reason = "GDK takes the dmabuf by file descriptor")]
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
        tracing::warn!("cannot show a live picture: {error}");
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
                fullscreen: false,
                last_active: 0,
                frame: None,
                corners: 0,
                tiled: false,
                icon_name: None,
                icon_image: None,
                preview: None,
                attention: false,
                parent: None,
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
        if let Event::Parent { parent } = &event {
            let parent = parent
                .as_ref()
                .and_then(|parent| state.toplevel(parent))
                .map(|parent| parent.window.id);
            if let Some(toplevel) = state.toplevel(handle) {
                toplevel.window.parent = parent;
            }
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
                toplevel.window.fullscreen =
                    has(zwlr_foreign_toplevel_handle_v1::State::Fullscreen);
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
            meridian_window_box_v1::Event::Tiled { tiled } => toplevel.window.tiled = tiled != 0,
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
            meridian_window_icon_v1::Event::Attention { wanted } => {
                toplevel.window.attention = wanted != 0;
                complete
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
            ext_workspace_manager_v1::Event::WorkspaceGroup { workspace_group } => {
                state.groups.push((workspace_group, Vec::new()));
            }
            ext_workspace_manager_v1::Event::Workspace { workspace } => {
                state.workspaces.push(Workspace {
                    name: String::new(),
                    position: 0,
                    active: false,
                    urgent: false,
                    handle: workspace,
                    group: None,
                });
            }
            ext_workspace_manager_v1::Event::Done => state.changes.workspaces = true,
            ext_workspace_manager_v1::Event::Finished => {
                state.workspaces.clear();
                state.groups.clear();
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
        state: &mut Self,
        group: &ExtWorkspaceGroupHandleV1,
        event: ext_workspace_group_handle_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let outputs = state
            .groups
            .iter_mut()
            .find(|(kept, _)| kept == group)
            .map(|(_, outputs)| outputs);
        match event {
            ext_workspace_group_handle_v1::Event::OutputEnter { output } => {
                if let Some(outputs) = outputs {
                    outputs.push(output);
                }
            }
            ext_workspace_group_handle_v1::Event::OutputLeave { output } => {
                if let Some(outputs) = outputs {
                    outputs.retain(|kept| *kept != output);
                }
            }
            ext_workspace_group_handle_v1::Event::WorkspaceEnter { workspace } => {
                if let Some(workspace) = state.workspace(&workspace) {
                    workspace.group = Some(group.clone());
                }
            }
            ext_workspace_group_handle_v1::Event::WorkspaceLeave { workspace } => {
                if let Some(workspace) = state.workspace(&workspace) {
                    workspace.group = None;
                }
            }
            ext_workspace_group_handle_v1::Event::Removed => {
                state.groups.retain(|(kept, _)| kept != group);
                group.destroy();
            }
            _ => {}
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
                let flags = match flags {
                    WEnum::Value(flags) => flags,
                    WEnum::Unknown(_) => ext_workspace_handle_v1::State::empty(),
                };
                workspace.active = flags.contains(ext_workspace_handle_v1::State::Active);
                workspace.urgent = flags.contains(ext_workspace_handle_v1::State::Urgent);
            }
            _ => {}
        }
    }
}

#[derive(Default)]
struct CaughtUp {
    done: bool,
    waker: Option<Waker>,
}

impl Dispatch<WlCallback, Arc<Mutex<CaughtUp>>> for State {
    fn event(
        _: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        caught_up: &Arc<Mutex<CaughtUp>>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            let mut caught_up = caught_up
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            caught_up.done = true;
            if let Some(waker) = caught_up.waker.take() {
                waker.wake();
            }
        }
    }
}

struct Shot {
    shm: WlShm,
    progress: Mutex<ShotProgress>,
}

/// Why the compositor's picture of a display did not come.
#[derive(Debug, thiserror::Error)]
pub enum PictureError {
    #[error("a picture in {0:?}, which is not drawn here")]
    Format(wl_shm::Format),
    #[error("no memory for the picture: {0}")]
    Memory(#[source] std::io::Error),
    #[error("the compositor did not picture the display")]
    Refused,
    #[error("the compositor offered no memory picture")]
    NoLayout,
    #[error("a picture came without memory for it")]
    NoMemory,
    #[error("the picture could not be read: {0}")]
    Unread(#[source] std::io::Error),
}

#[derive(Default)]
struct ShotProgress {
    offered: Option<Layout>,
    memory: Option<(File, WlBuffer)>,
    upside_down: bool,
    taken: Option<Result<OutputPicture, PictureError>>,
    waker: Option<Waker>,
}

#[derive(Debug, Clone, Copy)]
struct Layout {
    format: wl_shm::Format,
    width: i32,
    height: i32,
    stride: i32,
}

struct OutputPicture {
    pixels: Vec<u8>,
    layout: Layout,
    upside_down: bool,
}

impl OutputPicture {
    fn texture(self) -> Result<gdk::Texture, PictureError> {
        let Layout {
            format,
            width,
            height,
            stride,
        } = self.layout;
        let format = match format {
            wl_shm::Format::Argb8888 => gdk::MemoryFormat::B8g8r8a8Premultiplied,
            wl_shm::Format::Xrgb8888 => gdk::MemoryFormat::B8g8r8x8,
            wl_shm::Format::Abgr8888 => gdk::MemoryFormat::R8g8b8a8Premultiplied,
            wl_shm::Format::Xbgr8888 => gdk::MemoryFormat::R8g8b8x8,
            other => return Err(PictureError::Format(other)),
        };
        let mut pixels = self.pixels;
        if self.upside_down {
            let rows: Vec<&[u8]> = pixels
                .chunks_exact(stride.unsigned_abs() as usize)
                .rev()
                .collect();
            pixels = rows.concat();
        }
        Ok(gdk::MemoryTexture::new(
            width,
            height,
            format,
            &glib::Bytes::from_owned(pixels),
            stride.unsigned_abs() as usize,
        )
        .upcast())
    }
}

impl Shot {
    fn copy_into_memory(
        &self,
        frame: &ZwlrScreencopyFrameV1,
        layout: Layout,
        handle: &QueueHandle<State>,
    ) -> Result<(File, WlBuffer), PictureError> {
        let size = layout.stride * layout.height;
        let file = rustix::fs::memfd_create("meridian-screenshot", rustix::fs::MemfdFlags::CLOEXEC)
            .map(File::from)
            .map_err(|error| PictureError::Memory(error.into()))?;
        file.set_len(u64::from(size.unsigned_abs()))
            .map_err(PictureError::Memory)?;
        let pool = self.shm.create_pool(file.as_fd(), size, handle, ());
        let buffer = pool.create_buffer(
            0,
            layout.width,
            layout.height,
            layout.stride,
            layout.format,
            handle,
            (),
        );
        pool.destroy();
        frame.copy(&buffer);
        Ok((file, buffer))
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, Arc<Shot>> for State {
    fn event(
        state: &mut Self,
        frame: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        shot: &Arc<Shot>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut progress = shot
            .progress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let finished = match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } => {
                let size = |value: u32| i32::try_from(value).ok();
                progress.offered = size(width).zip(size(height)).zip(size(stride)).map(
                    |((width, height), stride)| Layout {
                        format,
                        width,
                        height,
                        stride,
                    },
                );
                // Before version 3 no more is offered.
                if frame.version() < 3 {
                    ask_copy(shot, &mut progress, frame, &state.handle)
                } else {
                    None
                }
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => {
                ask_copy(shot, &mut progress, frame, &state.handle)
            }
            zwlr_screencopy_frame_v1::Event::Flags { flags } => {
                progress.upside_down = matches!(
                    flags,
                    WEnum::Value(flags) if flags.contains(zwlr_screencopy_frame_v1::Flags::YInvert)
                );
                None
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => Some(read_picture(&mut progress)),
            zwlr_screencopy_frame_v1::Event::Failed => Some(Err(PictureError::Refused)),
            _ => None,
        };
        if let Some(finished) = finished {
            frame.destroy();
            if let Some((_, buffer)) = progress.memory.take() {
                buffer.destroy();
            }
            progress.taken = Some(finished);
            if let Some(waker) = progress.waker.take() {
                waker.wake();
            }
        }
    }
}

fn ask_copy(
    shot: &Shot,
    progress: &mut ShotProgress,
    frame: &ZwlrScreencopyFrameV1,
    handle: &QueueHandle<State>,
) -> Option<Result<OutputPicture, PictureError>> {
    if progress.memory.is_some() {
        return None;
    }
    let Some(layout) = progress.offered else {
        return Some(Err(PictureError::NoLayout));
    };
    match shot.copy_into_memory(frame, layout, handle) {
        Ok(memory) => {
            progress.memory = Some(memory);
            None
        }
        Err(error) => Some(Err(error)),
    }
}

fn read_picture(progress: &mut ShotProgress) -> Result<OutputPicture, PictureError> {
    let (Some(layout), Some((file, _))) = (progress.offered, progress.memory.as_ref()) else {
        return Err(PictureError::NoMemory);
    };
    let mut pixels = vec![0; (layout.stride * layout.height).unsigned_abs() as usize];
    file.read_exact_at(&mut pixels, 0)
        .map_err(PictureError::Unread)?;
    Ok(OutputPicture {
        pixels,
        layout,
        upside_down: progress.upside_down,
    })
}

delegate_noop!(State: ignore MeridianWindowBoxesV1);
delegate_noop!(State: ignore MeridianWindowIconsV1);
delegate_noop!(State: ignore ZwpIdleInhibitManagerV1);
delegate_noop!(State: ignore ZwpIdleInhibitorV1);
delegate_noop!(State: ZwlrScreencopyManagerV1);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ignore WlBuffer);
