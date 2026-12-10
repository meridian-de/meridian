//! PipeWire camera video capture stream supporting DMABUF and shared-memory
//! frames from either `org.freedesktop.portal.Camera` (`OpenPipeWireRemote` fd)
//! or a direct PipeWire connection.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fmt, io,
    os::fd::{AsFd, BorrowedFd, OwnedFd, RawFd},
    ptr::{self, NonNull},
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Instant,
};

use drm_fourcc::DrmFourcc;
use pipewire::{
    context::ContextRc,
    core::{CoreRc, Listener as CoreListener},
    keys,
    main_loop::MainLoopRc,
    properties::properties,
    spa::{
        buffer::DataType,
        param::{
            ParamType,
            video::{VideoFlags, VideoFormat, VideoInfoRaw},
        },
        pod::{ChoiceValue, Object, Pod, Property, PropertyFlags, Value},
        sys as spa_sys,
        utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Id, Rectangle},
    },
    stream::{StreamFlags, StreamListener, StreamRc, StreamState},
    sys as pw_sys,
};

use crate::{PipeWireError, object_of, property, serialized};

const DRM_MOD_LINEAR: u64 = 0;
/// Maximum bytes mapped from a single DMABUF camera plane (128 MiB, enough for
/// 4K RGBA/YUV planes while bounding untrusted sizes before `mmap`).
const MAX_DMABUF_PLANE_BYTES: usize = 128 << 20;
const DMA_BUF_SYNC_READ: u64 = 1 << 0;
const DMA_BUF_SYNC_START: u64 = 0 << 2;
const DMA_BUF_SYNC_END: u64 = 1 << 2;
const DMA_BUF_IOCTL_SYNC: rustix::ioctl::Opcode = rustix::ioctl::opcode::write::<u64>(b'b', 0);

/// YUV color matrix negotiated for a camera stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum CameraColorMatrix {
    #[default]
    Bt601,
    Bt709,
    Bt2020,
}

impl CameraColorMatrix {
    fn from_spa(matrix: u32) -> Self {
        match matrix {
            spa_sys::SPA_VIDEO_COLOR_MATRIX_BT709 => Self::Bt709,
            spa_sys::SPA_VIDEO_COLOR_MATRIX_BT2020 => Self::Bt2020,
            _ => Self::Bt601,
        }
    }
}

/// Pixel format negotiated for CPU-mapped camera frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CameraPixelFormat {
    Nv12,
    I420,
    Bgra,
    Rgba,
    Bgrx,
    Rgbx,
    Yuy2,
}

impl CameraPixelFormat {
    fn from_spa(fmt: VideoFormat) -> Option<Self> {
        match fmt {
            VideoFormat::NV12 => Some(Self::Nv12),
            VideoFormat::I420 => Some(Self::I420),
            VideoFormat::BGRA => Some(Self::Bgra),
            VideoFormat::RGBA => Some(Self::Rgba),
            VideoFormat::BGRx => Some(Self::Bgrx),
            VideoFormat::RGBx => Some(Self::Rgbx),
            VideoFormat::YUY2 => Some(Self::Yuy2),
            _ => None,
        }
    }

    /// Matching DRM fourcc for DMABUF import.
    #[must_use]
    pub const fn drm_fourcc(self) -> u32 {
        match self {
            Self::Nv12 => DrmFourcc::Nv12 as u32,
            Self::I420 => DrmFourcc::Yuv420 as u32,
            Self::Bgra => DrmFourcc::Argb8888 as u32,
            Self::Rgba => DrmFourcc::Abgr8888 as u32,
            Self::Bgrx => DrmFourcc::Xrgb8888 as u32,
            Self::Rgbx => DrmFourcc::Xbgr8888 as u32,
            Self::Yuy2 => DrmFourcc::Yuyv as u32,
        }
    }

    /// Resolves a [`CameraPixelFormat`] from a DRM fourcc value.
    #[must_use]
    pub const fn from_drm_fourcc(fourcc: u32) -> Option<Self> {
        const NV12: u32 = DrmFourcc::Nv12 as u32;
        const I420: u32 = DrmFourcc::Yuv420 as u32;
        const BGRA: u32 = DrmFourcc::Argb8888 as u32;
        const RGBA: u32 = DrmFourcc::Abgr8888 as u32;
        const BGRX: u32 = DrmFourcc::Xrgb8888 as u32;
        const RGBX: u32 = DrmFourcc::Xbgr8888 as u32;
        const YUY2: u32 = DrmFourcc::Yuyv as u32;
        match fourcc {
            NV12 => Some(Self::Nv12),
            I420 => Some(Self::I420),
            BGRA => Some(Self::Bgra),
            RGBA => Some(Self::Rgba),
            BGRX => Some(Self::Bgrx),
            RGBX => Some(Self::Rgbx),
            YUY2 => Some(Self::Yuy2),
            _ => None,
        }
    }
}

/// One plane of a DMABUF camera frame.
#[derive(Debug)]
pub struct CameraPlane {
    pub fd: OwnedFd,
    pub offset: u32,
    pub stride: u32,
}

/// Payload of a captured [`CameraFrame`].
#[derive(Debug)]
pub enum CameraFrameData {
    Dmabuf {
        fourcc: u32,
        modifier: u64,
        planes: Vec<CameraPlane>,
        color_matrix: CameraColorMatrix,
        full_range: bool,
    },
    Pixels {
        format: CameraPixelFormat,
        stride: u32,
        color_matrix: CameraColorMatrix,
        full_range: bool,
        bytes: Vec<u8>,
    },
}

/// CPU-accessible packed pixel payload read from a [`CameraFrame`].
#[derive(Debug, Clone)]
pub struct CameraPixels {
    pub format: CameraPixelFormat,
    pub stride: u32,
    pub color_matrix: CameraColorMatrix,
    pub full_range: bool,
    pub bytes: Vec<u8>,
}

/// Drop guard keeping an underlying PipeWire camera buffer pinned until the
/// consumer finishes reading or presenting it.
pub struct CameraFrameRelease {
    on_drop: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl CameraFrameRelease {
    /// Creates a release guard invoking `on_drop` once when dropped.
    pub fn new(on_drop: impl FnOnce() + Send + 'static) -> Self {
        Self {
            on_drop: Mutex::new(Some(Box::new(on_drop))),
        }
    }
}

impl fmt::Debug for CameraFrameRelease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CameraFrameRelease")
    }
}

impl Drop for CameraFrameRelease {
    fn drop(&mut self) {
        let callback = self
            .on_drop
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(release) = callback {
            release();
        }
    }
}

/// One frame captured from a PipeWire camera node.
#[derive(Debug)]
pub struct CameraFrame {
    pub width: u32,
    pub height: u32,
    pub pts_ns: u64,
    pub data: CameraFrameData,
    /// Optional release guard keeping the PipeWire DMABUF buffer held until dropped.
    pub release: Option<CameraFrameRelease>,
}

impl CameraFrame {
    /// Reads CPU-accessible packed pixel bytes from either [`CameraFrameData::Pixels`]
    /// or a linear [`CameraFrameData::Dmabuf`].
    ///
    /// Returns `Ok(None)` when the frame is a non-linear (tiled) DMABUF or uses an
    /// unrecognized fourcc.
    ///
    /// # Errors
    /// When mapping or inspecting a linear DMABUF file descriptor fails.
    pub fn read_linear_pixels(&self) -> io::Result<Option<CameraPixels>> {
        match &self.data {
            CameraFrameData::Pixels {
                format,
                stride,
                color_matrix,
                full_range,
                bytes,
            } => Ok(Some(CameraPixels {
                format: *format,
                stride: *stride,
                color_matrix: *color_matrix,
                full_range: *full_range,
                bytes: bytes.clone(),
            })),
            CameraFrameData::Dmabuf {
                fourcc,
                modifier,
                planes,
                color_matrix,
                full_range,
            } => {
                if *modifier != DRM_MOD_LINEAR {
                    return Ok(None);
                }
                let Some(format) = CameraPixelFormat::from_drm_fourcc(*fourcc) else {
                    return Ok(None);
                };
                if planes.is_empty() || self.width == 0 || self.height == 0 {
                    return Ok(None);
                }
                let packed = read_linear_dmabuf_planes(format, self.width, self.height, planes)?;
                Ok(packed.map(|(stride, bytes)| CameraPixels {
                    format,
                    stride,
                    color_matrix: *color_matrix,
                    full_range: *full_range,
                    bytes,
                }))
            }
        }
    }
}

/// Configuration for [`CameraStream`].
#[derive(Debug)]
pub struct CameraConfig {
    pub app_name: String,
    /// Optional PipeWire camera node name or serial (`CameraDevice::name` / `serial`).
    pub target_object: Option<String>,
    pub preferred_width: u32,
    pub preferred_height: u32,
    pub preferred_fps: u32,
    /// Optional PipeWire fd from `org.freedesktop.portal.Camera::OpenPipeWireRemote`.
    pub portal_fd: Option<OwnedFd>,
    /// Negotiates CPU-mapped shared memory ahead of DMABUF when `true`, for
    /// callers feeding frames directly to a CPU video encoder.
    pub prefer_cpu: bool,
}

impl Default for CameraConfig {
    fn default() -> Self {
        Self {
            app_name: "Meridian".to_owned(),
            target_object: None,
            preferred_width: 1280,
            preferred_height: 720,
            preferred_fps: 30,
            portal_fd: None,
            prefer_cpu: false,
        }
    }
}

enum CameraControl {
    Stop,
    ReleaseBuffer(u64),
}

struct HeldBuffers<B> {
    next_token: u64,
    live: HashMap<u64, B>,
}

impl<B: PartialEq> HeldBuffers<B> {
    fn new() -> Self {
        Self {
            next_token: 0,
            live: HashMap::new(),
        }
    }

    fn insert(&mut self, buffer: B) -> u64 {
        let token = self.next_token;
        self.next_token = self.next_token.wrapping_add(1);
        self.live.insert(token, buffer);
        token
    }

    fn take(&mut self, token: u64) -> Option<B> {
        self.live.remove(&token)
    }

    fn remove_matching(&mut self, target: &B) {
        self.live.retain(|_, value| value != target);
    }

    fn clear(&mut self) {
        self.live.clear();
    }
}

struct DmabufReleaser {
    held: Rc<RefCell<HeldBuffers<NonNull<pw_sys::pw_buffer>>>>,
    control: pipewire::channel::Sender<CameraControl>,
    alive: Arc<AtomicBool>,
}

impl DmabufReleaser {
    fn hold(&self, buffer: NonNull<pw_sys::pw_buffer>) -> CameraFrameRelease {
        let token = self.held.borrow_mut().insert(buffer);
        let control = self.control.clone();
        let alive = Arc::clone(&self.alive);
        CameraFrameRelease::new(move || {
            if alive.load(Ordering::Acquire) {
                let _ = control.send(CameraControl::ReleaseBuffer(token));
            }
        })
    }
}

/// Active PipeWire camera capture stream.
pub struct CameraStream {
    alive: Arc<AtomicBool>,
    control: pipewire::channel::Sender<CameraControl>,
    thread: Option<thread::JoinHandle<()>>,
}

impl CameraStream {
    /// Starts capturing frames from a PipeWire camera and invokes `on_frame` on
    /// the camera worker thread for each received frame.
    ///
    /// # Errors
    /// When PipeWire cannot be reached or the stream fails to connect.
    pub fn start(
        config: CameraConfig,
        on_frame: impl FnMut(CameraFrame) + Send + 'static,
    ) -> Result<Self, PipeWireError> {
        let alive = Arc::new(AtomicBool::new(true));
        let (control_tx, control_rx) = pipewire::channel::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), PipeWireError>>();

        let worker_alive = Arc::clone(&alive);
        let worker_control = control_tx.clone();
        let thread = thread::Builder::new()
            .name("meridian-camera".to_owned())
            .spawn(move || {
                run_camera_thread(
                    config,
                    &worker_alive,
                    worker_control,
                    control_rx,
                    &ready_tx,
                    on_frame,
                );
            })?;

        ready_rx.recv().map_err(|_| PipeWireError::ThreadEnded)??;
        Ok(Self {
            alive,
            control: control_tx,
            thread: Some(thread),
        })
    }

    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    /// Stops capture and waits for the camera thread to exit.
    /// Avoid calling on the UI main loop; dropping [`CameraStream`] stops asynchronously.
    pub fn stop(mut self) {
        let _ = self.control.send(CameraControl::Stop);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CameraStream {
    fn drop(&mut self) {
        let _ = self.control.send(CameraControl::Stop);
        drop(self.thread.take());
    }
}

#[derive(Clone, Copy)]
struct NegotiatedVideo {
    format: CameraPixelFormat,
    width: u32,
    height: u32,
    modifier: u64,
    has_modifier: bool,
    color_matrix: CameraColorMatrix,
    full_range: bool,
}

struct CameraSetup {
    main_loop: MainLoopRc,
    _context: ContextRc,
    _core: CoreRc,
    _core_listener: CoreListener,
    stream: StreamRc,
    listener: StreamListener<()>,
    held: Rc<RefCell<HeldBuffers<NonNull<pw_sys::pw_buffer>>>>,
}

fn setup_camera_stream(
    config: CameraConfig,
    started: Instant,
    control_tx: pipewire::channel::Sender<CameraControl>,
    alive: Arc<AtomicBool>,
    mut on_frame: impl FnMut(CameraFrame) + Send + 'static,
) -> Result<CameraSetup, PipeWireError> {
    pipewire::init();
    let main_loop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&main_loop, None)?;
    let core = match config.portal_fd {
        Some(fd) => context.connect_fd_rc(fd, None)?,
        None => context.connect_rc(None)?,
    };
    let quit_core = main_loop.clone();
    let core_listener = core
        .add_listener_local()
        .error(move |id, _seq, res, message| {
            if id == pw_sys::PW_ID_CORE {
                tracing::warn!("PipeWire camera core error ({res}): {message}");
                quit_core.quit();
            }
        })
        .register();
    let mut props = properties! {
        *keys::MEDIA_TYPE => "Video",
        *keys::MEDIA_CATEGORY => "Capture",
        *keys::MEDIA_ROLE => "Camera",
        *keys::APP_NAME => config.app_name.as_str(),
        *keys::MEDIA_NAME => "Camera capture",
    };
    if let Some(target) = config.target_object.as_deref() {
        props.insert(*keys::TARGET_OBJECT, target);
    }
    let stream = StreamRc::new(core.clone(), "meridian-camera", props)?;
    let negotiated: Rc<Cell<Option<NegotiatedVideo>>> = Rc::new(Cell::new(None));
    let neg_param = Rc::clone(&negotiated);
    let neg_proc = Rc::clone(&negotiated);
    let held: Rc<RefCell<HeldBuffers<NonNull<pw_sys::pw_buffer>>>> =
        Rc::new(RefCell::new(HeldBuffers::new()));
    let held_remove = Rc::clone(&held);
    let releaser = DmabufReleaser {
        held: Rc::clone(&held),
        control: control_tx,
        alive,
    };
    let quit_stream = main_loop.clone();

    let listener = stream
        .add_local_listener()
        .state_changed(move |_stream, (), _old, new| {
            if let StreamState::Error(msg) = new {
                tracing::warn!("PipeWire camera stream error: {msg}");
                quit_stream.quit();
            }
        })
        .param_changed(move |stream, (), id, param| {
            handle_camera_param_changed(stream, id, param, &neg_param);
        })
        .remove_buffer(move |_stream, (), raw_buf| {
            if let Some(ptr) = NonNull::new(raw_buf) {
                held_remove.borrow_mut().remove_matching(&ptr);
            }
        })
        .process(move |stream, ()| {
            handle_camera_process(stream, &neg_proc, started, &releaser, &mut on_frame);
        })
        .register()?;

    let pref_w = config.preferred_width.clamp(160, 3840);
    let pref_h = config.preferred_height.clamp(120, 2160);
    let pref_fps = config.preferred_fps.clamp(1, 60);
    let dmabuf_bytes = video_enum_format_dmabuf_pod(pref_w, pref_h, pref_fps);
    let shm_bytes = video_enum_format_pod(pref_w, pref_h, pref_fps);
    let dmabuf_pod = Pod::from_bytes(&dmabuf_bytes).ok_or(pipewire::Error::CreationFailed)?;
    let shm_pod = Pod::from_bytes(&shm_bytes).ok_or(pipewire::Error::CreationFailed)?;
    let mut params = if config.prefer_cpu {
        [shm_pod, dmabuf_pod]
    } else {
        [dmabuf_pod, shm_pod]
    };
    stream.connect(
        Direction::Input,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;
    Ok(CameraSetup {
        main_loop,
        _context: context,
        _core: core,
        _core_listener: core_listener,
        stream,
        listener,
        held,
    })
}

/// Returns the mutable slice of `spa_data` plane descriptors owned by a
/// dequeued PipeWire buffer.
///
/// # Safety
/// `raw` must point to a valid `pw_buffer` dequeued from an active PipeWire
/// stream on the PipeWire main-loop thread, and no other reference to its
/// `spa_data` array may exist for lifetime `'a`.
#[expect(
    unsafe_code,
    reason = "reads spa_buffer plane descriptors from a dequeued PipeWire pw_buffer"
)]
unsafe fn buffer_datas_mut<'a>(
    raw: NonNull<pw_sys::pw_buffer>,
) -> &'a mut [pipewire::spa::buffer::Data] {
    // SAFETY: caller dequeued `raw` from the active stream on the PipeWire thread.
    let spa_buf: *mut spa_sys::spa_buffer = unsafe { raw.as_ref().buffer };
    if spa_buf.is_null() {
        return &mut [];
    }
    // SAFETY: `spa_buf` is non-null and owned by the dequeued PipeWire buffer.
    let (n_datas, datas) = unsafe { ((*spa_buf).n_datas, (*spa_buf).datas) };
    let Ok(len) = usize::try_from(n_datas) else {
        return &mut [];
    };
    if len == 0 || datas.is_null() {
        return &mut [];
    }
    // SAFETY: `spa_buf` exposes `len` initialized `spa_data` entries.
    unsafe { std::slice::from_raw_parts_mut(datas.cast::<pipewire::spa::buffer::Data>(), len) }
}

#[expect(
    unsafe_code,
    reason = "dequeues and defers requeuing raw PipeWire buffers across DMABUF consumer lifetimes"
)]
fn handle_camera_process(
    stream: &pipewire::stream::Stream,
    negotiated: &Cell<Option<NegotiatedVideo>>,
    started: Instant,
    releaser: &DmabufReleaser,
    on_frame: &mut impl FnMut(CameraFrame),
) {
    // SAFETY: invoked on the PipeWire stream's process callback thread.
    let Some(raw_ptr) = NonNull::new(unsafe { stream.dequeue_raw_buffer() }) else {
        return;
    };
    let Some(info) = negotiated.get() else {
        // SAFETY: returning buffer immediately before format negotiation completes.
        unsafe { stream.queue_raw_buffer(raw_ptr.as_ptr()) };
        return;
    };
    // SAFETY: `raw_ptr` is exclusively dequeued until re-queued below or via `ReleaseBuffer`.
    let datas = unsafe { buffer_datas_mut(raw_ptr) };
    let pts_ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let Some(mut frame) = extract_frame(datas, info, pts_ns) else {
        // SAFETY: frame extraction failed; return the unused buffer immediately.
        unsafe { stream.queue_raw_buffer(raw_ptr.as_ptr()) };
        return;
    };
    if matches!(frame.data, CameraFrameData::Dmabuf { .. }) {
        frame.release = Some(releaser.hold(raw_ptr));
    } else {
        // SAFETY: CPU pixels were copied synchronously out of the buffer.
        unsafe { stream.queue_raw_buffer(raw_ptr.as_ptr()) };
    }
    on_frame(frame);
}

fn handle_camera_param_changed(
    stream: &pipewire::stream::Stream,
    id: u32,
    param: Option<&Pod>,
    negotiated: &Cell<Option<NegotiatedVideo>>,
) {
    if id != ParamType::Format.as_raw() {
        return;
    }
    let Some(pod) = param else {
        return;
    };
    let mut info = VideoInfoRaw::new();
    if info.parse(pod).is_err() {
        return;
    }
    let Some(format) = CameraPixelFormat::from_spa(info.format()) else {
        return;
    };
    let size = info.size();
    if size.width == 0 || size.height == 0 {
        return;
    }
    if info
        .flags()
        .contains(VideoFlags::MODIFIER_FIXATION_REQUIRED)
    {
        let fr = info.framerate();
        let fps = fr
            .num
            .checked_div(fr.denom)
            .map_or(30, |fps| fps.clamp(1, 60));
        let fixated_bytes = fixated_dmabuf_format_pod(&info);
        let shm_bytes = video_enum_format_pod(size.width, size.height, fps);
        if let (Some(fixated_pod), Some(shm_pod)) =
            (Pod::from_bytes(&fixated_bytes), Pod::from_bytes(&shm_bytes))
        {
            let _ = stream.update_params(&mut [fixated_pod, shm_pod]);
        }
        return;
    }
    let has_modifier = object_of(Some(pod)).is_some_and(|obj| {
        obj.properties
            .iter()
            .any(|p| p.key == spa_sys::SPA_FORMAT_VIDEO_modifier)
    });
    let modifier = if has_modifier {
        info.modifier()
    } else {
        DRM_MOD_LINEAR
    };
    let color_matrix = CameraColorMatrix::from_spa(info.color_matrix());
    let full_range = info.color_range() == spa_sys::SPA_VIDEO_COLOR_RANGE_0_255;
    negotiated.set(Some(NegotiatedVideo {
        format,
        width: size.width,
        height: size.height,
        modifier,
        has_modifier,
        color_matrix,
        full_range,
    }));
    let buf_pod_bytes = buffer_params_pod(has_modifier);
    if let Some(buf_pod) = Pod::from_bytes(&buf_pod_bytes) {
        let _ = stream.update_params(&mut [buf_pod]);
    }
}

fn run_camera_thread(
    config: CameraConfig,
    alive: &Arc<AtomicBool>,
    control_tx: pipewire::channel::Sender<CameraControl>,
    control_rx: pipewire::channel::Receiver<CameraControl>,
    ready_tx: &mpsc::Sender<Result<(), PipeWireError>>,
    on_frame: impl FnMut(CameraFrame) + Send + 'static,
) {
    let CameraSetup {
        main_loop,
        _context,
        _core,
        _core_listener,
        stream,
        listener,
        held,
    } = match setup_camera_stream(
        config,
        Instant::now(),
        control_tx,
        Arc::clone(alive),
        on_frame,
    ) {
        Ok(parts) => parts,
        Err(err) => {
            alive.store(false, Ordering::Release);
            let _ = ready_tx.send(Err(err));
            return;
        }
    };
    let _ = ready_tx.send(Ok(()));
    let quit_loop = main_loop.clone();
    let release_stream = stream.clone();
    let release_held = Rc::clone(&held);
    let ctrl = control_rx.attach(main_loop.loop_(), move |cmd| match cmd {
        CameraControl::Stop => quit_loop.quit(),
        CameraControl::ReleaseBuffer(token) => {
            if let Some(ptr) = release_held.borrow_mut().take(token) {
                #[expect(
                    unsafe_code,
                    reason = "requeues a held PipeWire buffer on the stream main-loop thread"
                )]
                // SAFETY: `ptr` was dequeued from `release_stream` and has not been
                // invalidated by `remove_buffer`.
                unsafe {
                    release_stream.queue_raw_buffer(ptr.as_ptr());
                }
            }
        }
    });
    main_loop.run();
    alive.store(false, Ordering::Release);
    drop(ctrl);
    held.borrow_mut().clear();
    drop(listener);
    drop(stream);
}

fn extract_frame(
    datas: &mut [pipewire::spa::buffer::Data],
    info: NegotiatedVideo,
    pts_ns: u64,
) -> Option<CameraFrame> {
    let first = datas.first()?;
    if first.type_() == DataType::DmaBuf {
        if !info.has_modifier {
            return None;
        }
        let mut planes = Vec::with_capacity(datas.len());
        for data in datas.iter() {
            let raw_fd: RawFd = data.fd();
            if raw_fd < 0 {
                return None;
            }
            #[expect(
                unsafe_code,
                reason = "duplicating PipeWire DMABUF fd from dequeued buffer"
            )]
            // SAFETY: `raw_fd` is owned by the dequeued PipeWire buffer for the duration of
            // this `process` callback; `fcntl_dupfd_cloexec` creates an independent `OwnedFd`.
            let borrowed = unsafe { BorrowedFd::borrow_raw(raw_fd) };
            let fd = rustix::io::fcntl_dupfd_cloexec(borrowed, 0).ok()?;
            let chunk = data.chunk();
            let stride = u32::try_from(chunk.stride()).ok().filter(|&s| s > 0)?;
            planes.push(CameraPlane {
                fd,
                offset: chunk.offset(),
                stride,
            });
        }
        return Some(CameraFrame {
            width: info.width,
            height: info.height,
            pts_ns,
            data: CameraFrameData::Dmabuf {
                fourcc: info.format.drm_fourcc(),
                modifier: info.modifier,
                planes,
                color_matrix: info.color_matrix,
                full_range: info.full_range,
            },
            release: None,
        });
    }

    let mut raw_planes: Vec<(&[u8], u32)> = Vec::with_capacity(datas.len());
    for data in datas.iter_mut() {
        let offset = data.chunk().offset() as usize;
        let size = data.chunk().size() as usize;
        let stride = u32::try_from(data.chunk().stride()).unwrap_or(0);
        let slice = data.data()?;
        let end = offset.saturating_add(size).min(slice.len());
        if end <= offset {
            return None;
        }
        raw_planes.push((&slice[offset..end], stride));
    }
    let (stride, bytes) = pack_cpu_planes(info.format, info.width, info.height, &raw_planes)?;
    Some(CameraFrame {
        width: info.width,
        height: info.height,
        pts_ns,
        data: CameraFrameData::Pixels {
            format: info.format,
            stride,
            color_matrix: info.color_matrix,
            full_range: info.full_range,
            bytes,
        },
        release: None,
    })
}

#[expect(
    unsafe_code,
    reason = "issues Linux DMA_BUF_IOCTL_SYNC to synchronize CPU read access"
)]
fn dmabuf_sync(fd: BorrowedFd<'_>, flags: u64) -> io::Result<bool> {
    loop {
        // SAFETY: `DMA_BUF_IOCTL_SYNC` takes a `struct dma_buf_sync { __u64 flags; }`.
        let result = unsafe {
            rustix::ioctl::ioctl(
                fd,
                rustix::ioctl::Setter::<DMA_BUF_IOCTL_SYNC, u64>::new(flags),
            )
        };
        match result {
            Ok(()) => return Ok(true),
            // Non-dmabuf fds (such as regular files or memfds) do not implement DMA_BUF_IOCTL_SYNC.
            Err(rustix::io::Errno::NOTTY | rustix::io::Errno::INVAL) => return Ok(false),
            // Retry when interrupted waiting on an active GPU/ISP fence.
            Err(rustix::io::Errno::INTR) => {}
            Err(err) => return Err(io::Error::from(err)),
        }
    }
}

struct DmabufMap<'a> {
    ptr: *mut core::ffi::c_void,
    len: usize,
    fd: BorrowedFd<'a>,
}

impl<'a> DmabufMap<'a> {
    #[expect(
        unsafe_code,
        reason = "maps a synchronized linear DMABUF fd read-only for volatile CPU copy"
    )]
    fn map_synced(fd: BorrowedFd<'a>, len: usize) -> io::Result<Self> {
        // SAFETY: `fd` is an open dmabuf whose sync bracket started above, and
        // `len` is bounded by `fstat` size.
        let ptr = unsafe {
            rustix::mm::mmap(
                ptr::null_mut(),
                len,
                rustix::mm::ProtFlags::READ,
                rustix::mm::MapFlags::SHARED,
                fd,
                0,
            )
        }
        .map_err(|err| {
            let _ = dmabuf_sync(fd, DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ);
            io::Error::from(err)
        })?;
        Ok(Self { ptr, len, fd })
    }

    #[expect(
        unsafe_code,
        reason = "reads mapped DMABUF memory through raw pointers without creating &[u8]"
    )]
    fn copy_range(&self, offset: usize) -> Vec<u8> {
        let len = self.len.saturating_sub(offset);
        // SAFETY: `self.ptr..self.ptr + self.len` is a valid read-only mapping
        // held inside an active `DMA_BUF_SYNC_START..DMA_BUF_SYNC_END` bracket.
        unsafe { copy_from_volatile(self.ptr.cast::<u8>().add(offset), len) }
    }
}

impl Drop for DmabufMap<'_> {
    #[expect(
        unsafe_code,
        reason = "ends CPU read sync and unmaps the DMABUF mapping"
    )]
    fn drop(&mut self) {
        let _ = dmabuf_sync(self.fd, DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ);
        // SAFETY: `self.ptr` and `self.len` came from `rustix::mm::mmap`.
        let _ = unsafe { rustix::mm::munmap(self.ptr, self.len) };
    }
}

/// Copies `len` bytes from `src` using volatile reads without forming a shared
/// Rust slice over memory that an external producer or device may alias.
///
/// # Safety
/// `src` must be valid for reads of `len` contiguous bytes for the duration of
/// this call.
#[expect(
    unsafe_code,
    reason = "performs volatile reads over mapped DMABUF memory without &[u8] aliasing"
)]
unsafe fn copy_from_volatile(src: *const u8, len: usize) -> Vec<u8> {
    let mut dst = vec![0u8; len];
    let mut i = 0;
    // SAFETY: caller guarantees `src..src + len` is readable; word reads are
    // gated on `align_of::<u64>()` and `i + size_of::<u64>() <= len`.
    unsafe {
        while i < len && !(src.add(i) as usize).is_multiple_of(align_of::<u64>()) {
            dst[i] = ptr::read_volatile(src.add(i));
            i += 1;
        }
        while i + size_of::<u64>() <= len {
            #[expect(
                clippy::cast_ptr_alignment,
                reason = "prefix loop advances src.add(i) to align_of::<u64>()"
            )]
            let word = ptr::read_volatile(src.add(i).cast::<u64>());
            dst[i..i + size_of::<u64>()].copy_from_slice(&word.to_ne_bytes());
            i += size_of::<u64>();
        }
        while i < len {
            dst[i] = ptr::read_volatile(src.add(i));
            i += 1;
        }
    }
    dst
}

fn pread_plane_bytes(fd: BorrowedFd<'_>, offset: usize, len: usize) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; len];
    let mut done = 0;
    while done < len {
        let at = u64::try_from(offset + done)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "plane offset overflow"))?;
        match rustix::io::pread(fd, &mut buf[done..], at) {
            Ok(0) => {
                buf.truncate(done);
                break;
            }
            Ok(read) => done += read,
            Err(rustix::io::Errno::INTR) => {}
            Err(err) => return Err(io::Error::from(err)),
        }
    }
    Ok(buf)
}

fn read_plane_bytes(fd: BorrowedFd<'_>, offset: usize, file_len: usize) -> io::Result<Vec<u8>> {
    if dmabuf_sync(fd, DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ)? {
        let map = DmabufMap::map_synced(fd, file_len)?;
        return Ok(map.copy_range(offset));
    }
    pread_plane_bytes(fd, offset, file_len - offset)
}

fn read_linear_dmabuf_planes(
    format: CameraPixelFormat,
    width: u32,
    height: u32,
    planes: &[CameraPlane],
) -> io::Result<Option<(u32, Vec<u8>)>> {
    let mut owned = Vec::with_capacity(planes.len());
    for plane in planes {
        let stat = rustix::fs::fstat(&plane.fd).map_err(io::Error::from)?;
        let file_len = usize::try_from(stat.st_size).unwrap_or(0);
        if file_len == 0 || file_len > MAX_DMABUF_PLANE_BYTES {
            return Ok(None);
        }
        let offset = plane.offset as usize;
        if offset >= file_len {
            return Ok(None);
        }
        owned.push((
            read_plane_bytes(plane.fd.as_fd(), offset, file_len)?,
            plane.stride,
        ));
    }
    let raw_planes: Vec<(&[u8], u32)> = owned
        .iter()
        .map(|(bytes, stride)| (bytes.as_slice(), *stride))
        .collect();
    Ok(pack_cpu_planes(format, width, height, &raw_planes))
}

fn pack_cpu_planes(
    format: CameraPixelFormat,
    width: u32,
    height: u32,
    planes: &[(&[u8], u32)],
) -> Option<(u32, Vec<u8>)> {
    let (first_bytes, first_stride) = *planes.first()?;
    let y_stride = if first_stride > 0 {
        first_stride
    } else {
        default_stride(format, width)
    };
    if planes.len() == 1 {
        return Some((y_stride, first_bytes.to_vec()));
    }
    let w = width as usize;
    let h = height as usize;
    match format {
        CameraPixelFormat::Nv12 if planes.len() >= 2 => {
            let (uv_bytes, raw_uv_stride) = planes[1];
            let uv_rows = h.div_ceil(2);
            let uv_row_bytes = w.div_ceil(2).checked_mul(2)?;
            let uv_stride = if raw_uv_stride > 0 {
                raw_uv_stride as usize
            } else {
                uv_row_bytes
            };
            let y_stride_usize = y_stride as usize;
            let out_stride = u32::try_from(w.max(uv_row_bytes)).ok()?;
            let out_stride_usize = out_stride as usize;
            if y_stride_usize < w
                || uv_stride < uv_row_bytes
                || first_bytes.len() < y_stride_usize.checked_mul(h)?
                || uv_bytes.len() < uv_stride.checked_mul(uv_rows)?
            {
                return None;
            }
            let y_out_len = out_stride_usize.checked_mul(h)?;
            let uv_out_len = out_stride_usize.checked_mul(uv_rows)?;
            let mut out = vec![0u8; y_out_len.checked_add(uv_out_len)?];
            for row in 0..h {
                out[row * out_stride_usize..row * out_stride_usize + w]
                    .copy_from_slice(&first_bytes[row * y_stride_usize..row * y_stride_usize + w]);
            }
            let uv_dst = &mut out[y_out_len..];
            for row in 0..uv_rows {
                uv_dst[row * out_stride_usize..row * out_stride_usize + uv_row_bytes]
                    .copy_from_slice(&uv_bytes[row * uv_stride..row * uv_stride + uv_row_bytes]);
            }
            Some((out_stride, out))
        }
        CameraPixelFormat::I420 if planes.len() >= 3 => {
            let (blue_bytes, blue_raw_stride) = planes[1];
            let (red_bytes, red_raw_stride) = planes[2];
            let uv_w = w.div_ceil(2);
            let uv_h = h.div_ceil(2);
            let y_stride_usize = y_stride as usize;
            let blue_stride = if blue_raw_stride > 0 {
                blue_raw_stride as usize
            } else {
                uv_w
            };
            let red_stride = if red_raw_stride > 0 {
                red_raw_stride as usize
            } else {
                uv_w
            };
            if y_stride_usize < w
                || blue_stride < uv_w
                || red_stride < uv_w
                || first_bytes.len() < y_stride_usize.checked_mul(h)?
                || blue_bytes.len() < blue_stride.checked_mul(uv_h)?
                || red_bytes.len() < red_stride.checked_mul(uv_h)?
            {
                return None;
            }
            let y_out_len = w.checked_mul(h)?;
            let uv_out_len = uv_w.checked_mul(uv_h)?;
            let mut out = vec![0u8; y_out_len.checked_add(uv_out_len.checked_mul(2)?)?];
            for row in 0..h {
                out[row * w..(row + 1) * w]
                    .copy_from_slice(&first_bytes[row * y_stride_usize..row * y_stride_usize + w]);
            }
            let blue_dst = &mut out[y_out_len..y_out_len + uv_out_len];
            for row in 0..uv_h {
                blue_dst[row * uv_w..(row + 1) * uv_w]
                    .copy_from_slice(&blue_bytes[row * blue_stride..row * blue_stride + uv_w]);
            }
            let red_dst = &mut out[y_out_len + uv_out_len..];
            for row in 0..uv_h {
                red_dst[row * uv_w..(row + 1) * uv_w]
                    .copy_from_slice(&red_bytes[row * red_stride..row * red_stride + uv_w]);
            }
            Some((width, out))
        }
        _ => Some((y_stride, first_bytes.to_vec())),
    }
}

fn default_stride(format: CameraPixelFormat, width: u32) -> u32 {
    match format {
        CameraPixelFormat::Nv12 | CameraPixelFormat::I420 => width,
        CameraPixelFormat::Yuy2 => width.saturating_mul(2),
        CameraPixelFormat::Bgra
        | CameraPixelFormat::Rgba
        | CameraPixelFormat::Bgrx
        | CameraPixelFormat::Rgbx => width.saturating_mul(4),
    }
}

/// Builds a PipeWire `SPA_PARAM_EnumFormat` pod for camera video capture (SHM fallback).
#[must_use]
pub fn video_enum_format_pod(width: u32, height: u32, fps: u32) -> Vec<u8> {
    build_video_enum_format_pod(width, height, fps, false)
}

fn video_enum_format_dmabuf_pod(width: u32, height: u32, fps: u32) -> Vec<u8> {
    build_video_enum_format_pod(width, height, fps, true)
}

fn build_video_enum_format_pod(
    width: u32,
    height: u32,
    fps: u32,
    with_linear_modifier: bool,
) -> Vec<u8> {
    let formats = Value::Choice(ChoiceValue::Id(Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Enum {
            default: Id(spa_sys::SPA_VIDEO_FORMAT_NV12),
            alternatives: vec![
                Id(spa_sys::SPA_VIDEO_FORMAT_NV12),
                Id(spa_sys::SPA_VIDEO_FORMAT_I420),
                Id(spa_sys::SPA_VIDEO_FORMAT_BGRx),
                Id(spa_sys::SPA_VIDEO_FORMAT_RGBx),
                Id(spa_sys::SPA_VIDEO_FORMAT_BGRA),
                Id(spa_sys::SPA_VIDEO_FORMAT_RGBA),
                Id(spa_sys::SPA_VIDEO_FORMAT_YUY2),
            ],
        },
    )));
    let size = Value::Choice(ChoiceValue::Rectangle(Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Range {
            default: Rectangle { width, height },
            min: Rectangle {
                width: 160,
                height: 120,
            },
            max: Rectangle {
                width: 3840,
                height: 2160,
            },
        },
    )));
    let framerate = Value::Choice(ChoiceValue::Fraction(Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Range {
            default: Fraction { num: fps, denom: 1 },
            min: Fraction { num: 1, denom: 1 },
            max: Fraction { num: 60, denom: 1 },
        },
    )));
    let mut properties = vec![
        property(
            spa_sys::SPA_FORMAT_mediaType,
            Value::Id(Id(spa_sys::SPA_MEDIA_TYPE_video)),
        ),
        property(
            spa_sys::SPA_FORMAT_mediaSubtype,
            Value::Id(Id(spa_sys::SPA_MEDIA_SUBTYPE_raw)),
        ),
        property(spa_sys::SPA_FORMAT_VIDEO_format, formats),
        property(spa_sys::SPA_FORMAT_VIDEO_size, size),
        property(spa_sys::SPA_FORMAT_VIDEO_framerate, framerate),
    ];
    if with_linear_modifier {
        properties.push(Property {
            key: spa_sys::SPA_FORMAT_VIDEO_modifier,
            flags: PropertyFlags::from_bits_truncate(spa_sys::SPA_POD_PROP_FLAG_MANDATORY),
            value: Value::Long(DRM_MOD_LINEAR.cast_signed()),
        });
    }
    let object = Value::Object(Object {
        type_: spa_sys::SPA_TYPE_OBJECT_Format,
        id: spa_sys::SPA_PARAM_EnumFormat,
        properties,
    });
    serialized(&object).unwrap_or_default()
}

fn fixated_dmabuf_format_pod(info: &VideoInfoRaw) -> Vec<u8> {
    let mut properties = vec![
        property(
            spa_sys::SPA_FORMAT_mediaType,
            Value::Id(Id(spa_sys::SPA_MEDIA_TYPE_video)),
        ),
        property(
            spa_sys::SPA_FORMAT_mediaSubtype,
            Value::Id(Id(spa_sys::SPA_MEDIA_SUBTYPE_raw)),
        ),
        property(
            spa_sys::SPA_FORMAT_VIDEO_format,
            Value::Id(Id(info.format().as_raw())),
        ),
        property(
            spa_sys::SPA_FORMAT_VIDEO_size,
            Value::Rectangle(info.size()),
        ),
        Property {
            key: spa_sys::SPA_FORMAT_VIDEO_modifier,
            flags: PropertyFlags::from_bits_truncate(spa_sys::SPA_POD_PROP_FLAG_MANDATORY),
            value: Value::Long(DRM_MOD_LINEAR.cast_signed()),
        },
    ];
    let framerate = info.framerate();
    if framerate.denom > 0 {
        properties.push(property(
            spa_sys::SPA_FORMAT_VIDEO_framerate,
            Value::Fraction(framerate),
        ));
    }
    let object = Value::Object(Object {
        type_: spa_sys::SPA_TYPE_OBJECT_Format,
        id: spa_sys::SPA_PARAM_EnumFormat,
        properties,
    });
    serialized(&object).unwrap_or_default()
}

fn buffer_params_pod(allow_dmabuf: bool) -> Vec<u8> {
    let mut data_types = (1i32 << spa_sys::SPA_DATA_MemFd) | (1i32 << spa_sys::SPA_DATA_MemPtr);
    if allow_dmabuf {
        data_types |= 1i32 << spa_sys::SPA_DATA_DmaBuf;
    }
    let object = Value::Object(Object {
        type_: spa_sys::SPA_TYPE_OBJECT_ParamBuffers,
        id: spa_sys::SPA_PARAM_Buffers,
        properties: vec![property(
            spa_sys::SPA_PARAM_BUFFERS_dataType,
            Value::Int(data_types),
        )],
    });
    serialized(&object).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object_of;

    #[test]
    fn video_enum_format_serializes_valid_pod() {
        let bytes = video_enum_format_pod(1280, 720, 30);
        let obj = object_of(Pod::from_bytes(&bytes)).expect("valid video format pod");
        assert_eq!(obj.type_, spa_sys::SPA_TYPE_OBJECT_Format);
        assert_eq!(obj.id, spa_sys::SPA_PARAM_EnumFormat);
        assert_eq!(obj.properties.len(), 5);

        let dmabuf_bytes = video_enum_format_dmabuf_pod(1280, 720, 30);
        let dmabuf_obj = object_of(Pod::from_bytes(&dmabuf_bytes)).expect("valid dmabuf format");
        assert_eq!(dmabuf_obj.properties.len(), 6);
        assert!(
            dmabuf_obj
                .properties
                .iter()
                .any(|p| p.key == spa_sys::SPA_FORMAT_VIDEO_modifier)
        );
    }

    #[test]
    fn dmabuf_enum_format_omits_dont_fixate_for_single_linear_modifier() {
        let dmabuf_bytes = video_enum_format_dmabuf_pod(1280, 720, 30);
        let pod = Pod::from_bytes(&dmabuf_bytes).expect("valid dmabuf format pod");
        let obj = object_of(Some(pod)).expect("valid format object");
        let modifier_prop = obj
            .properties
            .iter()
            .find(|p| p.key == spa_sys::SPA_FORMAT_VIDEO_modifier)
            .expect("modifier property present");
        let mandatory = PropertyFlags::from_bits_truncate(spa_sys::SPA_POD_PROP_FLAG_MANDATORY);
        let dont_fixate = PropertyFlags::from_bits_truncate(spa_sys::SPA_POD_PROP_FLAG_DONT_FIXATE);
        assert!(modifier_prop.flags.contains(mandatory));
        assert!(
            !modifier_prop.flags.contains(dont_fixate),
            "single linear modifier must not suppress SPA fixation"
        );
        assert_eq!(modifier_prop.value, Value::Long(0));

        let mut parsed = VideoInfoRaw::new();
        let _ = parsed.parse(pod);
        assert!(parsed.flags().contains(VideoFlags::MODIFIER));
        assert!(
            !parsed
                .flags()
                .contains(VideoFlags::MODIFIER_FIXATION_REQUIRED)
        );
    }

    #[test]
    fn fixated_dmabuf_format_preserves_video_info_without_dont_fixate() {
        let mut info = VideoInfoRaw::new();
        info.set_format(VideoFormat::NV12);
        info.set_size(Rectangle {
            width: 1280,
            height: 720,
        });
        info.set_framerate(Fraction { num: 30, denom: 1 });
        info.set_flags(VideoFlags::MODIFIER | VideoFlags::MODIFIER_FIXATION_REQUIRED);

        let bytes = fixated_dmabuf_format_pod(&info);
        let pod = Pod::from_bytes(&bytes).expect("valid fixated format pod");
        let mut parsed = VideoInfoRaw::new();
        parsed
            .parse(pod)
            .expect("fixated pod parses as VideoInfoRaw");
        assert_eq!(parsed.format(), VideoFormat::NV12);
        assert_eq!(
            parsed.size(),
            Rectangle {
                width: 1280,
                height: 720
            }
        );
        assert_eq!(parsed.framerate(), Fraction { num: 30, denom: 1 });
        assert_eq!(parsed.modifier(), DRM_MOD_LINEAR);
        assert!(parsed.flags().contains(VideoFlags::MODIFIER));
        assert!(
            !parsed
                .flags()
                .contains(VideoFlags::MODIFIER_FIXATION_REQUIRED)
        );
    }

    #[test]
    fn buffer_params_serializes_dmabuf_and_shm() {
        let with_dmabuf = buffer_params_pod(true);
        let obj = object_of(Pod::from_bytes(&with_dmabuf)).expect("valid buffer params pod");
        assert_eq!(obj.type_, spa_sys::SPA_TYPE_OBJECT_ParamBuffers);
        let Value::Int(mask_dmabuf) = obj.properties[0].value else {
            panic!("expected Int dataType");
        };
        assert_ne!(mask_dmabuf & (1 << spa_sys::SPA_DATA_DmaBuf), 0);

        let shm_only = buffer_params_pod(false);
        let obj_shm = object_of(Pod::from_bytes(&shm_only)).expect("valid shm buffer params pod");
        let Value::Int(mask_shm) = obj_shm.properties[0].value else {
            panic!("expected Int dataType");
        };
        assert_eq!(mask_shm & (1 << spa_sys::SPA_DATA_DmaBuf), 0);
        assert_ne!(mask_shm & (1 << spa_sys::SPA_DATA_MemFd), 0);
    }

    #[test]
    fn pack_cpu_planes_handles_zero_stride_and_multiplane_nv12_and_i420() {
        // Single plane with stride == 0 falls back to default_stride.
        let single = [10u8; 4 * 2 * 4];
        let (stride, bytes) =
            pack_cpu_planes(CameraPixelFormat::Rgba, 4, 2, &[(&single, 0)]).expect("single");
        assert_eq!(stride, 16);
        assert_eq!(bytes.len(), single.len());

        // Multi-plane NV12 with padded strides packs tightly into contiguous Y + UV.
        let y = [1u8, 2, 0, 0, 3, 4, 0, 0]; // 2x2 with stride 4
        let uv = [100u8, 200, 0, 0]; // 1 UV row with stride 4
        let (stride, packed) =
            pack_cpu_planes(CameraPixelFormat::Nv12, 2, 2, &[(&y, 4), (&uv, 4)]).expect("nv12");
        assert_eq!(stride, 2);
        assert_eq!(packed, vec![1, 2, 3, 4, 100, 200]);

        // Multi-plane I420 with 3 separate planes.
        let y = [10u8, 20, 30, 40];
        let u = [110u8];
        let v = [220u8];
        let (stride, packed) =
            pack_cpu_planes(CameraPixelFormat::I420, 2, 2, &[(&y, 2), (&u, 1), (&v, 1)])
                .expect("i420");
        assert_eq!(stride, 2);
        assert_eq!(packed, vec![10, 20, 30, 40, 110, 220]);
    }

    #[test]
    fn read_linear_pixels_reads_multiplane_dmabuf_and_rejects_tiled() {
        use rustix::fs::{MemfdFlags, memfd_create};
        use std::io::Write;

        let make_fd = |bytes: &[u8]| -> OwnedFd {
            let fd = memfd_create("cam-test", MemfdFlags::CLOEXEC).expect("memfd");
            let mut file = std::fs::File::from(fd);
            file.write_all(bytes).expect("write");
            OwnedFd::from(file)
        };

        // 2x2 NV12 split across two planes with 4-byte padded strides and non-zero offset.
        let y_fd = make_fd(&[0, 0, 10, 20, 0, 0, 30, 40, 0, 0]);
        let uv_fd = make_fd(&[99, 120, 140, 0, 0]);
        let frame = CameraFrame {
            width: 2,
            height: 2,
            pts_ns: 1_000,
            data: CameraFrameData::Dmabuf {
                fourcc: CameraPixelFormat::Nv12.drm_fourcc(),
                modifier: DRM_MOD_LINEAR,
                planes: vec![
                    CameraPlane {
                        fd: y_fd,
                        offset: 2,
                        stride: 4,
                    },
                    CameraPlane {
                        fd: uv_fd,
                        offset: 1,
                        stride: 4,
                    },
                ],
                color_matrix: CameraColorMatrix::Bt709,
                full_range: false,
            },
            release: None,
        };
        let pixels = frame
            .read_linear_pixels()
            .expect("linear read")
            .expect("some pixels");
        assert_eq!(pixels.format, CameraPixelFormat::Nv12);
        assert_eq!(pixels.stride, 2);
        assert_eq!(pixels.color_matrix, CameraColorMatrix::Bt709);
        assert!(!pixels.full_range);
        assert_eq!(pixels.bytes, vec![10, 20, 30, 40, 120, 140]);

        // Tiled modifier returns Ok(None) instead of misinterpreting swizzled bytes.
        let tiled_fd = make_fd(&[0u8; 16]);
        let tiled = CameraFrame {
            width: 2,
            height: 2,
            pts_ns: 2_000,
            data: CameraFrameData::Dmabuf {
                fourcc: CameraPixelFormat::Rgba.drm_fourcc(),
                modifier: 0x0100_0000_0000_0001,
                planes: vec![CameraPlane {
                    fd: tiled_fd,
                    offset: 0,
                    stride: 8,
                }],
                color_matrix: CameraColorMatrix::Bt601,
                full_range: true,
            },
            release: None,
        };
        assert!(tiled.read_linear_pixels().expect("tiled ok").is_none());

        // Implicit/invalid DRM modifier (DRM_FORMAT_MOD_INVALID) is not guaranteed linear.
        let invalid_mod_fd = make_fd(&[0u8; 16]);
        let invalid_mod = CameraFrame {
            width: 2,
            height: 2,
            pts_ns: 3_000,
            data: CameraFrameData::Dmabuf {
                fourcc: CameraPixelFormat::Rgba.drm_fourcc(),
                modifier: 0x00ff_ffff_ffff_ffff,
                planes: vec![CameraPlane {
                    fd: invalid_mod_fd,
                    offset: 0,
                    stride: 8,
                }],
                color_matrix: CameraColorMatrix::Bt601,
                full_range: true,
            },
            release: None,
        };
        assert!(
            invalid_mod
                .read_linear_pixels()
                .expect("invalid modifier ok")
                .is_none()
        );
    }

    #[test]
    fn held_buffers_defer_release_and_ignore_removed_entries() {
        let mut held = HeldBuffers::new();
        let token_a = held.insert(101usize);
        let token_b = held.insert(202usize);

        let (tx, rx) = mpsc::channel();
        let guard_a = CameraFrameRelease::new(move || {
            let _ = tx.send(token_a);
        });
        assert!(rx.try_recv().is_err());

        drop(guard_a);
        let released_token = rx.try_recv().expect("drop sends release token");
        assert_eq!(held.take(released_token), Some(101usize));
        assert_eq!(held.take(released_token), None);

        held.remove_matching(&202usize);
        assert_eq!(held.take(token_b), None);
    }

    #[test]
    fn pread_plane_bytes_handles_short_reads_and_volatile_copy_matches_unaligned_slices() {
        use rustix::fs::{MemfdFlags, memfd_create};
        use std::io::Write;

        let fd = memfd_create("cam-pread", MemfdFlags::CLOEXEC).expect("memfd");
        let mut file = std::fs::File::from(fd);
        let payload: Vec<u8> = (0..37u8).map(|i| i.wrapping_mul(7)).collect();
        file.write_all(&payload).expect("write");
        let fd = OwnedFd::from(file);

        // Asking past EOF truncates cleanly via pread without SIGBUS.
        let read = pread_plane_bytes(fd.as_fd(), 5, 64).expect("pread");
        assert_eq!(read, payload[5..]);

        for start in 0..9 {
            for len in [0, 1, 7, 8, 9, 15, 16, 23] {
                if start + len > payload.len() {
                    continue;
                }
                #[expect(unsafe_code, reason = "tests volatile copy over in-bounds slice")]
                // SAFETY: `start + len <= payload.len()`.
                let copied = unsafe { copy_from_volatile(payload.as_ptr().add(start), len) };
                assert_eq!(copied, payload[start..start + len]);
            }
        }
    }
}
