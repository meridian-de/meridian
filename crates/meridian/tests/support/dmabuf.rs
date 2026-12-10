//! A client of linux-dmabuf: buffers on the GPU asked for rightly or not,
//! and what it is told to make them in.

use std::{
    fs::File,
    io::{Seek, SeekFrom},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{
            fs::{FileExt, MetadataExt},
            net::UnixStream,
        },
    },
};

use gbm::{BufferObject, BufferObjectFlags, Device as GbmDevice, Format as GbmFormat, Modifier};
use wayland_client::{
    Connection, Dispatch, DispatchError, Proxy, QueueHandle, WEnum,
    backend::{WaylandError, protocol::ProtocolError},
    event_created_child,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer::WlBuffer, wl_compositor::WlCompositor, wl_registry, wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::color_representation::v1::client::{
    wp_color_representation_manager_v1::WpColorRepresentationManagerV1,
    wp_color_representation_surface_v1::{Coefficients, Range, WpColorRepresentationSurfaceV1},
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, Flags, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};

use super::solid::render_node_file;

const SIDE: u32 = 16;
pub const ARGB8888: u32 = GbmFormat::Argb8888 as u32;
pub const LINEAR: u64 = 0;

/// What is asked of a buffer's parameters, about a linear ARGB8888 buffer
/// of 16×16 pixels on the GPU.
#[derive(Debug, Clone, Copy)]
pub enum Asked {
    /// The buffer, as it is.
    Rightly,
    /// A fifth plane.
    PlaneOutOfRange,
    /// The first plane twice.
    PlaneTwice,
    /// A second plane of another modifier.
    MixedModifiers,
    /// A buffer of no planes.
    NoPlanes,
    /// A second plane of a format that has one.
    ExtraPlane,
    /// Only the second plane.
    NoFirstPlane,
    /// A buffer of no width.
    NoWidth,
    /// A format no one knows.
    UnknownFormat,
    /// A format known, though never offered.
    UnofferedFormat,
    /// A modifier never offered.
    UnofferedModifier,
    /// A plane starting past the end of its file.
    PastTheEnd,
    /// A stride whose rows overflow 32 bits.
    HugeStride,
    /// A plane starting where its file has room for one row.
    LastRowOnly,
    /// The buffer made twice of the same parameters.
    MadeTwice,
    /// A plane added after the buffer was made.
    AddedAfter,
    /// A device that is no `dev_t`.
    ShortDevice,
    /// An interlaced picture.
    Interlaced,
}

/// What came of asking.
#[derive(Debug)]
pub enum Outcome {
    Created,
    Failed,
    Ended(ProtocolError),
}

fn linear(device: &GbmDevice<File>) -> (BufferObject<()>, OwnedFd) {
    let object = device
        .create_buffer_object_with_modifiers2::<()>(
            SIDE,
            SIDE,
            GbmFormat::Argb8888,
            [Modifier::Linear].into_iter(),
            BufferObjectFlags::RENDERING,
        )
        .expect("a buffer on the GPU");
    let fd = object.fd_for_plane(0).expect("the buffer's dmabuf");
    (object, fd)
}

/// On a connection of its own, bound at `version`, asks for a buffer of
/// `asked`, with `create_immed` when `immediately`, else with `create`.
pub fn ask(stream: UnixStream, version: u32, asked: Asked, immediately: bool) -> Outcome {
    let connection = Connection::from_socket(stream).expect("a connection");
    let (globals, mut queue) = registry_queue_init::<Asking>(&connection).expect("the globals");
    let handle = queue.handle();
    let manager: ZwpLinuxDmabufV1 = globals
        .bind(&handle, version..=version, ())
        .expect("zwp_linux_dmabuf_v1");
    let device = render_node_file();
    let (object, fd) = linear(
        &GbmDevice::new(device.try_clone().expect("the render node"))
            .expect("GBM on the render node"),
    );
    let stride = object.stride_for_plane(0);
    let size = u32::try_from(
        File::from(fd.try_clone().expect("the dmabuf"))
            .seek(SeekFrom::End(0))
            .expect("the dmabuf's size"),
    )
    .expect("a small dmabuf");
    let params = manager.create_params(&handle, ());
    let add = |index: u32, offset: u32, stride: u32, modifier: u64| {
        params.add(
            fd.as_fd(),
            index,
            offset,
            stride,
            (modifier >> 32) as u32,
            modifier as u32,
        );
    };
    let (mut width, mut format, mut flags) = (SIDE.cast_signed(), ARGB8888, Flags::empty());
    match asked {
        Asked::NoPlanes => {}
        Asked::PastTheEnd => add(0, 1 << 30, stride, LINEAR),
        Asked::HugeStride => add(0, 1, u32::MAX, LINEAR),
        Asked::LastRowOnly => add(0, size - stride, stride, LINEAR),
        Asked::NoFirstPlane => add(1, 0, stride, LINEAR),
        Asked::UnofferedModifier => add(0, 0, stride, 0x00FF_FFFF_FFFF_FFFE),
        _ => add(0, 0, stride, LINEAR),
    }
    match asked {
        Asked::PlaneOutOfRange => add(4, 0, stride, LINEAR),
        Asked::PlaneTwice => add(0, 0, stride, LINEAR),
        Asked::MixedModifiers => add(1, 0, stride, 0x00FF_FFFF_FFFF_FFFE),
        Asked::ExtraPlane => add(1, 0, stride, LINEAR),
        Asked::NoWidth => width = 0,
        Asked::UnknownFormat => format = 0x1234_5678,
        Asked::UnofferedFormat => format = GbmFormat::C8 as u32,
        Asked::Rightly => params.set_sampling_device(
            device
                .metadata()
                .expect("the render node")
                .rdev()
                .to_ne_bytes()
                .to_vec(),
        ),
        Asked::ShortDevice => params.set_sampling_device(vec![0; 3]),
        Asked::Interlaced => flags = Flags::Interlaced,
        _ => {}
    }
    let height = SIDE.cast_signed();
    let make = || {
        if immediately {
            params.create_immed(width, height, format, flags, &handle, ());
        } else {
            params.create(width, height, format, flags);
        }
    };
    make();
    match asked {
        Asked::MadeTwice => make(),
        Asked::AddedAfter => add(1, 0, stride, LINEAR),
        _ => {}
    }
    let mut asking = Asking::default();
    loop {
        match queue.roundtrip(&mut asking) {
            Err(DispatchError::Backend(WaylandError::Protocol(error))) => {
                return Outcome::Ended(error);
            }
            Err(error) => panic!("the connection broke: {error}"),
            Ok(_) if asking.failed => return Outcome::Failed,
            Ok(_) if asking.created || immediately => return Outcome::Created,
            Ok(_) => {}
        }
    }
}

/// Says a surface's RGB buffer holds YUV coefficients, on a connection of its
/// own, and commits it: the error it is ended with, if it is.
pub fn yuv_said_of_rgb(stream: UnixStream) -> Option<ProtocolError> {
    let connection = Connection::from_socket(stream).expect("a connection");
    let (globals, mut queue) = registry_queue_init::<Asking>(&connection).expect("the globals");
    let handle = queue.handle();
    let manager: ZwpLinuxDmabufV1 = globals
        .bind(&handle, 3..=5, ())
        .expect("zwp_linux_dmabuf_v1");
    let compositor: WlCompositor = globals.bind(&handle, 1..=6, ()).expect("wl_compositor");
    let representation: WpColorRepresentationManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_color_representation_manager_v1");
    let device = render_node_file();
    let (object, fd) = linear(
        &GbmDevice::new(device.try_clone().expect("the render node"))
            .expect("GBM on the render node"),
    );
    let params = manager.create_params(&handle, ());
    params.add(fd.as_fd(), 0, 0, object.stride_for_plane(0), 0, 0);
    let side = SIDE.cast_signed();
    let buffer = params.create_immed(side, side, ARGB8888, Flags::empty(), &handle, ());
    let surface = compositor.create_surface(&handle, ());
    representation
        .get_surface(&surface, &handle, ())
        .set_coefficients_and_range(Coefficients::Bt709, Range::Limited);
    surface.attach(Some(&buffer), 0, 0);
    surface.commit();
    let mut asking = Asking::default();
    match queue.roundtrip(&mut asking) {
        Err(DispatchError::Backend(WaylandError::Protocol(error))) => Some(error),
        Err(error) => panic!("the connection broke: {error}"),
        Ok(_) => None,
    }
}

/// What a feedback object is told, as a client bound at `version` hears it.
#[derive(Debug)]
pub struct Told {
    pub main_device: Option<Vec<u8>>,
    /// The table's formats and modifiers.
    pub table: Vec<(u32, u64)>,
    /// Whether the table's file refuses to be written.
    pub sealed: bool,
    pub tranches: Vec<Tranche>,
}

#[derive(Debug, Default, Clone)]
pub struct Tranche {
    pub device: Vec<u8>,
    pub flags: u32,
    pub indices: Vec<u16>,
}

/// On a connection of its own, the formats and modifiers a client bound at
/// `version`, from before feedback, is told as it binds.
pub fn offered(stream: UnixStream, version: u32) -> Vec<(u32, Option<u64>)> {
    let connection = Connection::from_socket(stream).expect("a connection");
    let (globals, mut queue) = registry_queue_init::<Asking>(&connection).expect("the globals");
    let _manager: ZwpLinuxDmabufV1 = globals
        .bind(&queue.handle(), version..=version, ())
        .expect("zwp_linux_dmabuf_v1");
    let mut asking = Asking::default();
    queue.roundtrip(&mut asking).expect("the formats");
    asking.offered
}

/// On a connection of its own, the default feedback, or that of a surface
/// when `of_surface`.
pub fn feedback(stream: UnixStream, version: u32, of_surface: bool) -> Told {
    let connection = Connection::from_socket(stream).expect("a connection");
    let (globals, mut queue) = registry_queue_init::<Asking>(&connection).expect("the globals");
    let handle = queue.handle();
    let manager: ZwpLinuxDmabufV1 = globals
        .bind(&handle, version..=version, ())
        .expect("zwp_linux_dmabuf_v1");
    if of_surface {
        let compositor: WlCompositor = globals.bind(&handle, 1..=6, ()).expect("wl_compositor");
        manager.get_surface_feedback(&compositor.create_surface(&handle, ()), &handle, ());
    } else {
        manager.get_default_feedback(&handle, ());
    }
    let mut asking = Asking::default();
    while !asking.done {
        queue.blocking_dispatch(&mut asking).expect("the feedback");
    }
    let (table, size) = asking.table.take().expect("a format table");
    let file = File::from(table);
    let mut bytes = vec![0; size as usize];
    file.read_exact_at(&mut bytes, 0).expect("the table read");
    let entries = bytes
        .as_chunks::<16>()
        .0
        .iter()
        .map(|entry| {
            (
                u32::from_ne_bytes(entry[..4].try_into().expect("four bytes")),
                u64::from_ne_bytes(entry[8..].try_into().expect("eight bytes")),
            )
        })
        .collect();
    Told {
        main_device: asking.main_device,
        table: entries,
        sealed: file.write_at(&[0], 0).is_err(),
        tranches: asking.tranches,
    }
}

#[derive(Default)]
struct Asking {
    offered: Vec<(u32, Option<u64>)>,
    created: bool,
    failed: bool,
    main_device: Option<Vec<u8>>,
    table: Option<(OwnedFd, u32)>,
    tranche: Tranche,
    tranches: Vec<Tranche>,
    done: bool,
}

impl Dispatch<ZwpLinuxBufferParamsV1, ()> for Asking {
    fn event(
        asking: &mut Self,
        _: &ZwpLinuxBufferParamsV1,
        event: zwp_linux_buffer_params_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_buffer_params_v1::Event::Created { .. } => asking.created = true,
            zwp_linux_buffer_params_v1::Event::Failed => asking.failed = true,
            _ => {}
        }
    }

    event_created_child!(Asking, ZwpLinuxBufferParamsV1, [
        zwp_linux_buffer_params_v1::EVT_CREATED_OPCODE => (WlBuffer, ()),
    ]);
}

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for Asking {
    fn event(
        asking: &mut Self,
        _: &ZwpLinuxDmabufFeedbackV1,
        event: zwp_linux_dmabuf_feedback_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwp_linux_dmabuf_feedback_v1::Event;
        match event {
            Event::MainDevice { device } => asking.main_device = Some(device),
            Event::FormatTable { fd, size } => asking.table = Some((fd, size)),
            Event::TrancheTargetDevice { device } => asking.tranche.device = device,
            Event::TrancheFlags { flags } => {
                asking.tranche.flags = match flags {
                    WEnum::Value(flags) => flags.bits(),
                    WEnum::Unknown(bits) => bits,
                };
            }
            Event::TrancheFormats { indices } => asking.tranche.indices.extend(
                indices
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|index| u16::from_ne_bytes([index[0], index[1]])),
            ),
            Event::TrancheDone => asking.tranches.push(std::mem::take(&mut asking.tranche)),
            Event::Done => asking.done = true,
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Asking {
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
        impl Dispatch<$interface, ()> for Asking {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for Asking {
    fn event(
        asking: &mut Self,
        _: &ZwpLinuxDmabufV1,
        event: zwp_linux_dmabuf_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_linux_dmabuf_v1::Event::Format { format } => asking.offered.push((format, None)),
            zwp_linux_dmabuf_v1::Event::Modifier {
                format,
                modifier_hi,
                modifier_lo,
            } => asking.offered.push((
                format,
                Some(u64::from(modifier_hi) << 32 | u64::from(modifier_lo)),
            )),
            _ => {}
        }
    }
}

ignore_events!(
    WlBuffer,
    WlCompositor,
    WlSurface,
    WpColorRepresentationManagerV1,
    WpColorRepresentationSurfaceV1
);
