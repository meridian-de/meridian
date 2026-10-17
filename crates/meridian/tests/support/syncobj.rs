//! A surface's buffers handed over with points of timelines of the test's
//! own over linux-drm-syncobj, on the connection of the client a window is
//! of.

use std::{io::Write, os::fd::AsFd};

use meridian_kms::drm::control::{Device as _, syncobj};
use smithay::reexports::gbm::BufferObject;
use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle,
    backend::{WaylandError, protocol::ProtocolError},
    globals::{GlobalList, GlobalListContents},
    protocol::{
        wl_buffer::WlBuffer,
        wl_compositor::WlCompositor,
        wl_registry,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
        wl_subcompositor::WlSubcompositor,
        wl_subsurface::WlSubsurface,
        wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::{
    linux_dmabuf::zv1::client::{
        zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    },
    linux_drm_syncobj::v1::client::{
        wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1,
        wp_linux_drm_syncobj_surface_v1::WpLinuxDrmSyncobjSurfaceV1,
        wp_linux_drm_syncobj_timeline_v1::WpLinuxDrmSyncobjTimelineV1,
    },
};

use super::{
    handoff::beside,
    solid::{Node, dmabuf, render_node, render_node_file},
    turns::Turns,
};

/// The points a commit is given, on one timeline.
#[derive(Debug, Clone, Copy)]
pub enum Points {
    None,
    Acquire,
    Release,
    /// An acquire point, and a release point after it, past 2³².
    Both,
    /// An acquire point, and a release point at it.
    Conflicting,
    /// An acquire point, and a release point at its value on another
    /// timeline.
    Apart,
}

fn ended(queue: &mut EventQueue<Syncing>) -> Option<ProtocolError> {
    match queue.roundtrip(&mut Syncing) {
        Err(DispatchError::Backend(WaylandError::Protocol(error))) => Some(error),
        _ => None,
    }
}

fn manager(globals: &GlobalList, handle: &QueueHandle<Syncing>) -> WpLinuxDrmSyncobjManagerV1 {
    globals
        .bind(handle, 1..=1, ())
        .expect("wp_linux_drm_syncobj_manager_v1")
}

fn import(
    manager: &WpLinuxDrmSyncobjManagerV1,
    node: &Node,
    handle: &QueueHandle<Syncing>,
) -> (syncobj::Handle, WpLinuxDrmSyncobjTimelineV1) {
    let syncobj = node.create_syncobj(false).expect("a syncobj");
    let shared = node
        .syncobj_to_fd(syncobj, false)
        .expect("the syncobj shared");
    (syncobj, manager.import_timeline(shared.as_fd(), handle, ()))
}

fn memory(globals: &GlobalList, handle: &QueueHandle<Syncing>) -> WlBuffer {
    let shm: WlShm = globals.bind(handle, 1..=1, ()).expect("wl_shm");
    let mut file = tempfile::tempfile().expect("a file for the buffer");
    file.write_all(&[0; 16 * 16 * 4])
        .expect("room for the buffer");
    let pool = shm.create_pool(file.as_fd(), 16 * 16 * 4, handle, ());
    let buffer = pool.create_buffer(0, 16, 16, 16 * 4, wl_shm::Format::Argb8888, handle, ());
    pool.destroy();
    buffer
}

/// On the connection of `beside_of`, makes a surface of its own synced
/// explicitly, gives it `points` and, if `with_buffer`, a buffer in shared
/// memory, and commits it: the error that ends the client for it, if any.
pub fn commit(beside_of: &WlSurface, points: Points, with_buffer: bool) -> Option<ProtocolError> {
    let _turn = Turns::of(beside_of).hold();
    let (globals, mut queue) = beside::<Syncing>(beside_of);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
    let manager = manager(&globals, &handle);
    let node = Node(render_node_file());
    let (_, timeline) = import(&manager, &node, &handle);
    let (_, other) = import(&manager, &node, &handle);
    let surface = compositor.create_surface(&handle, ());
    let synced = manager.get_surface(&surface, &handle, ());
    let (acquire, release) = match points {
        Points::None => (None, None),
        Points::Acquire => (Some((0, 2)), None),
        Points::Release => (None, Some((0, 3))),
        Points::Both => (Some((0, 2)), Some((1, 0))),
        Points::Conflicting | Points::Apart => (Some((0, 2)), Some((0, 2))),
    };
    if let Some((high, low)) = acquire {
        synced.set_acquire_point(&timeline, high, low);
    }
    let released = match points {
        Points::Apart => &other,
        _ => &timeline,
    };
    if let Some((high, low)) = release {
        synced.set_release_point(released, high, low);
    }
    if with_buffer {
        surface.attach(Some(&memory(&globals, &handle)), 0, 0);
    }
    surface.commit();
    ended(&mut queue)
}

/// On the connection of `beside_of`, gives a surface of its own a second
/// syncobj object: the error that ends the client for it, if any.
pub fn twice(beside_of: &WlSurface) -> Option<ProtocolError> {
    let _turn = Turns::of(beside_of).hold();
    let (globals, mut queue) = beside::<Syncing>(beside_of);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
    let manager = manager(&globals, &handle);
    let surface = compositor.create_surface(&handle, ());
    manager.get_surface(&surface, &handle, ());
    manager.get_surface(&surface, &handle, ());
    ended(&mut queue)
}

/// On the connection of `beside_of`, syncs a surface of its own, destroys
/// the surface, gives a point after if `set_after`, and destroys the
/// syncobj object: the error that ends the client for it, if any.
pub fn outlive_surface(beside_of: &WlSurface, set_after: bool) -> Option<ProtocolError> {
    let _turn = Turns::of(beside_of).hold();
    let (globals, mut queue) = beside::<Syncing>(beside_of);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
    let manager = manager(&globals, &handle);
    let node = Node(render_node_file());
    let (_, timeline) = import(&manager, &node, &handle);
    let surface = compositor.create_surface(&handle, ());
    let synced = manager.get_surface(&surface, &handle, ());
    surface.destroy();
    if set_after {
        synced.set_release_point(&timeline, 0, 1);
    }
    synced.destroy();
    ended(&mut queue)
}

/// On the connection of `beside_of`, syncs a surface of its own, gives it
/// points, destroys the syncobj object, syncs the surface again, commits
/// nothing and then a buffer on the GPU with points, then destroys that
/// object too and commits a buffer in shared memory with no points: the
/// error that ends the client for any of it, if any.
pub fn sync_again(beside_of: &WlSurface) -> Option<ProtocolError> {
    let _turn = Turns::of(beside_of).hold();
    let (globals, mut queue) = beside::<Syncing>(beside_of);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
    let manager = manager(&globals, &handle);
    let node = Node(render_node_file());
    let (_, timeline) = import(&manager, &node, &handle);
    let surface = compositor.create_surface(&handle, ());
    let synced = manager.get_surface(&surface, &handle, ());
    synced.set_acquire_point(&timeline, 0, 1);
    synced.set_release_point(&timeline, 0, 2);
    synced.destroy();
    let again = manager.get_surface(&surface, &handle, ());
    surface.commit();
    let dmabufs: ZwpLinuxDmabufV1 = globals
        .bind(&handle, 3..=5, ())
        .expect("zwp_linux_dmabuf_v1");
    let (buffer, _object) = dmabuf(&dmabufs, &render_node(), (1, 1), &[0; 4], &handle);
    let (acquire, acquired) = import(&manager, &node, &handle);
    node.syncobj_timeline_signal(&[acquire], &[1])
        .expect("the acquire point signalled");
    surface.attach(Some(&buffer), 0, 0);
    again.set_acquire_point(&acquired, 0, 1);
    again.set_release_point(&timeline, 0, 3);
    surface.commit();
    again.destroy();
    surface.attach(Some(&memory(&globals, &handle)), 0, 0);
    surface.commit();
    ended(&mut queue)
}

/// On the connection of `beside_of`, has a file that is no sync object
/// imported as a timeline: the error that ends the client for it, if any.
pub fn import_no_timeline(beside_of: &WlSurface) -> Option<ProtocolError> {
    let _turn = Turns::of(beside_of).hold();
    let (globals, mut queue) = beside::<Syncing>(beside_of);
    let handle = queue.handle();
    let manager = manager(&globals, &handle);
    let file = tempfile::tempfile().expect("a file");
    manager.import_timeline(file.as_fd(), &handle, ());
    ended(&mut queue)
}

/// A subsurface whose buffer waits for its acquire point.
pub struct Waiting {
    parent: WlSurface,
    surface: WlSurface,
    subsurface: WlSubsurface,
    synced: WpLinuxDrmSyncobjSurfaceV1,
    node: Node,
    acquire: (syncobj::Handle, WpLinuxDrmSyncobjTimelineV1),
    release: (syncobj::Handle, WpLinuxDrmSyncobjTimelineV1),
    dmabufs: ZwpLinuxDmabufV1,
    size: (i32, i32),
    buffers: Vec<(WlBuffer, BufferObject<()>)>,
    queue: EventQueue<Syncing>,
}

/// On the connection of `parent`, a subsurface of it at its corner, synced
/// with it, given a red buffer on the GPU of `size` whose acquire point, 1,
/// is not signaled yet, committed again with only damage, and `parent`
/// committed with it.
pub fn waiting_subsurface(parent: &WlSurface, size: (i32, i32)) -> Waiting {
    let _turn = Turns::of(parent).hold();
    let (globals, queue) = beside::<Syncing>(parent);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
    let subcompositor: WlSubcompositor =
        globals.bind(&handle, 1..=1, ()).expect("wl_subcompositor");
    let dmabufs: ZwpLinuxDmabufV1 = globals
        .bind(&handle, 3..=5, ())
        .expect("zwp_linux_dmabuf_v1");
    let manager = manager(&globals, &handle);
    let node = Node(render_node_file());
    let acquire = import(&manager, &node, &handle);
    let release = import(&manager, &node, &handle);
    let surface = compositor.create_surface(&handle, ());
    let subsurface = subcompositor.get_subsurface(&surface, parent, &handle, ());
    let synced = manager.get_surface(&surface, &handle, ());
    let mut waiting = Waiting {
        parent: parent.clone(),
        surface,
        subsurface,
        synced,
        node,
        acquire,
        release,
        dmabufs,
        size,
        buffers: Vec::new(),
        queue,
    };
    waiting.attach(1);
    waiting.surface.damage_buffer(0, 0, 1, 1);
    waiting.surface.commit();
    waiting.parent.commit();
    waiting
        .queue
        .roundtrip(&mut Syncing)
        .expect("the subsurface committed");
    waiting
}

impl Waiting {
    fn attach(&mut self, point: u32) {
        let (width, height) = self.size;
        let red = [0, 0, 0xFF, 0xFF].repeat((width * height).unsigned_abs() as usize);
        let handle = self.queue.handle();
        let buffer = dmabuf(&self.dmabufs, &render_node(), self.size, &red, &handle);
        self.surface.attach(Some(&buffer.0), 0, 0);
        self.surface.damage_buffer(0, 0, width, height);
        self.synced.set_acquire_point(&self.acquire.1, 0, point);
        self.synced.set_release_point(&self.release.1, 0, point);
        self.surface.commit();
        self.buffers.push(buffer);
    }

    /// Signals acquire point `point`, as the GPU would once done drawing.
    pub fn signal(&self, point: u64) {
        self.node
            .syncobj_timeline_signal(&[self.acquire.0], &[point])
            .expect("the acquire point signalled");
    }

    /// Whether release point `point` is signaled.
    pub fn released(&self, point: u64) -> bool {
        self.node
            .syncobj_timeline_wait(&[self.release.0], &[point], 0, true, false, false)
            .is_ok()
    }

    /// Replaces the buffer with another at point `point`, its acquire point
    /// signaled first, and commits the parent with it.
    pub fn replace(&mut self, point: u32) {
        let parent = self.parent.clone();
        let _turn = Turns::of(&parent).hold();
        self.signal(point.into());
        self.attach(point);
        self.parent.commit();
        self.queue
            .roundtrip(&mut Syncing)
            .expect("the buffer replaced");
    }

    /// Destroys the subsurface, its acquire point never signaled.
    pub fn destroy(&mut self) {
        let _turn = Turns::of(&self.parent).hold();
        self.subsurface.destroy();
        self.surface.destroy();
        self.queue
            .roundtrip(&mut Syncing)
            .expect("the subsurface destroyed");
    }
}

struct Syncing;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Syncing {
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

macro_rules! ignore_events {
    ($($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for Syncing {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    WlBuffer,
    WlCompositor,
    WlShm,
    WlShmPool,
    WlSubcompositor,
    WlSubsurface,
    WlSurface,
    ZwpLinuxBufferParamsV1,
    ZwpLinuxDmabufV1,
    WpLinuxDrmSyncobjManagerV1,
    WpLinuxDrmSyncobjSurfaceV1,
    WpLinuxDrmSyncobjTimelineV1,
);
