//! Pictures copied out of the compositor through ext-image-copy-capture,
//! as textures GTK can draw. The compositor draws straight into a GPU
//! buffer where the GPU and GTK agree on one, so the picture never leaves
//! the GPU until someone reads it; into shared memory otherwise.

pub mod gpu;

use std::{
    fs::File,
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::fs::FileExt,
    },
};

use gtk::{gdk, graphene, prelude::*};
use wayland_client::{
    Dispatch, QueueHandle, WEnum,
    protocol::{wl_buffer::WlBuffer, wl_output::Transform, wl_shm, wl_shm_pool::WlShmPool},
};
use wayland_protocols::{
    ext::image_copy_capture::v1::client::{
        ext_image_copy_capture_frame_v1, ext_image_copy_capture_session_v1,
    },
    wp::linux_dmabuf::zv1::client::{
        zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
        zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
    },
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

impl Picture {
    /// Its size the right way round.
    pub fn upright_size(&self) -> (f32, f32) {
        let (width, height) = (self.texture.width() as f32, self.texture.height() as f32);
        if turned(self.transform) {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// Draws it the right way round at the origin: the compositor drew it
    /// turned counter-clockwise, and flipped first for the flipped
    /// transforms, so it is turned clockwise and flipped back.
    pub fn draw_upright(&self, snapshot: &gtk::Snapshot) {
        let (width, height) = (self.texture.width() as f32, self.texture.height() as f32);
        let (upright_width, _) = self.upright_size();
        let flipped = matches!(
            self.transform,
            Transform::Flipped
                | Transform::Flipped90
                | Transform::Flipped180
                | Transform::Flipped270
        );
        if flipped {
            snapshot.translate(&graphene::Point::new(upright_width, 0.0));
            snapshot.scale(-1.0, 1.0);
        }
        let (offset, angle) = match self.transform {
            Transform::_90 | Transform::Flipped90 => ((height, 0.0), 90.0),
            Transform::_180 | Transform::Flipped180 => ((width, height), 180.0),
            Transform::_270 | Transform::Flipped270 => ((0.0, width), 270.0),
            _ => ((0.0, 0.0), 0.0),
        };
        snapshot.translate(&graphene::Point::new(offset.0, offset.1));
        snapshot.rotate(angle);
        snapshot.append_texture(&self.texture, &graphene::Rect::new(0.0, 0.0, width, height));
    }
}

fn turned(transform: Transform) -> bool {
    matches!(
        transform,
        Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
    )
}

/// The buffers the compositor can copy a source into, as a session
/// describes them.
#[derive(Default)]
pub struct Constraints {
    size: Option<(i32, i32)>,
    shm: Vec<wl_shm::Format>,
    device: Option<u64>,
    dmabuf: Vec<(u32, Vec<u64>)>,
}

impl Constraints {
    /// Takes in what a session says of its buffers: done once they are all
    /// told, or the source is gone.
    pub fn hear(
        &mut self,
        event: ext_image_copy_capture_session_v1::Event,
    ) -> Option<Result<(), CaptureError>> {
        use ext_image_copy_capture_session_v1::Event;
        match event {
            Event::BufferSize { width, height } => {
                self.size = i32::try_from(width).ok().zip(i32::try_from(height).ok());
            }
            Event::ShmFormat {
                format: WEnum::Value(format),
            } => self.shm.push(format),
            Event::DmabufDevice { device } => {
                self.device = device.try_into().ok().map(u64::from_ne_bytes);
            }
            Event::DmabufFormat { format, modifiers } => {
                let modifiers = modifiers
                    .chunks_exact(8)
                    .filter_map(|bytes| bytes.try_into().ok().map(u64::from_ne_bytes))
                    .collect();
                self.dmabuf.push((format, modifiers));
            }
            Event::Done => return Some(Ok(())),
            Event::Stopped => return Some(Err(CaptureError::SourceGone)),
            _ => {}
        }
        None
    }

    /// The GPU the compositor offers buffers of, by its device number.
    pub fn device(&self) -> Option<u64> {
        self.device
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

/// A buffer for the compositor to copy a picture into.
pub struct Buffer {
    pub proxy: WlBuffer,
    pub width: i32,
    pub height: i32,
    pixels: Pixels,
}

impl Buffer {
    /// A GPU buffer the compositor draws into and GTK can draw from; none
    /// when there is no format both take.
    pub fn gpu<D>(
        dmabuf: &ZwpLinuxDmabufV1,
        constraints: &Constraints,
        handle: &QueueHandle<D>,
    ) -> Option<Self>
    where
        D: Dispatch<ZwpLinuxBufferParamsV1, ()> + Dispatch<WlBuffer, ()> + 'static,
    {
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

        let params = dmabuf.create_params(handle, ());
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
            handle,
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

    /// Shared memory, which every compositor copies into.
    ///
    /// # Errors
    /// When the compositor offers no size or no format read here, or there
    /// is no memory for the picture.
    pub fn shared<D>(
        shm: &wl_shm::WlShm,
        constraints: &Constraints,
        handle: &QueueHandle<D>,
    ) -> Result<Self, CaptureError>
    where
        D: Dispatch<WlShmPool, ()> + Dispatch<WlBuffer, ()> + 'static,
    {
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
        let fd = rustix::fs::memfd_create("meridian-capture", rustix::fs::MemfdFlags::CLOEXEC)
            .map_err(|error| CaptureError::Memory(error.into()))?;
        let file = File::from(fd);
        file.set_len(u64::from(size.unsigned_abs()))
            .map_err(CaptureError::Memory)?;
        let pool = shm.create_pool(file.as_fd(), size, handle, ());
        let proxy = pool.create_buffer(0, width, height, stride, format, handle, ());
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

    /// What the compositor copied, done with as a buffer of its.
    ///
    /// # Errors
    /// When the memory cannot be read, or GTK takes no such GPU buffer.
    #[expect(
        unsafe_code,
        reason = "GDK takes the dmabuf's planes by file descriptor"
    )]
    pub fn texture(self) -> Result<gdk::Texture, CaptureError> {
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
