//! The shell's part of the toolkit's connection to the compositor: every
//! window in the session, where it is and the icon it set, the workspaces,
//! pictures of displays, the clipboard, and the idle inhibitor that goes on
//! a surface the shell always shows, which is why it has to be the
//! toolkit's connection and not one of its own.
//!
//! What the compositor sends for this module goes to a queue of its own. The
//! toolkit reads the socket too, and whichever reads also takes this queue's
//! events off it, so a thread takes part in every read the way libwayland
//! lets several readers share one socket, and moves them on to the queue,
//! which wakes the main loop to dispatch them.

mod clipboard;
mod typing;

use std::{
    cell::RefCell,
    future::Future,
    os::{fd::OwnedFd, unix::fs::FileExt},
    rc::{Rc, Weak},
    sync::{Arc, Mutex},
    task::{Poll, Waker},
    thread,
};

use meridian_toolkit::{Dmabuf, Image};
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle, WEnum,
    backend::WaylandError,
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer,
        wl_callback::{self, WlCallback},
        wl_output::WlOutput,
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
        wl_shm::WlShm,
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
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

use self::clipboard::Clipboard;
use crate::protocols::{
    window_boxes::{
        meridian_window_box_v1::{self, MeridianWindowBoxV1},
        meridian_window_boxes_v1::{self, MeridianWindowBoxesV1},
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
    /// Its identifier in ext-foreign-toplevel-list, to record it by.
    pub identifier: Option<String>,
    /// The icon it set for itself: a name from the icon theme, an image,
    /// both or neither.
    pub icon_name: Option<String>,
    pub icon_image: Option<Image>,
    /// How it looked when it was last minimized, or how it looks now when
    /// the compositor keeps minimized windows drawing.
    pub preview: Option<Image>,
    /// Asked to be raised without input from the user, and waits to be
    /// focused.
    pub attention: bool,
    /// The window it is a dialog of.
    pub parent: Option<u32>,
    /// The display whose workspaces it is among, and its workspace's name
    /// there.
    pub workspace: Option<(String, String)>,
}

struct Toplevel {
    window: Window,
    handle: ZwlrForeignToplevelHandleV1,
    frame_watch: Option<MeridianWindowBoxV1>,
    icon_watch: Option<MeridianWindowIconV1>,
    pending_icon_name: Option<String>,
    pending_icon_image: Option<Image>,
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

const STREAM_ID: &str = "stream-";

#[derive(Debug, Clone)]
pub struct Workspace {
    pub name: String,
    /// Where it is in the row, which they are shown in the order of.
    pub position: u32,
    pub active: bool,
    /// A window on it wants attention.
    pub urgent: bool,
    /// Another machine's display, streamed here.
    pub stream: bool,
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
    display: meridian_toolkit::Display,
    boxes: Option<MeridianWindowBoxesV1>,
    icons: Option<MeridianWindowIconsV1>,
    toplevels: Vec<Toplevel>,
    workspaces: Vec<Workspace>,
    groups: Vec<(ExtWorkspaceGroupHandleV1, Vec<WlOutput>)>,
    next_id: u32,
    activations: u64,
    copied: Option<ExtDataControlOfferV1>,
    popup: Option<Rect>,
    changes: Changes,
}

type Listener = Rc<dyn Fn(Change)>;

#[derive(Default)]
struct Awake {
    surface: Option<WlSurface>,
    wanted: bool,
    inhibitor: Option<ZwpIdleInhibitorV1>,
}

/// What [`Wayland::connect_changed`] gives to stop listening with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListenerId(u64);

pub struct Wayland {
    connection: Connection,
    display: meridian_toolkit::Display,
    queue: RefCell<EventQueue<State>>,
    state: RefCell<State>,
    seat: Option<WlSeat>,
    awake: RefCell<Awake>,
    manager: Option<ZwlrForeignToplevelManagerV1>,
    workspace_manager: Option<ExtWorkspaceManagerV1>,
    idle_inhibit: Option<ZwpIdleInhibitManagerV1>,
    clipboard: Option<Clipboard>,
    typist: Option<RefCell<meridian_typing::Typist>>,
    listeners: RefCell<Vec<(ListenerId, Listener)>>,
    next_listener: std::cell::Cell<u64>,
}

impl Wayland {
    /// Binds what the shell uses of the compositor on the connection of
    /// `display`; none when its globals cannot be listed.
    pub fn new(display: &meridian_toolkit::Display) -> Option<Rc<Self>> {
        let connection = display.connection().clone();
        let (globals, queue) = registry_queue_init::<State>(&connection)
            .inspect_err(|error| {
                tracing::warn!("cannot list the compositor's globals: {error}");
            })
            .ok()?;
        let handle = queue.handle();
        let state = State {
            handle: handle.clone(),
            display: display.clone(),
            boxes: globals.bind(&handle, 1..=6, ()).ok(),
            icons: globals.bind(&handle, 1..=4, ()).ok(),
            toplevels: Vec::new(),
            workspaces: Vec::new(),
            groups: Vec::new(),
            next_id: 1,
            activations: 0,
            copied: None,
            popup: None,
            changes: Changes::default(),
        };
        let seat = display.seat();
        let wayland = Rc::new(Self {
            display: display.clone(),
            awake: RefCell::default(),
            manager: globals.bind(&handle, 1..=3, ()).ok(),
            workspace_manager: globals.bind(&handle, 1..=1, ()).ok(),
            idle_inhibit: globals.bind(&handle, 1..=1, ()).ok(),
            clipboard: globals
                .bind(&handle, 1..=1, ())
                .ok()
                .zip(seat.as_ref())
                .map(|(manager, seat)| Clipboard::new(manager, seat, &handle)),
            typist: globals
                .bind::<ZwpVirtualKeyboardManagerV1, _, _>(&handle, 1..=1, ())
                .ok()
                .zip(seat.as_ref())
                .map(|(manager, seat)| {
                    let keyboard: ZwpVirtualKeyboardV1 =
                        manager.create_virtual_keyboard(seat, &handle, ());
                    RefCell::new(meridian_typing::Typist::new(keyboard))
                }),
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

    /// Bounding box in layout coordinates of the open grabbing popup chain
    /// belonging to a toplevel window, if any.
    pub fn popup(&self) -> Option<Rect> {
        self.state.borrow().popup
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

    /// The workspaces of the display plugged in at `connector`, in their
    /// order; of the first display while it is not known.
    pub fn workspaces_on(&self, connector: Option<&str>) -> Vec<Workspace> {
        let output = connector.and_then(|connector| self.display.output(connector));
        let state = self.state.borrow();
        let group = state
            .groups
            .iter()
            .find(|(_, outputs)| {
                output
                    .as_ref()
                    .is_some_and(|output| outputs.contains(output))
            })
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

    /// Keeps the session from going idle while `awake`, through an idle
    /// inhibitor on the surface the shell always shows.
    pub fn keep_awake(&self, awake: bool) {
        self.awake.borrow_mut().wanted = awake;
        self.inhibit_idle();
    }

    /// Whether the session is kept from going idle.
    pub fn kept_awake(&self) -> bool {
        self.awake.borrow().wanted
    }

    /// Takes `surface` as the one the shell always shows, while it is
    /// shown, for the idle inhibitor to go on.
    pub fn always_shows(&self, surface: Option<WlSurface>) {
        let mut awake = self.awake.borrow_mut();
        if awake.surface == surface {
            return;
        }
        awake.surface = surface;
        if let Some(inhibitor) = awake.inhibitor.take() {
            inhibitor.destroy();
        }
        drop(awake);
        self.inhibit_idle();
    }

    /// Has an inhibitor on the surface always shown while it is wanted,
    /// and none otherwise.
    fn inhibit_idle(&self) {
        let mut awake = self.awake.borrow_mut();
        match (&awake.surface, awake.wanted, &self.idle_inhibit) {
            (Some(surface), true, Some(manager)) if awake.inhibitor.is_none() => {
                let handle = self.state.borrow().handle.clone();
                awake.inhibitor = Some(manager.create_inhibitor(surface, &handle, ()));
            }
            (_, false, _) => {
                if let Some(inhibitor) = awake.inhibitor.take() {
                    inhibitor.destroy();
                }
            }
            _ => {}
        }
        drop(awake);
        self.flush();
    }

    pub fn can_inhibit_idle(&self) -> bool {
        self.idle_inhibit.is_some()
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
    meridian_loop::spawn(futures_util::future::poll_fn(move |context| {
        let Some(wayland) = weak.upgrade() else {
            return Poll::Ready(());
        };
        let polled = {
            let mut queue = wayland.queue.borrow_mut();
            let mut state = wayland.state.borrow_mut();
            queue.poll_dispatch_pending(context, &mut state)
        };
        // What the handlers asked for in answer goes out at once: nothing
        // else on the connection may write for a while.
        wayland.flush();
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

fn live_image(
    display: &meridian_toolkit::Display,
    buffer: &Arc<PictureBuffer>,
    release: impl FnOnce() + Send + 'static,
) -> Option<Image> {
    let planes = [meridian_toolkit::DmabufPlane {
        fd: std::os::fd::AsFd::as_fd(&buffer.fd),
        offset: buffer.offset,
        stride: buffer.stride,
    }];
    let dmabuf = Dmabuf {
        width: u32::try_from(buffer.width).ok()?,
        height: u32::try_from(buffer.height).ok()?,
        fourcc: buffer.fourcc,
        modifier: buffer.modifier,
        planes: &planes,
        encoding: meridian_toolkit::ColorEncoding::default(),
    };
    let kept = Arc::clone(buffer);
    display.image_from_dmabuf(dmabuf, move || {
        release();
        drop(kept);
    })
}

fn read_image(
    display: &meridian_toolkit::Display,
    fd: OwnedFd,
    width: u32,
    height: u32,
    stride: u32,
) -> Option<Image> {
    let file = std::fs::File::from(fd);
    let mut bytes = vec![0; stride as usize * height as usize];
    file.read_exact_at(&mut bytes, 0).ok()?;
    display.image_from_pixels(width, height, stride, &bytes)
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
                identifier: None,
                icon_name: None,
                icon_image: None,
                preview: None,
                attention: false,
                parent: None,
                workspace: None,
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
            meridian_window_box_v1::Event::Identifier { identifier } => {
                toplevel.window.identifier = Some(identifier);
            }
            meridian_window_box_v1::Event::Workspace { output, name } => {
                toplevel.window.workspace = Some((output, name));
                let complete = toplevel.complete;
                state.changes.windows |= complete;
                return;
            }
            _ => {}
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
        let display = state.display.clone();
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
                toplevel.pending_icon_image = read_image(&display, fd, width, height, stride);
                false
            }
            meridian_window_icon_v1::Event::Preview {
                fd,
                width,
                height,
                stride,
            } => {
                toplevel.window.preview = read_image(&display, fd, width, height, stride);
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
                if let Some(image) = live_image(&display, buffer, release) {
                    toplevel.window.preview = Some(image);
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
            _ => return,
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
                    stream: false,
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
            ext_workspace_handle_v1::Event::Id { id } => {
                workspace.stream = id.starts_with(STREAM_ID);
            }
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

impl Dispatch<MeridianWindowBoxesV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &MeridianWindowBoxesV1,
        event: meridian_window_boxes_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let meridian_window_boxes_v1::Event::Popup {
            x,
            y,
            width,
            height,
        } = event
        {
            let next = (width > 0 && height > 0).then_some(Rect {
                x,
                y,
                width,
                height,
            });
            if state.popup != next {
                state.popup = next;
                state.changes.windows = true;
            }
        }
    }
}

delegate_noop!(State: ignore MeridianWindowIconsV1);
delegate_noop!(State: ignore ZwpIdleInhibitManagerV1);
delegate_noop!(State: ignore ZwpIdleInhibitorV1);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ignore WlBuffer);
