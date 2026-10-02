//! An app's end of a screen cast: a PipeWire stream of its own reading what
//! the portal sends, on a thread of its own, keeping what it saw for the
//! test to look at.
//!
//! It takes shared memory, and with [`Wants::gpu`] GPU buffers first, in
//! linear layout so that gbm can map them to read back.

use std::{
    cell::UnsafeCell,
    fs::File,
    os::fd::{BorrowedFd, RawFd},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use drm::control::Device as _;
use meridian_testing::PATIENCE;
use pipewire::{
    properties::properties,
    spa::{
        self,
        buffer::{
            DataType,
            meta::{MetaCursor, MetaVideoDamage, MetaVideoTransform, Metadata},
        },
        param::{ParamType, video::VideoInfoRaw},
        pod::{
            ChoiceValue, Object, Pod, Property, PropertyFlags, Value, deserialize::PodDeserializer,
            serialize::PodSerializer,
        },
        sys,
        utils::{Choice, ChoiceEnum, ChoiceFlags, Direction, Fraction, Id, Rectangle},
    },
    stream::{StreamBox, StreamFlags, StreamState},
};

const LINEAR: u64 = 0;
const CURSOR_META_SIZE: usize =
    size_of::<sys::spa_meta_cursor>() + size_of::<sys::spa_meta_bitmap>() + 256 * 256 * 4;
const DAMAGE_REGIONS: usize = 16;
const DEVICE_ID_NEGOTIATION: &str = "pipewire.device-id-negotiation";

/// What the app asks of the stream.
#[derive(Clone, Copy, Debug)]
pub struct Wants {
    /// GPU buffers before shared memory.
    pub gpu: bool,
    /// Explicit sync, for GPU buffers.
    pub sync: bool,
    /// Signals it is done with a buffer, with explicit sync.
    pub release: bool,
    /// Asks which GPU the portal renders on before offering anything.
    pub device: bool,
}

impl Default for Wants {
    fn default() -> Self {
        Self {
            gpu: false,
            sync: false,
            release: true,
            device: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub video_format: u32,
    pub size: (u32, u32),
    /// Only for GPU buffers.
    pub modifier: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub size: (u32, u32),
    pub gpu: bool,
    /// The color in the middle.
    pub middle: [u8; 3],
}

/// A changed rectangle: x, y, width and height.
pub type Region = (i32, i32, u32, u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorImage {
    /// The one sent before still stands.
    Unchanged,
    Hidden,
    /// Its size, and how many of its pixels are not transparent.
    Shown {
        size: (u32, u32),
        visible: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub position: (i32, i32),
    pub image: CursorImage,
}

/// The last frame read, as RGB.
#[derive(Clone)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pixels: Vec<[u8; 3]>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}x{})", self.width, self.height)
    }
}

impl Picture {
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 3] {
        self.pixels[(y * self.width + x) as usize]
    }

    /// How much of it is close to `color`, 0xRRGGBB.
    pub fn share(&self, color: u32) -> f64 {
        let close = self
            .pixels
            .iter()
            .filter(|pixel| super::close_to(**pixel, color))
            .count();
        close as f64 / self.pixels.len() as f64
    }
}

#[derive(Debug, Default)]
pub struct Heard {
    /// Every format settled on, in order.
    pub formats: Vec<Format>,
    /// Whether the portal said it negotiates devices, when asked.
    pub negotiates: Option<bool>,
    /// The GPU the portal said the buffers are on.
    pub device: Option<u64>,
    pub frames: Vec<Frame>,
    /// Buffers that came with nothing new to see.
    pub empty: usize,
    /// What each buffer said had changed, in order.
    pub damage: Vec<Vec<Region>>,
    pub transforms: Vec<u32>,
    pub cursors: Vec<Cursor>,
    /// Whether each GPU frame's acquire point was reached in time.
    pub acquired: Vec<bool>,
    pub picture: Option<Picture>,
    pub error: Option<String>,
}

pub struct Consumer {
    heard: Arc<Mutex<Heard>>,
    stop: pipewire::channel::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl Consumer {
    /// Reads the stream with `serial` off the PipeWire at `socket`.
    pub fn start(socket: &Path, serial: u64, wants: Wants) -> Self {
        let heard = Arc::<Mutex<Heard>>::default();
        let (stop, stopped) = pipewire::channel::channel();
        let (socket, keeping) = (socket.to_owned(), Arc::clone(&heard));
        let thread = thread::spawn(move || {
            if let Err(error) = run(&socket, serial, wants, &keeping, stopped) {
                let mut heard = keeping.lock().expect("what was heard");
                heard.error = Some(error.to_string());
            }
        });
        Self {
            heard,
            stop,
            thread: Some(thread),
        }
    }

    pub fn heard(&self) -> MutexGuard<'_, Heard> {
        self.heard.lock().expect("what was heard")
    }

    #[track_caller]
    pub fn wait_for(&self, what: &str, done: impl Fn(&Heard) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let failure = {
                let heard = self.heard();
                if heard.error.is_none() && done(&heard) {
                    return;
                }
                (heard.error.is_some() || Instant::now() >= deadline).then(|| format!("{heard:?}"))
            };
            // Not with the lock held, which the stream's thread would find
            // poisoned.
            if let Some(heard) = failure {
                panic!("waiting for {what}: {heard}");
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[track_caller]
    pub fn wait_frames(&self, count: usize) {
        self.wait_for(&format!("{count} frames"), |heard| {
            heard.frames.len() >= count
        });
    }
}

impl Drop for Consumer {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The render node GPU buffers are read back through.
pub struct Gpu {
    node: PathBuf,
    card: Card,
    gbm: gbm::Device<Card>,
}

struct Card(File);

impl std::os::fd::AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl drm::Device for Card {}
impl drm::control::Device for Card {}

impl Gpu {
    pub fn open() -> Option<Self> {
        let mut nodes: Vec<PathBuf> = std::fs::read_dir("/dev/dri")
            .ok()?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("renderD"))
            })
            .collect();
        nodes.sort();
        let node = nodes.into_iter().next()?;
        let open = || File::options().read(true).write(true).open(&node).map(Card);
        let (card, gbm) = (open().ok()?, gbm::Device::new(open().ok()?).ok()?);
        Some(Self { node, card, gbm })
    }

    pub fn number(&self) -> u64 {
        rustix::fs::stat(&self.node).map_or(0, |status| status.st_rdev)
    }
}

#[repr(transparent)]
struct Timeline(UnsafeCell<sys::spa_meta_sync_timeline>);

impl Metadata for Timeline {
    const META_TYPE: u32 = sys::SPA_META_SyncTimeline;
}

struct State {
    heard: Arc<Mutex<Heard>>,
    wants: Wants,
    gpu: Option<Gpu>,
    info: VideoInfoRaw,
    asked: bool,
}

impl State {
    fn heard(&self) -> MutexGuard<'_, Heard> {
        self.heard.lock().expect("what was heard")
    }
}

fn run(
    socket: &Path,
    serial: u64,
    wants: Wants,
    heard: &Arc<Mutex<Heard>>,
    stopped: pipewire::channel::Receiver<()>,
) -> Result<(), pipewire::Error> {
    pipewire::init();
    let main_loop = pipewire::main_loop::MainLoopRc::new(None)?;
    let context = pipewire::context::ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(Some(properties! {
        *pipewire::keys::REMOTE_NAME => socket.to_string_lossy().into_owned(),
    }))?;
    let _stop = stopped.attach(main_loop.loop_(), {
        let main_loop = main_loop.clone();
        move |()| main_loop.quit()
    });
    let gpu = if wants.gpu { Gpu::open() } else { None };
    assert!(
        !wants.gpu || gpu.is_some(),
        "no render node to read GPU buffers with"
    );
    let stream = StreamBox::new(
        &core,
        "consumer",
        properties! {
            *pipewire::keys::MEDIA_TYPE => "Video",
            *pipewire::keys::MEDIA_CATEGORY => "Capture",
            *pipewire::keys::MEDIA_ROLE => "Screen",
            *pipewire::keys::TARGET_OBJECT => serial.to_string(),
        },
    )?;
    let state = State {
        heard: Arc::clone(heard),
        wants,
        gpu,
        info: VideoInfoRaw::default(),
        asked: false,
    };
    let _listener = stream
        .add_local_listener_with_user_data(state)
        .state_changed(|_, state, _, now| {
            if let StreamState::Error(error) = now {
                state.heard().error = Some(error);
            }
        })
        .param_changed(|stream, state, id, param| {
            let Some(param) = param else {
                return;
            };
            if id == sys::SPA_PARAM_PeerCapability && state.wants.device && !state.asked {
                state.asked = true;
                let negotiates = negotiates_devices(param);
                state.heard().negotiates = Some(negotiates);
                let device = negotiates
                    .then(|| state.gpu.as_ref().map(Gpu::number))
                    .flatten();
                let formats = formats(state.gpu.is_some(), device);
                let mut params = pods(&formats);
                let _ = stream.update_params(&mut params);
                let _ = stream.set_active(true);
            } else if id == ParamType::Format.as_raw() {
                chose(stream, state, param);
            }
        })
        .process(process)
        .register()?;

    // Nothing is offered for real before the portal says whether it
    // negotiates devices.
    let first = if wants.device {
        vec![format_pod(false, None, false), capability()]
    } else {
        formats(wants.gpu, None)
    };
    let mut flags = StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS;
    if wants.device {
        flags |= StreamFlags::INACTIVE;
    }
    stream.connect(Direction::Input, None, flags, &mut pods(&first))?;
    main_loop.run();
    let _ = stream.disconnect();
    Ok(())
}

fn pods(params: &[Vec<u8>]) -> Vec<&Pod> {
    params
        .iter()
        .map(|bytes| Pod::from_bytes(bytes).expect("a pod"))
        .collect()
}

fn serialize(value: &Value) -> Vec<u8> {
    PodSerializer::serialize(std::io::Cursor::new(Vec::new()), value)
        .map(|(written, _)| written.into_inner())
        .expect("a pod written to memory")
}

fn object(type_: u32, id: u32, properties: Vec<Property>) -> Vec<u8> {
    serialize(&Value::Object(Object {
        type_,
        id,
        properties,
    }))
}

fn int(size: usize) -> Value {
    Value::Int(i32::try_from(size).expect("a size that fits"))
}

fn int_range(default: usize, min: usize, max: usize) -> Value {
    let int = |size: usize| i32::try_from(size).expect("a size that fits");
    Value::Choice(ChoiceValue::Int(Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Range {
            default: int(default),
            min: int(min),
            max: int(max),
        },
    )))
}

fn formats(gpu: bool, device: Option<u64>) -> Vec<Vec<u8>> {
    let mut formats = Vec::new();
    if gpu {
        formats.push(format_pod(true, device, true));
    }
    formats.push(format_pod(false, None, true));
    formats
}

fn format_pod(gpu: bool, device: Option<u64>, choices: bool) -> Vec<u8> {
    let video_format = if gpu || !choices {
        Value::Id(Id(sys::SPA_VIDEO_FORMAT_BGRx))
    } else {
        Value::Choice(ChoiceValue::Id(Choice(
            ChoiceFlags::empty(),
            ChoiceEnum::Enum {
                default: Id(sys::SPA_VIDEO_FORMAT_BGRx),
                alternatives: [
                    sys::SPA_VIDEO_FORMAT_BGRx,
                    sys::SPA_VIDEO_FORMAT_RGBx,
                    sys::SPA_VIDEO_FORMAT_BGRA,
                    sys::SPA_VIDEO_FORMAT_RGBA,
                ]
                .map(Id)
                .to_vec(),
            },
        )))
    };
    let mut properties = vec![
        Property::new(
            sys::SPA_FORMAT_mediaType,
            Value::Id(Id(sys::SPA_MEDIA_TYPE_video)),
        ),
        Property::new(
            sys::SPA_FORMAT_mediaSubtype,
            Value::Id(Id(sys::SPA_MEDIA_SUBTYPE_raw)),
        ),
        Property::new(sys::SPA_FORMAT_VIDEO_format, video_format),
        Property::new(
            sys::SPA_FORMAT_VIDEO_size,
            Value::Choice(ChoiceValue::Rectangle(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Range {
                    default: Rectangle {
                        width: 320,
                        height: 240,
                    },
                    min: Rectangle {
                        width: 1,
                        height: 1,
                    },
                    max: Rectangle {
                        width: 8192,
                        height: 8192,
                    },
                },
            ))),
        ),
    ];
    if choices {
        properties.push(Property::new(
            sys::SPA_FORMAT_VIDEO_framerate,
            Value::Choice(ChoiceValue::Fraction(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Range {
                    default: Fraction { num: 0, denom: 1 },
                    min: Fraction { num: 0, denom: 1 },
                    max: Fraction {
                        num: 1000,
                        denom: 1,
                    },
                },
            ))),
        ));
    }
    if let Some(device) = device {
        properties.push(Property {
            key: sys::SPA_FORMAT_VIDEO_deviceId,
            flags: PropertyFlags::MANDATORY,
            value: Value::Bytes(device.to_ne_bytes().to_vec()),
        });
    }
    if gpu {
        properties.push(Property {
            key: sys::SPA_FORMAT_VIDEO_modifier,
            flags: PropertyFlags::MANDATORY | PropertyFlags::DONT_FIXATE,
            value: Value::Choice(ChoiceValue::Long(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Enum {
                    default: LINEAR.cast_signed(),
                    alternatives: vec![LINEAR.cast_signed()],
                },
            ))),
        });
    }
    object(
        sys::SPA_TYPE_OBJECT_Format,
        sys::SPA_PARAM_EnumFormat,
        properties,
    )
}

fn capability() -> Vec<u8> {
    object(
        sys::SPA_TYPE_OBJECT_ParamDict,
        sys::SPA_PARAM_Capability,
        vec![Property {
            key: sys::SPA_PARAM_DICT_info,
            flags: PropertyFlags::HINT_DICT,
            value: Value::Struct(vec![
                Value::Int(1),
                Value::String(DEVICE_ID_NEGOTIATION.to_owned()),
                Value::String("1".to_owned()),
            ]),
        }],
    )
}

fn meta(kind: u32, size: Value) -> Vec<u8> {
    object(
        sys::SPA_TYPE_OBJECT_ParamMeta,
        sys::SPA_PARAM_Meta,
        vec![
            Property::new(sys::SPA_PARAM_META_type, Value::Id(Id(kind))),
            Property::new(sys::SPA_PARAM_META_size, size),
        ],
    )
}

fn parse(pod: &Pod) -> Option<Value> {
    PodDeserializer::deserialize_any_from(pod.as_bytes())
        .ok()
        .map(|(_, value)| value)
}

fn negotiates_devices(peers: &Pod) -> bool {
    let Some(Value::Object(peers)) = parse(peers) else {
        return false;
    };
    peers.properties.iter().any(|peer| {
        let Value::Object(dict) = &peer.value else {
            return false;
        };
        dict.properties.iter().any(|entry| match &entry.value {
            Value::Struct(info) => info.windows(2).any(|pair| {
                matches!(pair, [Value::String(key), Value::String(version)]
                    if key == DEVICE_ID_NEGOTIATION
                        && version.parse::<u32>().is_ok_and(|version| version >= 1))
            }),
            _ => false,
        })
    })
}

fn only_value(pod: &Pod) -> &[u8] {
    let bytes = pod.as_bytes();
    let word = |at: usize| {
        bytes.get(at..at + 4).map_or(0, |word| {
            u32::from_ne_bytes(word.try_into().expect("four bytes")) as usize
        })
    };
    // A choice's body is its kind and flags, then the header its values
    // share.
    let (start, size) = if pod.is_choice() {
        (24, word(16))
    } else {
        (8, word(0))
    };
    bytes.get(start..start + size).unwrap_or_default()
}

fn chose(stream: &pipewire::stream::Stream, state: &mut State, param: &Pod) {
    if state.info.parse(param).is_err() {
        return;
    }
    // Read a property at a time: the deserializer knows no choice of bytes,
    // which the device is settled as.
    let format = param.as_object().ok();
    let property = |key: u32| format.and_then(|format| format.find_prop(Id(key)));
    let gpu = property(sys::SPA_FORMAT_VIDEO_modifier).is_some();
    if let Some(device) = property(sys::SPA_FORMAT_VIDEO_deviceId)
        && let Ok(number) = <[u8; 8]>::try_from(only_value(device.value()))
    {
        state.heard().device = Some(u64::from_ne_bytes(number));
    }
    let size = state.info.size();
    state.heard().formats.push(Format {
        video_format: state.info.format().as_raw(),
        size: (size.width, size.height),
        modifier: gpu.then(|| state.info.modifier()),
    });
    let types = if gpu {
        1 << sys::SPA_DATA_DmaBuf
    } else {
        (1 << sys::SPA_DATA_MemFd) | (1 << sys::SPA_DATA_MemPtr)
    };
    let region = size_of::<sys::spa_meta_region>();
    let mut params = vec![
        object(
            sys::SPA_TYPE_OBJECT_ParamBuffers,
            sys::SPA_PARAM_Buffers,
            vec![Property::new(
                sys::SPA_PARAM_BUFFERS_dataType,
                Value::Choice(ChoiceValue::Int(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Flags {
                        default: types,
                        flags: Vec::new(),
                    },
                ))),
            )],
        ),
        meta(
            sys::SPA_META_VideoDamage,
            int_range(region * DAMAGE_REGIONS, region, region * DAMAGE_REGIONS),
        ),
        meta(
            sys::SPA_META_VideoTransform,
            int(size_of::<sys::spa_meta_videotransform>()),
        ),
        meta(
            sys::SPA_META_Cursor,
            int_range(
                CURSOR_META_SIZE,
                size_of::<sys::spa_meta_cursor>(),
                CURSOR_META_SIZE,
            ),
        ),
    ];
    if state.wants.sync {
        params.push(meta(
            sys::SPA_META_SyncTimeline,
            int(size_of::<sys::spa_meta_sync_timeline>()),
        ));
    }
    let _ = stream.update_params(&mut pods(&params));
}

#[expect(
    unsafe_code,
    reason = "the explicit sync timeline is shared with PipeWire"
)]
fn process(stream: &pipewire::stream::Stream, state: &mut State) {
    let Some(mut buffer) = stream.dequeue_buffer() else {
        return;
    };
    let mut heard = state.heard.lock().expect("what was heard");
    if let Some(damage) = buffer.find_meta::<MetaVideoDamage>() {
        heard.damage.push(
            damage
                .iter()
                .map(|region| {
                    let (position, size) = (region.position(), region.size());
                    (position.x, position.y, size.width, size.height)
                })
                .collect(),
        );
    }
    if let Some(transform) = buffer.find_meta::<MetaVideoTransform>() {
        let transform = transform.transform().as_raw();
        if transform != 0 {
            heard.transforms.push(transform);
        }
    }
    if let Some(cursor) = buffer.find_meta::<MetaCursor>()
        && cursor.id() != 0
    {
        let position = cursor.position();
        let image = match cursor.bitmap() {
            None => CursorImage::Unchanged,
            Some(bitmap) => match bitmap.bitmap_data() {
                None => CursorImage::Hidden,
                Some(pixels) => {
                    let size = bitmap.size();
                    let stride = bitmap.stride().unsigned_abs() as usize;
                    let visible = (0..size.height as usize)
                        .flat_map(|y| (0..size.width as usize).map(move |x| y * stride + x * 4 + 3))
                        .filter(|&alpha| pixels.get(alpha).is_some_and(|&alpha| alpha > 0))
                        .count();
                    CursorImage::Shown {
                        size: (size.width, size.height),
                        visible,
                    }
                }
            },
        };
        heard.cursors.push(Cursor {
            position: (position.x, position.y),
            image,
        });
    }
    let timeline = buffer.find_meta::<Timeline>().map(|timeline| {
        // SAFETY: the metadata is this buffer's, which is the app's until it
        // is queued again, and nothing else on this thread holds on to it.
        let timeline = unsafe { &mut *timeline.0.get() };
        timeline.flags &= !sys::SPA_META_SYNC_TIMELINE_UNSCHEDULED_RELEASE;
        (timeline.acquire_point, timeline.release_point)
    });
    let datas = buffer.datas_mut();
    let Some(chunk) = datas.first().map(spa::buffer::Data::chunk) else {
        return;
    };
    if chunk.size() == 0 || chunk.flags().contains(spa::buffer::ChunkFlags::CORRUPTED) {
        heard.empty += 1;
        return;
    }
    let gpu = datas[0].type_() == DataType::DmaBuf;
    let (width, height) = (state.info.size().width, state.info.size().height);
    let bgr = matches!(
        state.info.format().as_raw(),
        sys::SPA_VIDEO_FORMAT_BGRx | sys::SPA_VIDEO_FORMAT_BGRA
    );
    let picture = if gpu {
        let gpu = state.gpu.as_ref().expect("GPU buffers only when asked for");
        let planes = datas.len() - if timeline.is_some() { 2 } else { 0 };
        if let Some((acquire, release)) = timeline {
            let [acquire_fd, release_fd] = [planes, planes + 1].map(|index| datas[index].fd());
            heard.acquired.push(wait_acquire(gpu, acquire_fd, acquire));
            if state.wants.release {
                signal_release(gpu, release_fd, release);
            }
        }
        read_gpu(gpu, &datas[..planes], (width, height), bgr)
    } else {
        let stride = datas[0].chunk().stride().unsigned_abs();
        let offset = datas[0].chunk().offset() as usize;
        datas[0]
            .data()
            .map(|pixels| picture(&pixels[offset..], stride, (width, height), bgr))
    };
    let Some(picture) = picture else {
        heard.error = Some("a frame that could not be read".to_owned());
        return;
    };
    heard.frames.push(Frame {
        size: (width, height),
        gpu,
        middle: picture.pixel(width / 2, height / 2),
    });
    heard.picture = Some(picture);
}

fn picture(pixels: &[u8], stride: u32, (width, height): (u32, u32), bgr: bool) -> Picture {
    let pixels = (0..height)
        .flat_map(|y| (0..width).map(move |x| (y * stride + x * 4) as usize))
        .map(|start| {
            let pixel = &pixels[start..start + 3];
            if bgr {
                [pixel[2], pixel[1], pixel[0]]
            } else {
                [pixel[0], pixel[1], pixel[2]]
            }
        })
        .collect();
    Picture {
        width,
        height,
        pixels,
    }
}

#[expect(unsafe_code, reason = "PipeWire hands descriptors over as raw numbers")]
fn borrow(fd: RawFd) -> BorrowedFd<'static> {
    // SAFETY: the buffer's descriptors stay open while the buffer is the
    // app's, which is longer than any use of them here.
    unsafe { BorrowedFd::borrow_raw(fd) }
}

fn wait_acquire(gpu: &Gpu, fd: RawFd, point: u64) -> bool {
    let Ok(timeline) = gpu.card.fd_to_syncobj(borrow(fd), false) else {
        return false;
    };
    let deadline = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let deadline = deadline.tv_sec * 1_000_000_000 + deadline.tv_nsec + 1_000_000_000;
    let reached = gpu
        .card
        .syncobj_timeline_wait(&[timeline], &[point], deadline, true, true, false)
        .is_ok();
    let _ = gpu.card.destroy_syncobj(timeline);
    reached
}

fn signal_release(gpu: &Gpu, fd: RawFd, point: u64) {
    if let Ok(timeline) = gpu.card.fd_to_syncobj(borrow(fd), false) {
        let _ = gpu.card.syncobj_timeline_signal(&[timeline], &[point]);
        let _ = gpu.card.destroy_syncobj(timeline);
    }
}

fn read_gpu(
    gpu: &Gpu,
    planes: &[spa::buffer::Data],
    (width, height): (u32, u32),
    bgr: bool,
) -> Option<Picture> {
    let mut fds = [None; 4];
    let (mut strides, mut offsets) = ([0; 4], [0; 4]);
    for (index, plane) in planes.iter().enumerate().take(4) {
        fds[index] = Some(borrow(plane.fd()));
        strides[index] = plane.chunk().stride();
        offsets[index] = plane.chunk().offset().cast_signed();
    }
    let format = if bgr {
        gbm::Format::Xrgb8888
    } else {
        gbm::Format::Xbgr8888
    };
    let object = gpu
        .gbm
        .import_buffer_object_from_dma_buf_with_modifiers::<()>(
            u32::try_from(planes.len()).ok()?,
            fds,
            width,
            height,
            format,
            gbm::BufferObjectFlags::RENDERING,
            strides,
            offsets,
            gbm::Modifier::Linear,
        )
        .ok()?;
    object
        .map(0, 0, width, height, |mapped| {
            picture(mapped.buffer(), mapped.stride(), (width, height), bgr)
        })
        .ok()
}
