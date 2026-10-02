//! Pictures copied out of the compositor, as textures GTK can draw. The
//! compositor draws straight into a GPU buffer where the GPU and GTK agree
//! on one, so the picture never leaves the GPU until someone reads it; into
//! shared memory otherwise.

use std::{
    fs::File,
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::fs::FileExt,
    },
};

use futures_channel::mpsc;
use futures_util::StreamExt;
use gtk::{gdk, prelude::*};
use wayland_client::{
    WEnum,
    protocol::{wl_buffer::WlBuffer, wl_output::Transform, wl_shm},
};
use wayland_protocols::{
    ext::{
        image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        image_copy_capture::v1::client::{
            ext_image_copy_capture_frame_v1,
            ext_image_copy_capture_manager_v1::Options,
            ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
        },
    },
    wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1,
};

use crate::{
    gpu,
    wayland::{Sink, Wayland},
};

const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
const ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
const MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// Why a picture was not copied out of the compositor.
#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("the compositor did not copy the picture: {0:?}")]
    Failed(WEnum<ext_image_copy_capture_frame_v1::FailureReason>),
    #[error("the compositor is gone")]
    Gone,
    #[error("the source is gone")]
    SourceGone,
    #[error("the compositor gave the picture no size")]
    NoSize,
    #[error("the compositor offers no shared memory format this can read")]
    NoFormat,
    #[error("no memory for the picture: {0}")]
    Memory(#[source] std::io::Error),
    #[error("cannot read the picture: {0}")]
    Unread(#[source] std::io::Error),
    #[error("there is no display")]
    NoDisplay,
    #[error("GTK cannot draw the picture: {0}")]
    Texture(#[source] glib::Error),
}

pub struct Picture {
    pub texture: gdk::Texture,
    /// How the compositor turned the source to draw it into the buffer,
    /// which drawing it the right way round undoes.
    pub transform: Transform,
}

/// Copies what `source` shows once, with the cursor when `cursor`.
pub async fn capture(
    wayland: &Wayland,
    source: &ExtImageCaptureSourceV1,
    cursor: bool,
) -> Result<Picture, CaptureError> {
    let (sink, mut heard) = Sink::channel();
    let options = if cursor {
        Options::PaintCursors
    } else {
        Options::empty()
    };
    let session = wayland
        .globals
        .copy
        .create_session(source, options, &wayland.handle(), sink);
    wayland.flush();
    let picture = copy(wayland, &session, &mut heard).await;
    session.destroy();
    wayland.flush();
    picture
}

async fn copy(
    wayland: &Wayland,
    session: &ExtImageCopyCaptureSessionV1,
    heard: &mut mpsc::UnboundedReceiver<ext_image_copy_capture_session_v1::Event>,
) -> Result<Picture, CaptureError> {
    let constraints = Constraints::heard(heard).await?;
    let buffer = match Buffer::gpu(wayland, &constraints) {
        Some(buffer) => buffer,
        None => Buffer::shared(wayland, &constraints)?,
    };

    let (sink, mut heard) = Sink::channel();
    let frame = session.create_frame(&wayland.handle(), sink);
    frame.attach_buffer(&buffer.proxy);
    frame.damage_buffer(0, 0, buffer.width, buffer.height);
    frame.capture();
    wayland.flush();
    let mut transform = Transform::Normal;
    let outcome = loop {
        match heard.next().await {
            Some(ext_image_copy_capture_frame_v1::Event::Transform {
                transform: WEnum::Value(turned),
            }) => transform = turned,
            Some(ext_image_copy_capture_frame_v1::Event::Ready) => break Ok(()),
            Some(ext_image_copy_capture_frame_v1::Event::Failed { reason }) => {
                break Err(CaptureError::Failed(reason));
            }
            Some(_) => {}
            None => break Err(CaptureError::Gone),
        }
    };
    frame.destroy();
    outcome?;
    Ok(Picture {
        texture: buffer.texture()?,
        transform,
    })
}

#[derive(Default)]
struct Constraints {
    size: Option<(i32, i32)>,
    shm: Vec<wl_shm::Format>,
    device: Option<u64>,
    dmabuf: Vec<(u32, Vec<u64>)>,
}

impl Constraints {
    async fn heard(
        heard: &mut mpsc::UnboundedReceiver<ext_image_copy_capture_session_v1::Event>,
    ) -> Result<Self, CaptureError> {
        use ext_image_copy_capture_session_v1::Event;
        let mut constraints = Self::default();
        loop {
            match heard.next().await {
                Some(Event::BufferSize { width, height }) => {
                    constraints.size = i32::try_from(width).ok().zip(i32::try_from(height).ok());
                }
                Some(Event::ShmFormat {
                    format: WEnum::Value(format),
                }) => constraints.shm.push(format),
                Some(Event::DmabufDevice { device }) => {
                    constraints.device = device.try_into().ok().map(u64::from_ne_bytes);
                }
                Some(Event::DmabufFormat { format, modifiers }) => {
                    let modifiers = modifiers
                        .chunks_exact(8)
                        .filter_map(|bytes| bytes.try_into().ok().map(u64::from_ne_bytes))
                        .collect();
                    constraints.dmabuf.push((format, modifiers));
                }
                Some(Event::Done) => return Ok(constraints),
                Some(Event::Stopped) | None => {
                    return Err(CaptureError::SourceGone);
                }
                Some(_) => {}
            }
        }
    }

    fn size(&self) -> Result<(i32, i32), CaptureError> {
        self.size
            .filter(|&(width, height)| width > 0 && height > 0)
            .ok_or(CaptureError::NoSize)
    }
}

enum Pixels {
    Shared {
        file: File,
        stride: i32,
        format: gdk::MemoryFormat,
    },
    Gpu {
        fourcc: u32,
        modifier: u64,
        planes: Vec<(OwnedFd, u32, u32)>,
    },
}

struct Buffer {
    proxy: WlBuffer,
    width: i32,
    height: i32,
    pixels: Pixels,
}

impl Buffer {
    fn gpu(wayland: &Wayland, constraints: &Constraints) -> Option<Self> {
        let dmabuf = wayland.globals.dmabuf.as_ref()?;
        let gpu = gpu::gpu(constraints.device?)?;
        let (width, height) = constraints.size().ok()?;
        let taken = gdk::Display::default()?.dmabuf_formats();
        let (fourcc, modifiers) = [XRGB8888, ARGB8888].into_iter().find_map(|fourcc| {
            let modifiers: Vec<u64> = constraints
                .dmabuf
                .iter()
                .filter(|(offered, _)| *offered == fourcc)
                .flat_map(|(_, modifiers)| modifiers.iter().copied())
                .filter(|&modifier| modifier != MOD_INVALID && taken.contains(fourcc, modifier))
                .collect();
            (!modifiers.is_empty()).then_some((fourcc, modifiers))
        })?;
        let object = gpu
            .gbm
            .create_buffer_object_with_modifiers2::<()>(
                width.unsigned_abs(),
                height.unsigned_abs(),
                gbm::Format::try_from(fourcc).ok()?,
                modifiers.into_iter().map(gbm::Modifier::from),
                gbm::BufferObjectFlags::RENDERING,
            )
            .ok()?;
        let modifier = u64::from(object.modifier());
        let planes = (0..i32::try_from(object.plane_count()).ok()?)
            .map(|plane| {
                Some((
                    object.fd_for_plane(plane).ok()?,
                    object.offset(plane),
                    object.stride_for_plane(plane),
                ))
            })
            .collect::<Option<Vec<_>>>()?;

        let handle = wayland.handle();
        let params = dmabuf.create_params(&handle, ());
        for (index, (fd, offset, stride)) in (0..).zip(&planes) {
            params.add(
                fd.as_fd(),
                index,
                *offset,
                *stride,
                (modifier >> 32) as u32,
                modifier as u32,
            );
        }
        let proxy = params.create_immed(
            width,
            height,
            fourcc,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &handle,
            (),
        );
        params.destroy();
        Some(Self {
            proxy,
            width,
            height,
            pixels: Pixels::Gpu {
                fourcc,
                modifier,
                planes,
            },
        })
    }

    fn shared(wayland: &Wayland, constraints: &Constraints) -> Result<Self, CaptureError> {
        let (width, height) = constraints.size()?;
        let (format, memory_format) = [
            (wl_shm::Format::Xrgb8888, gdk::MemoryFormat::B8g8r8x8),
            (
                wl_shm::Format::Argb8888,
                gdk::MemoryFormat::B8g8r8a8Premultiplied,
            ),
        ]
        .into_iter()
        .find(|(format, _)| constraints.shm.contains(format))
        .ok_or(CaptureError::NoFormat)?;
        let stride = width * 4;
        let size = stride * height;
        let fd =
            rustix::fs::memfd_create("meridian-portal-capture", rustix::fs::MemfdFlags::CLOEXEC)
                .map_err(|error| CaptureError::Memory(error.into()))?;
        let file = File::from(fd);
        file.set_len(u64::from(size.unsigned_abs()))
            .map_err(CaptureError::Memory)?;
        let handle = wayland.handle();
        let pool = wayland
            .globals
            .shm
            .create_pool(file.as_fd(), size, &handle, ());
        let proxy = pool.create_buffer(0, width, height, stride, format, &handle, ());
        pool.destroy();
        Ok(Self {
            proxy,
            width,
            height,
            pixels: Pixels::Shared {
                file,
                stride,
                format: memory_format,
            },
        })
    }

    #[expect(
        unsafe_code,
        reason = "GDK takes the dmabuf's planes by file descriptor"
    )]
    fn texture(self) -> Result<gdk::Texture, CaptureError> {
        self.proxy.destroy();
        let (width, height) = (self.width.unsigned_abs(), self.height.unsigned_abs());
        match self.pixels {
            Pixels::Shared {
                file,
                stride,
                format,
            } => {
                let mut pixels = vec![0; (stride * self.height).unsigned_abs() as usize];
                file.read_exact_at(&mut pixels, 0)
                    .map_err(CaptureError::Unread)?;
                Ok(gdk::MemoryTexture::new(
                    self.width,
                    self.height,
                    format,
                    &glib::Bytes::from_owned(pixels),
                    stride.unsigned_abs() as usize,
                )
                .upcast())
            }
            Pixels::Gpu {
                fourcc,
                modifier,
                planes,
            } => {
                let display = gdk::Display::default().ok_or(CaptureError::NoDisplay)?;
                let mut builder = gdk::DmabufTextureBuilder::new()
                    .set_display(&display)
                    .set_width(width)
                    .set_height(height)
                    .set_fourcc(fourcc)
                    .set_modifier(modifier)
                    .set_n_planes(u32::try_from(planes.len()).unwrap_or(0));
                for (index, (fd, offset, stride)) in (0..).zip(&planes) {
                    builder = builder
                        .set_offset(index, *offset)
                        .set_stride(index, *stride);
                    // SAFETY: the descriptor stays open until GDK is done
                    // with the texture, which owns it below.
                    builder = unsafe { builder.set_fd(index, fd.as_raw_fd()) };
                }
                // SAFETY: GDK calls this once it no longer reads the
                // descriptors, which are closed only then.
                unsafe { builder.build_with_release_func(move || drop(planes)) }
                    .map_err(CaptureError::Texture)
            }
        }
    }
}
