//! One source recorded into one PipeWire stream. The stream's buffers are
//! ours, GPU buffers when the app can take them and shared memory when it
//! cannot, and the compositor copies each new frame straight into one of
//! them.

use std::{
    cell::RefCell,
    fs::File,
    os::fd::{AsFd, AsRawFd, OwnedFd},
    rc::{Rc, Weak},
    sync::Arc,
    time::Duration,
};

use drm::control::{Device as _, syncobj};
use futures_channel::{mpsc, oneshot};
use futures_util::{
    FutureExt, StreamExt,
    future::{Shared, pending},
};
use pipewire::{
    properties::properties,
    spa::{pod::Pod, sys as spa_sys, utils::Direction},
    stream::{StreamFlags, StreamListener, StreamRc, StreamState},
};
use wayland_client::{
    WEnum,
    protocol::{wl_buffer::WlBuffer, wl_shm},
};
use wayland_protocols::{
    ext::{
        image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        image_copy_capture::v1::client::{
            ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1, FailureReason},
            ext_image_copy_capture_manager_v1::Options,
            ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
        },
    },
    wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1,
};

use crate::{
    LOG_DOMAIN,
    gpu::{self, Gpu},
    params::{self, Modifiers},
    pipewire::PipeWire,
    pointer::{self, News, Pointer},
    spa::{Buffers, Cursor, CursorImage, Plane, RawBuffer, TriggerDone},
    wayland::{Sink, Wayland},
};

const FAILED_RETRY: Duration = Duration::from_secs(1);
/// About a frame, for when the app still holds every buffer.
const BUSY_RETRY: Duration = Duration::from_millis(8);
const MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

#[derive(Debug, thiserror::Error)]
enum AllocateError {
    #[error("the app wants memory of a kind not offered")]
    KindNotOffered,
    #[error("no shared memory format")]
    NoShmFormat,
    #[error("no memory for a {width}x{height} frame: {source}")]
    Memory {
        width: i32,
        height: i32,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Descriptor(std::io::Error),
    #[error("no GPU to allocate on")]
    NoGpu,
    #[error("{0:#x} is no format the GPU knows")]
    Fourcc(u32),
    #[error("cannot allocate a {width}x{height} GPU buffer: {source}")]
    Gpu {
        width: i32,
        height: i32,
        #[source]
        source: std::io::Error,
    },
    #[error("a GPU buffer has {0} planes where the stream has room for {1}")]
    Planes(usize, usize),
    #[error("cannot share plane {0} of a GPU buffer")]
    Plane(usize),
    #[error("a GPU buffer has no room for its timelines")]
    NoRoomForTimeline,
    #[error("cannot make a timeline for a GPU buffer: {0}")]
    Timeline(#[source] std::io::Error),
    #[error("cannot share a timeline: {0}")]
    ShareTimeline(#[source] std::io::Error),
}

/// Every format taken is four bytes a pixel in one plane. The alpha byte is
/// never meaningful in a copy of the screen, so formats with one are passed
/// on as the same layout without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    shm: wl_shm::Format,
    fourcc: u32,
    video: u32,
}

const LAYOUTS: [Layout; 4] = [
    Layout {
        shm: wl_shm::Format::Xrgb8888,
        fourcc: u32::from_le_bytes(*b"XR24"),
        video: spa_sys::SPA_VIDEO_FORMAT_BGRx,
    },
    Layout {
        shm: wl_shm::Format::Xbgr8888,
        fourcc: u32::from_le_bytes(*b"XB24"),
        video: spa_sys::SPA_VIDEO_FORMAT_RGBx,
    },
    Layout {
        shm: wl_shm::Format::Argb8888,
        fourcc: u32::from_le_bytes(*b"AR24"),
        video: spa_sys::SPA_VIDEO_FORMAT_BGRx,
    },
    Layout {
        shm: wl_shm::Format::Abgr8888,
        fourcc: u32::from_le_bytes(*b"AB24"),
        video: spa_sys::SPA_VIDEO_FORMAT_RGBx,
    },
];

/// How the pointer goes along with the picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorMode {
    Hidden,
    Embedded,
    Metadata,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Damage {
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
}

impl Damage {
    fn empty(self) -> bool {
        self.x1 >= self.x2 || self.y1 >= self.y2
    }

    fn add(&mut self, other: Self) {
        if other.empty() {
            return;
        }
        if self.empty() {
            *self = other;
            return;
        }
        self.x1 = self.x1.min(other.x1);
        self.y1 = self.y1.min(other.y1);
        self.x2 = self.x2.max(other.x2);
        self.y2 = self.y2.max(other.y2);
    }

    fn whole(width: i32, height: i32) -> Self {
        Self {
            x1: 0,
            y1: 0,
            x2: width,
            y2: height,
        }
    }
}

enum Heard {
    Session(ext_image_copy_capture_session_v1::Event),
    Frame(u64, ext_image_copy_capture_frame_v1::Event),
    Pointer(pointer::Heard),
}

enum Call {
    Connect(Vec<Vec<u8>>),
    UpdateParams(Vec<Vec<u8>>),
    Activate,
    Trigger,
}

fn pods(params: &[Vec<u8>]) -> Vec<&Pod> {
    params
        .iter()
        .filter_map(|bytes| Pod::from_bytes(bytes))
        .collect()
}

impl Call {
    fn make(self, stream: &StreamRc, weak: &Weak<RefCell<Inner>>) {
        match self {
            Self::Connect(params) => {
                // A driver, so the app gets a frame as soon as there is one
                // instead of on some other node's clock.
                let flags =
                    StreamFlags::DRIVER | StreamFlags::ALLOC_BUFFERS | StreamFlags::INACTIVE;
                if let Err(error) =
                    stream.connect(Direction::Output, None, flags, &mut pods(&params))
                {
                    glib::g_warning!(LOG_DOMAIN, "cannot publish a stream: {error}");
                    with_inner(weak, Inner::end);
                }
            }
            Self::UpdateParams(params) => {
                if let Err(error) = stream.update_params(&mut pods(&params)) {
                    glib::g_warning!(LOG_DOMAIN, "cannot describe the stream: {error}");
                }
            }
            Self::Activate => {
                if let Err(error) = stream.set_active(true) {
                    glib::g_warning!(LOG_DOMAIN, "cannot start the stream: {error}");
                }
            }
            Self::Trigger => {
                if let Err(error) = stream.trigger_process() {
                    glib::g_warning!(LOG_DOMAIN, "cannot hand a frame over: {error}");
                    with_inner(weak, |inner| inner.cycling = false);
                }
            }
        }
    }
}

#[derive(Default)]
struct Constraints {
    size: (i32, i32),
    shm: Vec<wl_shm::Format>,
    device: Option<u64>,
    dmabuf: Vec<(u32, Vec<u64>)>,
}

struct Timeline {
    gpu: Rc<Gpu>,
    acquire: syncobj::Handle,
    release: syncobj::Handle,
    point: u64,
}

impl Drop for Timeline {
    fn drop(&mut self) {
        for handle in [self.acquire, self.release] {
            let _ = self.gpu.gbm.destroy_syncobj(handle);
        }
    }
}

struct Buffer {
    id: u64,
    proxy: WlBuffer,
    _descriptors: Vec<OwnedFd>,
    size: (i32, i32),
    /// What has changed since the compositor last wrote to this buffer.
    outdated: Damage,
    changed: Vec<Damage>,
    transform: u32,
    metadata_only: bool,
    sizes: Vec<u32>,
    timeline: Option<Timeline>,
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.proxy.destroy();
    }
}

#[derive(Clone, Copy)]
enum Memory {
    Shared,
    Gpu { modifier: u64 },
}

struct Inner {
    wayland: Rc<Wayland>,
    pipewire: Rc<PipeWire>,
    session: ExtImageCopyCaptureSessionV1,
    hand_on: Arc<dyn Fn(Heard) + Send + Sync>,
    weak: Weak<RefCell<Inner>>,

    offered: Constraints,
    size: (i32, i32),
    shm_layout: Option<Layout>,
    gpu_layout: Option<Layout>,
    modifiers: Vec<u64>,
    gpu_failed: bool,
    gpu: Option<Rc<Gpu>>,
    capabilities_known: bool,
    negotiates_devices: bool,
    memory: Memory,

    buffers: Buffers<Buffer>,
    next_buffer: u64,
    current: Option<u64>,
    /// Holds a frame, or news of the pointer alone, and goes back to the
    /// stream on its next cycle. The stream takes one buffer a cycle, so
    /// there is never more than one.
    filled: Option<u64>,
    spare: Option<u64>,
    frame: Option<(u64, ExtImageCopyCaptureFrameV1)>,
    next_frame: u64,
    frame_damage: Vec<Damage>,
    frame_transform: u32,

    pointer: Option<Pointer>,
    sent_cursor_image: u64,

    stream: Option<StreamRc>,
    calls: Vec<Call>,
    listener: Option<StreamListener<Weak<RefCell<Inner>>>>,
    trigger_done: Option<TriggerDone>,
    announced: bool,
    streaming: bool,
    cycling: bool,
    cycle_wanted: bool,
    retry: Option<glib::SourceId>,
    pointer_news: Option<glib::SourceId>,
    release_watch: Option<glib::SourceId>,
    release_event: Option<OwnedFd>,
    ready: Option<oneshot::Sender<()>>,
    ended: Option<oneshot::Sender<()>>,
}

/// What is left of a stream once its state is shut down, to be dropped in
/// this order with the state free.
type Remains = (
    Option<StreamListener<Weak<RefCell<Inner>>>>,
    Option<TriggerDone>,
    Option<StreamRc>,
);

/// A source being recorded, until dropped.
pub struct Stream {
    inner: Rc<RefCell<Inner>>,
    task: Option<glib::JoinHandle<()>>,
    ready: Shared<oneshot::Receiver<()>>,
    ended: Shared<oneshot::Receiver<()>>,
}

impl Stream {
    /// Records `source` into a stream of its own once the compositor has
    /// described its frames.
    pub fn new(
        wayland: &Rc<Wayland>,
        pipewire: &Rc<PipeWire>,
        source: &ExtImageCaptureSourceV1,
        cursor: CursorMode,
    ) -> Self {
        let (events, mut heard) = mpsc::unbounded();
        let hand_on: Arc<dyn Fn(Heard) + Send + Sync> = Arc::new(move |heard| {
            let _ = events.unbounded_send(heard);
        });
        let handle = wayland.handle();
        let options = if cursor == CursorMode::Embedded {
            Options::PaintCursors
        } else {
            Options::empty()
        };
        let session_hand_on = Arc::clone(&hand_on);
        let session = wayland.globals.copy.create_session(
            source,
            options,
            &handle,
            Sink::new(move |event| session_hand_on(Heard::Session(event))),
        );
        let pointer = (cursor == CursorMode::Metadata)
            .then(|| wayland.pointer())
            .flatten()
            .map(|pointer| {
                let pointer_hand_on = Arc::clone(&hand_on);
                let cursor = wayland.globals.copy.create_pointer_cursor_session(
                    source,
                    &pointer,
                    &handle,
                    Sink::new(move |event| {
                        pointer_hand_on(Heard::Pointer(pointer::Heard::Cursor(event)));
                    }),
                );
                let images_hand_on = Arc::clone(&hand_on);
                Pointer::new(
                    Rc::clone(wayland),
                    cursor,
                    Arc::new(move |heard| images_hand_on(Heard::Pointer(heard))),
                )
            });
        wayland.flush();

        let (ready, readied) = oneshot::channel();
        let (ended, ends) = oneshot::channel();
        let inner = Rc::new_cyclic(|weak| {
            RefCell::new(Inner {
                wayland: Rc::clone(wayland),
                pipewire: Rc::clone(pipewire),
                session,
                hand_on,
                weak: weak.clone(),
                offered: Constraints::default(),
                size: (0, 0),
                shm_layout: None,
                gpu_layout: None,
                modifiers: Vec::new(),
                gpu_failed: false,
                gpu: None,
                capabilities_known: false,
                negotiates_devices: false,
                memory: Memory::Shared,
                buffers: Buffers::default(),
                next_buffer: 0,
                current: None,
                filled: None,
                spare: None,
                frame: None,
                next_frame: 0,
                frame_damage: Vec::new(),
                frame_transform: 0,
                pointer,
                sent_cursor_image: 0,
                stream: None,
                calls: Vec::new(),
                listener: None,
                trigger_done: None,
                announced: false,
                streaming: false,
                cycling: false,
                cycle_wanted: false,
                retry: None,
                pointer_news: None,
                release_watch: None,
                release_event: None,
                ready: Some(ready),
                ended: Some(ended),
            })
        });
        let hearing = Rc::downgrade(&inner);
        let task = glib::spawn_future_local(async move {
            while let Some(heard) = heard.next().await {
                if hearing.strong_count() == 0 {
                    return;
                }
                with_inner(&hearing, |inner| inner.heard(heard));
            }
        });
        Self {
            inner,
            task: Some(task),
            ready: readied.shared(),
            ended: ends.shared(),
        }
    }

    /// Whether the node made it onto the graph, to be handed to the app;
    /// false once the stream has ended instead.
    pub async fn ready(&self) -> bool {
        let ended = self.ended.clone();
        futures_util::select! {
            ready = self.ready.clone().fuse() => ready.is_ok(),
            _ = ended.fuse() => false,
        }
    }

    /// Done once the source is gone, or PipeWire is.
    pub fn ended_signal(&self) -> impl Future<Output = ()> + 'static {
        let ended = self.ended.clone();
        async move {
            if ended.await.is_err() {
                pending::<()>().await;
            }
        }
    }

    pub fn node(&self) -> Option<u32> {
        self.inner
            .borrow()
            .stream
            .as_ref()
            .map(|stream| stream.node_id())
    }

    /// Unlike node ids, never handed out again once the node is gone.
    pub fn serial(&self) -> Option<u64> {
        let inner = self.inner.borrow();
        inner
            .stream
            .as_ref()?
            .properties()
            .get("object.serial")?
            .parse()
            .ok()
    }

    pub fn size(&self) -> (i32, i32) {
        self.inner.borrow().size
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        // Taken out first: the stream tells its listeners it is going,
        // which must find nothing borrowed, and nothing listening.
        let (listener, trigger_done, stream) = self.inner.borrow_mut().shut_down();
        drop(trigger_done);
        drop(listener);
        drop(stream);
    }
}

fn with_inner(weak: &Weak<RefCell<Inner>>, then: impl FnOnce(&mut Inner)) {
    let Some(inner) = weak.upgrade() else {
        return;
    };
    let Ok(mut borrowed) = inner.try_borrow_mut() else {
        glib::g_critical!(LOG_DOMAIN, "the stream heard from itself while busy");
        return;
    };
    then(&mut borrowed);
    let (stream, calls) = (borrowed.stream.clone(), std::mem::take(&mut borrowed.calls));
    drop(borrowed);
    if let Some(stream) = stream {
        for call in calls {
            call.make(&stream, weak);
        }
    }
}

impl Inner {
    fn heard(&mut self, heard: Heard) {
        use ext_image_copy_capture_session_v1::Event as Session;
        match heard {
            Heard::Session(Session::BufferSize { width, height }) => {
                self.offered.size = (width.cast_signed(), height.cast_signed());
            }
            Heard::Session(Session::ShmFormat {
                format: WEnum::Value(format),
            }) => self.offered.shm.push(format),
            Heard::Session(Session::DmabufDevice { device }) => {
                self.offered.device = device.try_into().ok().map(u64::from_ne_bytes);
            }
            Heard::Session(Session::DmabufFormat { format, modifiers }) => {
                let modifiers = modifiers
                    .chunks_exact(8)
                    .filter_map(|bytes| bytes.try_into().ok().map(u64::from_ne_bytes))
                    .collect();
                self.offered.dmabuf.push((format, modifiers));
            }
            Heard::Session(Session::Done) => self.apply_constraints(),
            Heard::Session(Session::Stopped) => self.end(),
            Heard::Frame(serial, event)
                if self.frame.as_ref().is_some_and(|(id, _)| *id == serial) =>
            {
                self.frame_heard(&event);
            }
            Heard::Pointer(heard) => {
                let news = self
                    .pointer
                    .as_mut()
                    .map_or(News::Nothing, |pointer| pointer.heard(&heard));
                match news {
                    News::Changed => self.pointer_changed(),
                    News::Retry => self.retry_pointer(),
                    News::Nothing => {}
                }
            }
            _ => {}
        }
    }

    fn frame_heard(&mut self, event: &ext_image_copy_capture_frame_v1::Event) {
        use ext_image_copy_capture_frame_v1::Event as Frame;
        match event {
            Frame::Transform {
                transform: WEnum::Value(transform),
            } => self.frame_transform = (*transform).into(),
            Frame::Damage {
                x,
                y,
                width,
                height,
            } => self.frame_damage.push(Damage {
                x1: *x,
                y1: *y,
                x2: x + width,
                y2: y + height,
            }),
            Frame::Ready => self.frame_ready(),
            Frame::Failed { reason } => self.frame_failed(*reason),
            _ => {}
        }
    }

    fn apply_constraints(&mut self) {
        let offered = std::mem::take(&mut self.offered);
        let shm_layout = LAYOUTS
            .iter()
            .find(|layout| offered.shm.contains(&layout.shm))
            .copied();
        let gpu = offered
            .device
            .filter(|_| self.wayland.globals.dmabuf.is_some())
            .and_then(gpu::gpu);
        let (gpu_layout, modifiers) = gpu
            .as_ref()
            .and_then(|_| {
                LAYOUTS.iter().find_map(|layout| {
                    offered
                        .dmabuf
                        .iter()
                        .find(|(fourcc, modifiers)| {
                            *fourcc == layout.fourcc && !modifiers.is_empty()
                        })
                        .map(|(_, modifiers)| (Some(*layout), modifiers.clone()))
                })
            })
            .unwrap_or((None, Vec::new()));
        let (width, height) = offered.size;
        if (shm_layout.is_none() && gpu_layout.is_none()) || width <= 0 || height <= 0 {
            glib::g_warning!(
                LOG_DOMAIN,
                "the compositor offers no frame to put in a stream"
            );
            self.end();
            return;
        }
        if self.stream.is_some()
            && shm_layout == self.shm_layout
            && gpu_layout == self.gpu_layout
            && modifiers == self.modifiers
            && offered.size == self.size
        {
            return;
        }
        // A frame in flight was made for the old constraints and can only
        // fail.
        self.drop_frame();
        self.size = offered.size;
        self.shm_layout = shm_layout;
        self.gpu_layout = gpu_layout;
        self.modifiers = modifiers;
        self.gpu = gpu;
        self.announce(None);
        self.capture();
    }

    fn device(&self) -> Option<u64> {
        self.gpu.as_ref().map(|gpu| gpu.device)
    }

    fn announce(&mut self, modifier: Option<u64>) {
        if self.stream.is_none() {
            self.connect();
            return;
        }
        if !self.capabilities_known {
            return;
        }
        let size = (self.size.0.unsigned_abs(), self.size.1.unsigned_abs());
        let device = self.device().filter(|_| self.negotiates_devices);
        let mut formats = Vec::new();
        if let Some(layout) = self.gpu_layout.filter(|_| !self.gpu_failed) {
            if let Some(modifier) = modifier {
                formats.push(params::format(layout.video, size, &[modifier], device));
            }
            formats.push(params::format(layout.video, size, &self.modifiers, device));
        }
        if let Some(layout) = self.shm_layout {
            formats.push(params::format(layout.video, size, &[], None));
        }
        self.update_params(&formats);
    }

    fn update_params(&mut self, params: &[Vec<u8>]) {
        self.calls.push(Call::UpdateParams(params.to_vec()));
    }

    #[expect(
        unsafe_code,
        reason = "PipeWire hands its buffers over as raw pointers"
    )]
    fn connect(&mut self) {
        if !self.pipewire.connected() {
            self.end();
            return;
        }
        let stream = match StreamRc::new(
            self.pipewire.core().clone(),
            "meridian-screencast",
            // meridian-daemon tells the screen shared by the name.
            properties! {
                *pipewire::keys::MEDIA_CLASS => "Video/Source",
                *pipewire::keys::NODE_NAME => "meridian-screencast",
            },
        ) {
            Ok(stream) => stream,
            Err(error) => {
                glib::g_warning!(LOG_DOMAIN, "cannot make a stream: {error}");
                self.end();
                return;
            }
        };
        let listener = stream
            .add_local_listener_with_user_data(self.weak.clone())
            .state_changed(|_, weak, old, state| {
                with_inner(weak, |inner| inner.state_changed(&old, state));
            })
            .param_changed(|_, weak, id, param| {
                with_inner(weak, |inner| match (id, param) {
                    (spa_sys::SPA_PARAM_Format, Some(format)) => inner.format_chosen(format),
                    (spa_sys::SPA_PARAM_PeerCapability, capability) => {
                        inner.peer_capability(capability);
                    }
                    _ => {}
                });
            })
            .add_buffer(|_, weak, buffer| {
                // SAFETY: handed to add_buffer, and dropped in
                // remove_buffer below or when the stream goes.
                let buffer = unsafe { RawBuffer::new(buffer) };
                with_inner(weak, |inner| inner.add_buffer(buffer));
            })
            .remove_buffer(|_, weak, buffer| {
                with_inner(weak, |inner| inner.remove_buffer(buffer));
            })
            .process(|_, weak| with_inner(weak, Inner::process))
            .register();
        let listener = match listener {
            Ok(listener) => listener,
            Err(error) => {
                glib::g_warning!(LOG_DOMAIN, "cannot follow a stream: {error}");
                self.end();
                return;
            }
        };
        let weak = self.weak.clone();
        let trigger_done = TriggerDone::listen(&stream, move || {
            with_inner(&weak, |inner| {
                inner.cycling = false;
                if std::mem::take(&mut inner.cycle_wanted) {
                    inner.run_cycle();
                }
            });
        });

        let layout = self
            .gpu_layout
            .or(self.shm_layout)
            .map_or(0, |layout| layout.video);
        let size = (self.size.0.unsigned_abs(), self.size.1.unsigned_abs());
        self.stream = Some(stream);
        self.listener = Some(listener);
        self.trigger_done = Some(trigger_done);
        self.calls.push(Call::Connect(vec![
            params::format(layout, size, &[], None),
            params::capability(self.device()),
        ]));
    }

    fn peer_capability(&mut self, capability: Option<&Pod>) {
        self.negotiates_devices = capability.is_some_and(params::negotiates_devices);
        if std::mem::replace(&mut self.capabilities_known, true) {
            return;
        }
        self.announce(None);
        self.calls.push(Call::Activate);
    }

    fn state_changed(&mut self, old: &StreamState, state: StreamState) {
        match state {
            StreamState::Paused => {
                self.streaming = false;
                if !std::mem::replace(&mut self.announced, true)
                    && let Some(ready) = self.ready.take()
                {
                    let _ = ready.send(());
                }
            }
            StreamState::Streaming => {
                self.streaming = true;
                self.cycling = false;
                if self.filled.is_some() {
                    self.run_cycle();
                } else {
                    self.capture();
                }
            }
            StreamState::Error(error) => {
                glib::g_warning!(LOG_DOMAIN, "the stream failed: {error}");
                self.end();
            }
            StreamState::Unconnected if !matches!(old, StreamState::Unconnected) => self.end(),
            _ => {}
        }
    }

    fn format_chosen(&mut self, format: &Pod) {
        // What the minimal format settled on, before the real ones were
        // offered.
        if !self.capabilities_known {
            return;
        }
        let modifier = match params::modifiers(format) {
            Modifiers::Choose(modifiers) => {
                let picked = self.pick_modifier(&modifiers);
                if picked.is_none() {
                    glib::g_warning!(
                        LOG_DOMAIN,
                        "cannot allocate a {}x{} GPU buffer the app can take; using shared memory",
                        self.size.0,
                        self.size.1
                    );
                    self.gpu_failed = true;
                }
                self.announce(picked);
                return;
            }
            Modifiers::Fixed(modifier) => Some(modifier),
            Modifiers::None => None,
        };

        let mut params = Vec::new();
        if let Some(modifier) = modifier {
            let (Some(gpu), Some(layout)) = (&self.gpu, self.gpu_layout) else {
                return;
            };
            self.memory = Memory::Gpu { modifier };
            let planes = if modifier == MOD_INVALID {
                1
            } else {
                gbm::Format::try_from(layout.fourcc)
                    .ok()
                    .and_then(|fourcc| {
                        gpu.gbm
                            .format_modifier_plane_count(fourcc, gbm::Modifier::from(modifier))
                    })
                    .unwrap_or(1)
            };
            let blocks = i32::try_from(planes.max(1)).unwrap_or(1);
            if gpu.timelines {
                params.push(params::meta(
                    spa_sys::SPA_META_SyncTimeline,
                    params::meta_size(size_of::<spa_sys::spa_meta_sync_timeline>()),
                ));
                params.push(params::gpu_buffers(blocks, true));
            }
            params.push(params::gpu_buffers(blocks, false));
        } else {
            self.memory = Memory::Shared;
            let stride = self.size.0 * 4;
            params.push(params::shared_buffers(stride, stride * self.size.1));
        }
        let region = size_of::<spa_sys::spa_meta_region>();
        params.push(params::meta(
            spa_sys::SPA_META_VideoDamage,
            params::meta_size_range(
                region * params::DAMAGE_REGIONS,
                region,
                region * params::DAMAGE_REGIONS,
            ),
        ));
        params.push(params::meta(
            spa_sys::SPA_META_VideoTransform,
            params::meta_size(size_of::<spa_sys::spa_meta_videotransform>()),
        ));
        if self.pointer.is_some() {
            params.push(params::meta(
                spa_sys::SPA_META_Cursor,
                params::meta_size(params::CURSOR_META_SIZE),
            ));
        }
        self.update_params(&params);
    }

    fn pick_modifier(&self, modifiers: &[u64]) -> Option<u64> {
        let (gpu, layout) = (self.gpu.as_ref()?, self.gpu_layout?);
        let fourcc = gbm::Format::try_from(layout.fourcc).ok()?;
        let (width, height) = (self.size.0.unsigned_abs(), self.size.1.unsigned_abs());
        let explicit: Vec<u64> = modifiers
            .iter()
            .copied()
            .filter(|&modifier| modifier != MOD_INVALID)
            .collect();
        if !explicit.is_empty()
            && let Ok(object) = gpu.gbm.create_buffer_object_with_modifiers2::<()>(
                width,
                height,
                fourcc,
                explicit.into_iter().map(gbm::Modifier::from),
                gbm::BufferObjectFlags::RENDERING,
            )
        {
            return Some(u64::from(object.modifier()));
        }
        (modifiers.contains(&MOD_INVALID)
            && gpu
                .gbm
                .create_buffer_object::<()>(
                    width,
                    height,
                    fourcc,
                    gbm::BufferObjectFlags::RENDERING,
                )
                .is_ok())
        .then_some(MOD_INVALID)
    }

    fn add_buffer(&mut self, buffer: Option<RawBuffer>) {
        let Some(mut buffer) = buffer else {
            return;
        };
        let types = buffer.data_types();
        let allocated = match self.memory {
            Memory::Gpu { modifier } if types & (1 << spa_sys::SPA_DATA_DmaBuf) != 0 => {
                self.allocate_gpu(&mut buffer, modifier)
            }
            Memory::Shared if types & (1 << spa_sys::SPA_DATA_MemFd) != 0 => {
                self.allocate_shared(&mut buffer)
            }
            _ => Err(AllocateError::KindNotOffered),
        };
        match allocated {
            Ok(held) => self.buffers.add(buffer, held),
            Err(error) => {
                glib::g_warning!(LOG_DOMAIN, "{error}");
                buffer.forget_planes();
                self.end();
            }
        }
    }

    fn new_buffer_id(&mut self) -> u64 {
        self.next_buffer += 1;
        self.next_buffer
    }

    fn allocate_shared(&mut self, buffer: &mut RawBuffer) -> Result<Buffer, AllocateError> {
        let layout = self.shm_layout.ok_or(AllocateError::NoShmFormat)?;
        let (width, height) = self.size;
        let stride = width * 4;
        let size = stride * height;
        let no_memory = |source| AllocateError::Memory {
            width,
            height,
            source,
        };
        let fd = rustix::fs::memfd_create("meridian-screencast", rustix::fs::MemfdFlags::CLOEXEC)
            .map_err(|error| no_memory(error.into()))?;
        File::from(fd.try_clone().map_err(AllocateError::Descriptor)?)
            .set_len(u64::from(size.unsigned_abs()))
            .map_err(no_memory)?;
        let handle = self.wayland.handle();
        let pool = self
            .wayland
            .globals
            .shm
            .create_pool(fd.as_fd(), size, &handle, ());
        let proxy = pool.create_buffer(0, width, height, stride, layout.shm, &handle, ());
        pool.destroy();
        buffer.set_plane(
            0,
            &Plane {
                kind: spa_sys::SPA_DATA_MemFd,
                fd: fd.as_raw_fd(),
                offset: 0,
                size: size.unsigned_abs(),
                stride,
                mappable: true,
            },
        );
        Ok(Buffer {
            id: self.new_buffer_id(),
            proxy,
            _descriptors: vec![fd],
            size: self.size,
            outdated: Damage::whole(width, height),
            changed: Vec::new(),
            transform: 0,
            metadata_only: false,
            sizes: vec![size.unsigned_abs()],
            timeline: None,
        })
    }

    fn allocate_gpu(
        &mut self,
        buffer: &mut RawBuffer,
        modifier: u64,
    ) -> Result<Buffer, AllocateError> {
        let (Some(gpu), Some(layout), Some(dmabuf)) = (
            self.gpu.clone(),
            self.gpu_layout,
            self.wayland.globals.dmabuf.clone(),
        ) else {
            return Err(AllocateError::NoGpu);
        };
        let (width, height) = self.size;
        let fourcc = gbm::Format::try_from(layout.fourcc)
            .map_err(|_| AllocateError::Fourcc(layout.fourcc))?;
        let flags = gbm::BufferObjectFlags::RENDERING;
        let (w, h) = (width.unsigned_abs(), height.unsigned_abs());
        let object = if modifier == MOD_INVALID {
            gpu.gbm.create_buffer_object::<()>(w, h, fourcc, flags)
        } else {
            gpu.gbm.create_buffer_object_with_modifiers2::<()>(
                w,
                h,
                fourcc,
                std::iter::once(gbm::Modifier::from(modifier)),
                flags,
            )
        }
        .map_err(|source| AllocateError::Gpu {
            width,
            height,
            source,
        })?;
        let planes = object.plane_count() as usize;
        if planes == 0 || planes > buffer.planes() {
            return Err(AllocateError::Planes(planes, buffer.planes()));
        }
        let handle = self.wayland.handle();
        let params = dmabuf.create_params(&handle, ());
        let mut descriptors = Vec::new();
        let mut sizes = Vec::new();
        for plane in 0..planes {
            let index = i32::try_from(plane).unwrap_or(0);
            let fd = object
                .fd_for_plane(index)
                .map_err(|_| AllocateError::Plane(plane))?;
            let (offset, stride) = (object.offset(index), object.stride_for_plane(index));
            params.add(
                fd.as_fd(),
                plane as u32,
                offset,
                stride,
                (modifier >> 32) as u32,
                modifier as u32,
            );
            let size = rustix::fs::seek(&fd, rustix::fs::SeekFrom::End(0))
                .map_or(0, |end| u32::try_from(end).unwrap_or(0));
            buffer.set_plane(
                plane,
                &Plane {
                    kind: spa_sys::SPA_DATA_DmaBuf,
                    fd: fd.as_raw_fd(),
                    offset,
                    size,
                    stride: stride.cast_signed(),
                    mappable: false,
                },
            );
            sizes.push(size);
            descriptors.push(fd);
        }
        let proxy = params.create_immed(
            width,
            height,
            layout.fourcc,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &handle,
            (),
        );
        params.destroy();

        let timeline = if buffer.timeline().is_some() {
            match Self::share_timeline(&gpu, buffer, planes, &mut descriptors) {
                Ok(timeline) => Some(timeline),
                Err(error) => {
                    proxy.destroy();
                    return Err(error);
                }
            }
        } else {
            None
        };
        Ok(Buffer {
            id: self.new_buffer_id(),
            proxy,
            _descriptors: descriptors,
            size: self.size,
            outdated: Damage::whole(width, height),
            changed: Vec::new(),
            transform: 0,
            metadata_only: false,
            sizes,
            timeline,
        })
    }

    fn share_timeline(
        gpu: &Rc<Gpu>,
        buffer: &mut RawBuffer,
        planes: usize,
        descriptors: &mut Vec<OwnedFd>,
    ) -> Result<Timeline, AllocateError> {
        if buffer.planes() < planes + 2 {
            return Err(AllocateError::NoRoomForTimeline);
        }
        let timeline = Self::timeline(gpu).map_err(AllocateError::Timeline)?;
        for (index, handle) in [(planes, timeline.acquire), (planes + 1, timeline.release)] {
            let fd = gpu
                .gbm
                .syncobj_to_fd(handle, false)
                .map_err(AllocateError::ShareTimeline)?;
            buffer.set_plane(
                index,
                &Plane {
                    kind: spa_sys::SPA_DATA_SyncObj,
                    fd: fd.as_raw_fd(),
                    offset: 0,
                    size: 0,
                    stride: 0,
                    mappable: false,
                },
            );
            descriptors.push(fd);
        }
        Ok(timeline)
    }

    fn timeline(gpu: &Rc<Gpu>) -> std::io::Result<Timeline> {
        let acquire = gpu.gbm.create_syncobj(false)?;
        let release = gpu.gbm.create_syncobj(false).inspect_err(|_| {
            let _ = gpu.gbm.destroy_syncobj(acquire);
        })?;
        Ok(Timeline {
            gpu: Rc::clone(gpu),
            acquire,
            release,
            point: 0,
        })
    }

    fn remove_buffer(&mut self, buffer: *mut pipewire::sys::pw_buffer) {
        let Some((mut raw, held)) = self.buffers.remove(buffer) else {
            return;
        };
        if self.current == Some(held.id) {
            self.drop_frame();
            self.current = None;
            if let Some(watch) = self.release_watch.take() {
                watch.remove();
            }
        }
        if self.filled == Some(held.id) {
            self.filled = None;
        }
        if self.spare == Some(held.id) {
            self.spare = None;
        }
        raw.forget_planes();
    }

    fn index_of(&mut self, id: u64) -> Option<usize> {
        self.buffers.iter_mut().position(|(_, held)| held.id == id)
    }

    fn held(&mut self, id: u64) -> Option<&mut Buffer> {
        self.buffers
            .iter_mut()
            .find(|(_, held)| held.id == id)
            .map(|(_, held)| held)
    }

    fn dequeue(&mut self) -> Option<u64> {
        let stream = self.stream.clone()?;
        let index = self.buffers.dequeue(&stream)?;
        self.buffers.get_mut(index).map(|(_, held)| held.id)
    }

    fn capture(&mut self) {
        let picture_waiting = self
            .filled
            .and_then(|id| self.held(id))
            .is_some_and(|held| !held.metadata_only);
        if self.frame.is_some() || picture_waiting || !self.streaming || self.ended.is_none() {
            return;
        }
        if self.current.is_none() {
            self.current = self.spare.take();
        }
        if self.current.is_none() {
            let Some(id) = self.dequeue() else {
                self.retry_later(BUSY_RETRY);
                return;
            };
            self.current = Some(id);
        }
        let Some(id) = self.current else {
            return;
        };
        let size = self.size;
        let Some(held) = self.held(id) else {
            self.current = None;
            return;
        };
        if held.size != size {
            // Made before the size changed; PipeWire replaces it once the
            // app agrees to the new size.
            self.retry_later(BUSY_RETRY);
            return;
        }
        if self.wait_for_release(id) {
            return;
        }
        let Some(held) = self.held(id) else {
            return;
        };
        let (proxy, outdated) = (held.proxy.clone(), held.outdated);
        self.next_frame += 1;
        let serial = self.next_frame;
        let hand_on = Arc::clone(&self.hand_on);
        let frame = self.session.create_frame(
            &self.wayland.handle(),
            Sink::new(move |event| hand_on(Heard::Frame(serial, event))),
        );
        self.frame_damage.clear();
        frame.attach_buffer(&proxy);
        if !outdated.empty() {
            frame.damage_buffer(
                outdated.x1,
                outdated.y1,
                outdated.x2 - outdated.x1,
                outdated.y2 - outdated.y1,
            );
        }
        frame.capture();
        self.wayland.flush();
        self.frame = Some((serial, frame));
    }

    fn drop_frame(&mut self) {
        if let Some((_, frame)) = self.frame.take() {
            frame.destroy();
        }
    }

    fn wait_for_release(&mut self, id: u64) -> bool {
        let Some(index) = self.index_of(id) else {
            return false;
        };
        let Some((raw, held)) = self.buffers.get_mut(index) else {
            return false;
        };
        let Some(timeline) = &held.timeline else {
            return false;
        };
        let unscheduled = raw.timeline().is_none_or(|meta| {
            meta.flags & spa_sys::SPA_META_SYNC_TIMELINE_UNSCHEDULED_RELEASE != 0
        });
        if timeline.point == 0 || unscheduled {
            return false;
        }
        let (gpu, release, point) = (Rc::clone(&timeline.gpu), timeline.release, timeline.point);
        if gpu
            .gbm
            .syncobj_timeline_wait(&[release], &[point], 0, true, false, false)
            .is_ok()
        {
            return false;
        }
        if self.release_watch.is_some() {
            return true;
        }
        let event = match self.release_event.as_ref() {
            Some(event) => event.try_clone(),
            None => rustix::event::eventfd(
                0,
                rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK,
            )
            .map_err(std::io::Error::from)
            .inspect(|event| {
                self.release_event = event.try_clone().ok();
            }),
        };
        let watched = event.and_then(|event| {
            gpu.gbm
                .syncobj_eventfd(release, point, event.as_fd(), false)?;
            Ok(event)
        });
        let event = match watched {
            Ok(event) => event,
            Err(error) => {
                glib::g_warning!(
                    LOG_DOMAIN,
                    "cannot wait for the app to be done with a buffer: {error}"
                );
                self.retry_later(BUSY_RETRY);
                return true;
            }
        };
        let weak = self.weak.clone();
        let watch =
            glib_unix::unix_fd_add_local(event.as_raw_fd(), glib::IOCondition::IN, move |_, _| {
                let mut count = [0; 8];
                if rustix::io::read(&event, &mut count).is_err() {
                    return glib::ControlFlow::Continue;
                }
                with_inner(&weak, |inner| {
                    inner.release_watch = None;
                    inner.capture();
                });
                glib::ControlFlow::Break
            });
        self.release_watch = Some(watch);
        true
    }

    fn frame_ready(&mut self) {
        self.drop_frame();
        let Some(id) = self.current.take() else {
            return;
        };
        let damage = std::mem::take(&mut self.frame_damage);
        let transform = self.frame_transform;
        for (_, held) in self.buffers.iter_mut() {
            if held.id == id {
                held.outdated = Damage::default();
                held.changed.clone_from(&damage);
                held.transform = transform;
                held.metadata_only = false;
            } else {
                for rectangle in &damage {
                    held.outdated.add(*rectangle);
                }
            }
        }
        if let Some(filled) = self.filled.replace(id) {
            self.spare = Some(filled);
        }
        if self.streaming {
            self.run_cycle();
        }
    }

    fn frame_failed(&mut self, reason: WEnum<FailureReason>) {
        self.drop_frame();
        // The compositor may have written some of it.
        if let Some(id) = self.current
            && let Some(held) = self.held(id)
        {
            held.outdated = Damage::whole(held.size.0, held.size.1);
        }
        if reason == WEnum::Value(FailureReason::Stopped) {
            self.end();
            return;
        }
        // New constraints bring a capture of their own with them; this is
        // for when none come.
        self.retry_later(FAILED_RETRY);
    }

    fn retry_later(&mut self, after: Duration) {
        if self.retry.is_some() {
            return;
        }
        let weak = self.weak.clone();
        self.retry = Some(glib::timeout_add_local_once(after, move || {
            with_inner(&weak, |inner| {
                inner.retry = None;
                inner.capture();
            });
        }));
    }

    fn retry_pointer(&mut self) {
        let weak = self.weak.clone();
        glib::timeout_add_local_once(FAILED_RETRY, move || {
            with_inner(&weak, |inner| {
                if let Some(pointer) = &mut inner.pointer {
                    pointer.capture();
                }
            });
        });
    }

    fn process(&mut self) {
        if let Some(id) = self.filled.take() {
            self.describe(id);
            if let (Some(stream), Some(index)) = (self.stream.clone(), self.index_of(id)) {
                self.buffers.queue(&stream, index);
            }
        }
        self.capture();
    }

    fn describe(&mut self, id: u64) {
        let Some(index) = self.index_of(id) else {
            return;
        };
        let cursor = cursor_update(self.pointer.as_ref(), self.sent_cursor_image);
        let Some((raw, held)) = self.buffers.get_mut(index) else {
            return;
        };
        if let Some(timeline) = &mut held.timeline {
            timeline.point += 1;
            let point = timeline.point;
            if let Some(meta) = raw.timeline() {
                meta.acquire_point = point;
                meta.release_point = point;
                meta.flags |= spa_sys::SPA_META_SYNC_TIMELINE_UNSCHEDULED_RELEASE;
            }
            // The compositor only says a frame is ready once the GPU is
            // done writing it, so the acquire point is reached already.
            if let Err(error) = timeline
                .gpu
                .gbm
                .syncobj_timeline_signal(&[timeline.acquire], &[point])
            {
                glib::g_warning!(LOG_DOMAIN, "cannot mark a frame written: {error}");
            }
        }
        if held.metadata_only {
            raw.set_filled(&[]);
        } else {
            raw.set_filled(&held.sizes);
        }
        let sent_image = match &cursor {
            Some((cursor, serial)) => raw.set_cursor(cursor).then_some(*serial).flatten(),
            None => None,
        };
        raw.set_transform(held.transform);
        let mut changed = held.changed.clone();
        if changed.len() > params::DAMAGE_REGIONS {
            let mut around = Damage::default();
            for rectangle in &changed {
                around.add(*rectangle);
            }
            changed = vec![around];
        }
        let regions: Vec<_> = changed
            .iter()
            .map(|rectangle| {
                (
                    rectangle.x1,
                    rectangle.y1,
                    (rectangle.x2 - rectangle.x1).unsigned_abs(),
                    (rectangle.y2 - rectangle.y1).unsigned_abs(),
                )
            })
            .collect();
        raw.set_damage(&regions);
        match (cursor, sent_image) {
            (Some((Cursor::Hidden, _)), _) => self.sent_cursor_image = 0,
            (_, Some(serial)) => self.sent_cursor_image = serial,
            _ => {}
        }
    }

    fn pointer_changed(&mut self) {
        if self.pointer_news.is_some() {
            return;
        }
        let weak = self.weak.clone();
        self.pointer_news = Some(glib::idle_add_local_once(move || {
            with_inner(&weak, |inner| {
                inner.pointer_news = None;
                inner.send_pointer();
            });
        }));
    }

    /// The picture has not changed, so the pointer goes out in a buffer of
    /// its own, if one is free. If none is, it goes with the next picture.
    fn send_pointer(&mut self) {
        if !self.streaming || self.ended.is_none() || self.filled.is_some() {
            return;
        }
        let Some(id) = self.spare.take().or_else(|| self.dequeue()) else {
            return;
        };
        if let Some(held) = self.held(id) {
            held.metadata_only = true;
            held.changed.clear();
        }
        self.filled = Some(id);
        self.run_cycle();
    }

    /// A cycle started before the last one is done can drop the buffer the
    /// last one handed over, so they go one at a time.
    fn run_cycle(&mut self) {
        if self.cycling {
            self.cycle_wanted = true;
            return;
        }
        self.cycling = true;
        self.calls.push(Call::Trigger);
    }

    fn end(&mut self) {
        if let Some(ended) = self.ended.take() {
            let _ = ended.send(());
        }
    }

    fn shut_down(&mut self) -> Remains {
        for source in [
            self.retry.take(),
            self.pointer_news.take(),
            self.release_watch.take(),
        ]
        .into_iter()
        .flatten()
        {
            source.remove();
        }
        self.drop_frame();
        // While the stream still has them, so that it does not close what
        // it did not open once it goes.
        for (mut raw, _) in self.buffers.clear() {
            raw.forget_planes();
        }
        self.pointer = None;
        self.session.destroy();
        self.wayland.flush();
        (
            self.listener.take(),
            self.trigger_done.take(),
            self.stream.take(),
        )
    }
}

fn cursor_update(pointer: Option<&Pointer>, sent_image: u64) -> Option<(Cursor<'_>, Option<u64>)> {
    let pointer = pointer?;
    if !pointer.shown() {
        return Some((Cursor::Hidden, None));
    }
    let image = &pointer.image;
    let new = image.serial != sent_image;
    Some((
        Cursor::Shown {
            position: pointer.position,
            hotspot: pointer.hotspot,
            image: new.then_some(CursorImage {
                format: image.format,
                size: (image.width, image.height),
                stride: image.stride,
                pixels: &image.pixels,
            }),
        },
        new.then_some(image.serial),
    ))
}
