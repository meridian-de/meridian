//! Pictures the program holds: pixels in memory, copied to the compositor
//! once, or a buffer on the GPU, which the compositor reads in place. Any
//! canvas of the connection draws one while a view shows it, for as long
//! as the program holds it.

mod dmabuf;
mod pixels;
mod present;
mod pusher;
mod shm;
mod sink;
#[cfg(test)]
mod tests;

#[cfg(feature = "own-drawing")]
use std::{cell::RefCell, rc::Weak};
use std::{
    fmt, io,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use meridian_canvas::ImageId;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    protocol::wl_buffer::{self, WlBuffer},
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1,
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};

use self::dmabuf::{create_dmabuf_wl_buffer, validate_dmabuf_planes};
#[cfg(feature = "own-drawing")]
use self::sink::ReleaseGuard;
pub use self::{
    dmabuf::{ColorEncoding, Dmabuf, DmabufPlane, OwnedDmabuf, OwnedDmabufPlane, YuvMatrix},
    pixels::{Pixels, PngError},
    pusher::FramePusher,
    sink::{DamageRect, FrameError, FrameSink, FrameSlot},
};
#[cfg(feature = "own-drawing")]
use crate::drawing::OwnDrawing;
use crate::{
    display::{Canvases, Display, Heard},
    picture::Picturing,
    protocol::{
        meridian_canvas_image_v1::{self, MeridianCanvasImageV1},
        meridian_canvas_manager_v1::MeridianCanvasManagerV1,
    },
};

type ReleaseCallback = Box<dyn FnOnce() + Send + 'static>;
type Released = Arc<Mutex<Option<ReleaseCallback>>>;

/// A picture held for views to show; let go of as the last clone of it
/// goes.
#[derive(Clone)]
pub struct Image(pub(super) Rc<Held>);

pub(super) struct Held {
    pub(super) id: ImageId,
    pub(super) size: (u32, u32),
    pub(super) object: Handed,
    pub(super) connection: Connection,
}

pub(crate) enum Handed {
    Compositor(MeridianCanvasImageV1),
    #[cfg(feature = "own-drawing")]
    Own {
        id: u32,
        drawing: Weak<OwnDrawing>,
        released: RefCell<Option<Box<dyn FnOnce()>>>,
    },
}

impl Handed {
    pub(crate) fn destroy(&self) {
        match self {
            Self::Compositor(object) => object.destroy(),
            #[cfg(feature = "own-drawing")]
            Self::Own {
                id,
                drawing,
                released,
            } => {
                if let Some(drawing) = drawing.upgrade() {
                    drawing.let_go_of_image(*id);
                }
                if let Some(released) = released.take() {
                    released();
                }
            }
        }
    }
}

impl Image {
    /// Its size in pixels.
    pub fn size(&self) -> (u32, u32) {
        self.0.size
    }

    pub(crate) fn id(&self) -> ImageId {
        self.0.id
    }
}

impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for Image {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Image")
            .field("id", &self.0.id)
            .field("size", &self.0.size)
            .finish()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.object.destroy();
        let _ = self.connection.flush();
    }
}

pub(super) fn create_canvas_image(
    manager: &MeridianCanvasManagerV1,
    id: u32,
    buffer: &WlBuffer,
    encoding: ColorEncoding,
    handle: &QueueHandle<Heard>,
    size: (u32, u32),
) -> MeridianCanvasImageV1 {
    if manager.version() >= 10 && encoding != ColorEncoding::default() {
        manager.create_encoded_image(
            id,
            buffer,
            encoding.matrix.wire(),
            u32::from(encoding.full_range),
            handle,
            size,
        )
    } else {
        manager.create_image(id, buffer, handle, size)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    Copied,
    UntilReleased,
}

fn hand_over_pictures(
    pictures: &mut crate::picture::Pictures,
    width: u32,
    height: u32,
    encoding: ColorEncoding,
    make: impl FnOnce(&crate::picture::Pictures) -> io::Result<(WlBuffer, Kept)>,
) -> io::Result<(ImageId, Handed)> {
    let (buffer, kept) = make(pictures)?;
    #[cfg_attr(
        not(feature = "own-drawing"),
        expect(
            irrefutable_let_patterns,
            reason = "only Compositor variant exists without own-drawing"
        )
    )]
    let Canvases::Compositor(manager) = pictures.canvases.clone() else {
        buffer.destroy();
        return Err(io::Error::other("the compositor draws no canvases"));
    };
    let id = match pictures.next_handle() {
        Ok(id) => id,
        Err(error) => {
            buffer.destroy();
            return Err(error);
        }
    };
    let object = Handed::Compositor(create_canvas_image(
        &manager,
        id.0,
        &buffer,
        encoding,
        &pictures.handle,
        (width, height),
    ));
    if kept == Kept::Copied {
        buffer.destroy();
    }
    Ok((id, object))
}

#[cfg(feature = "own-drawing")]
fn take_own_image(
    pictures: &RefCell<crate::picture::Pictures>,
    connection: &Connection,
    drawing: &Rc<OwnDrawing>,
    size: (u32, u32),
    take: impl FnOnce(&OwnDrawing, u32) -> Result<(), meridian_vulkan::VulkanError>,
    released: Option<ReleaseCallback>,
) -> Option<Image> {
    let mut released = ReleaseGuard::new(released);
    let id = pictures
        .borrow_mut()
        .next_handle()
        .inspect_err(|error| tracing::warn!("cannot take an image: {error}"))
        .ok()?;
    take(drawing, id.0)
        .inspect_err(|error| tracing::warn!("cannot take an image: {error}"))
        .ok()?;
    Some(Image(Rc::new(Held {
        id,
        size,
        object: Handed::Own {
            id: id.0,
            drawing: Rc::downgrade(drawing),
            released: RefCell::new(released.take().map(|cb| cb as Box<dyn FnOnce()>)),
        },
        connection: connection.clone(),
    })))
}

impl Display {
    /// An image of `height` rows of `width` pixels, `stride` bytes apart
    /// in `pixels`, in `wl_shm`'s ARGB8888 in the machine's byte order and
    /// premultiplied; none when the compositor cannot take it.
    pub fn image_from_pixels(
        &self,
        width: u32,
        height: u32,
        stride: u32,
        pixels: &[u8],
    ) -> Option<Image> {
        #[cfg(feature = "own-drawing")]
        if let Canvases::Own(drawing) = &self.0.globals.canvases {
            return self.own_image(
                drawing,
                (width, height),
                |drawing, id| drawing.image(id, (width, height), stride, pixels),
                None,
            );
        }
        self.hand_over(width, height, ColorEncoding::default(), |pictures| {
            let buffer = pictures.shm_buffer("image", width, height, stride, pixels)?;
            Ok((buffer, Kept::Copied))
        })
    }

    /// An image the compositor reads from `dmabuf` (1..=4 planes) for as long as
    /// it is held or drawn; `released` is told once it is done with it, when
    /// what is in the buffer may change. None when the compositor cannot
    /// take buffers on the GPU.
    pub fn image_from_dmabuf(
        &self,
        dmabuf: Dmabuf<'_>,
        released: impl FnOnce() + Send + 'static,
    ) -> Option<Image> {
        if validate_dmabuf_planes(dmabuf).is_err() {
            released();
            return None;
        }
        #[cfg(feature = "own-drawing")]
        if let Canvases::Own(drawing) = &self.0.globals.canvases {
            return self.own_image(
                drawing,
                (dmabuf.width, dmabuf.height),
                |drawing, id| drawing.image_of_dmabuf(id, dmabuf),
                Some(Box::new(released)),
            );
        }
        let released: Released = Arc::new(Mutex::new(Some(Box::new(released))));
        let on_failure = Arc::clone(&released);
        let image = self.hand_over(
            dmabuf.width,
            dmabuf.height,
            dmabuf.encoding,
            move |pictures| {
                let dmabuf_global = pictures
                    .dmabuf
                    .as_ref()
                    .ok_or_else(|| io::Error::other("no zwp_linux_dmabuf_v1"))?;
                let buffer =
                    create_dmabuf_wl_buffer(dmabuf_global, &pictures.handle, dmabuf, released)?;
                Ok((buffer, Kept::UntilReleased))
            },
        );
        if image.is_none()
            && let Some(cb) = on_failure.lock().ok().and_then(|mut guard| guard.take())
        {
            cb();
        }
        image
    }

    pub(crate) fn hand_out_pictured(&self) {
        let pictured = std::mem::take(&mut self.0.heard.borrow_mut().pictured);
        for (id, size) in pictured {
            let Some(Picturing { object, ready }) =
                self.0.pictures.borrow_mut().picturing.remove(&id)
            else {
                continue;
            };
            let image = size.map(|size| {
                Image(Rc::new(Held {
                    id,
                    size,
                    object: Handed::Compositor(object.clone()),
                    connection: self.0.connection.clone(),
                }))
            });
            if image.is_none() {
                object.destroy();
                self.flush();
            }
            ready(image);
        }
    }

    fn hand_over(
        &self,
        width: u32,
        height: u32,
        encoding: ColorEncoding,
        make: impl FnOnce(&crate::picture::Pictures) -> io::Result<(WlBuffer, Kept)>,
    ) -> Option<Image> {
        let handed = hand_over_pictures(
            &mut self.0.pictures.borrow_mut(),
            width,
            height,
            encoding,
            make,
        );
        let (id, object) = match handed {
            Ok(handed) => handed,
            Err(error) => {
                tracing::warn!("cannot hand an image over: {error}");
                self.flush();
                return None;
            }
        };
        self.flush();
        Some(Image(Rc::new(Held {
            id,
            size: (width, height),
            object,
            connection: self.0.connection.clone(),
        })))
    }

    #[cfg(feature = "own-drawing")]
    fn own_image(
        &self,
        drawing: &Rc<OwnDrawing>,
        size: (u32, u32),
        take: impl FnOnce(&OwnDrawing, u32) -> Result<(), meridian_vulkan::VulkanError>,
        released: Option<ReleaseCallback>,
    ) -> Option<Image> {
        take_own_image(
            &self.0.pictures,
            &self.0.connection,
            drawing,
            size,
            take,
            released,
        )
    }
}

wayland_client::delegate_noop!(Heard: ignore ZwpLinuxBufferParamsV1);

impl Dispatch<ZwpLinuxDmabufV1, ()> for Heard {
    fn event(
        _: &mut Self,
        _: &ZwpLinuxDmabufV1,
        _: zwp_linux_dmabuf_v1::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlBuffer, Arc<AtomicBool>> for Heard {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        busy: &Arc<AtomicBool>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_buffer::Event::Release = event {
            busy.store(false, Ordering::Release);
        }
    }
}

impl Dispatch<WlBuffer, Released> for Heard {
    fn event(
        _: &mut Self,
        buffer: &WlBuffer,
        event: wl_buffer::Event,
        released: &Released,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wl_buffer::Event::Release = event else {
            return;
        };
        buffer.destroy();
        if let Some(released) = released.lock().ok().and_then(|mut told| told.take()) {
            released();
        }
    }
}

impl Dispatch<MeridianCanvasImageV1, ImageId> for Heard {
    fn event(
        heard: &mut Self,
        _: &MeridianCanvasImageV1,
        event: meridian_canvas_image_v1::Event,
        id: &ImageId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let size = match event {
            meridian_canvas_image_v1::Event::Ready { width, height } => Some((width, height)),
            meridian_canvas_image_v1::Event::Failed { reason } => {
                tracing::warn!("the compositor cannot picture an output: {reason}");
                None
            }
            _ => return,
        };
        heard.pictured.push((*id, size));
    }
}

impl Dispatch<MeridianCanvasImageV1, (u32, u32)> for Heard {
    fn event(
        _: &mut Self,
        _: &MeridianCanvasImageV1,
        event: meridian_canvas_image_v1::Event,
        (width, height): &(u32, u32),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Images of buffers are ready as they are made.
        if let meridian_canvas_image_v1::Event::Failed { reason } = event {
            tracing::warn!("the compositor cannot draw an image of {width}x{height}: {reason}");
        }
    }
}

impl crate::meridian::OutputPictures for Display {
    fn picture_output(
        &self,
        output: &str,
        cursors: bool,
        ready: impl FnOnce(Option<Image>) + 'static,
    ) {
        let asked = self.output(output).and_then(|output| {
            let mut pictures = self.0.pictures.borrow_mut();
            let manager = match &pictures.canvases {
                Canvases::Compositor(manager) if manager.version() >= 2 => manager.clone(),
                Canvases::Compositor(_) => {
                    tracing::warn!("the compositor pictures no outputs");
                    return None;
                }
                #[cfg(feature = "own-drawing")]
                Canvases::Own(_) => {
                    tracing::warn!("the compositor pictures no outputs");
                    return None;
                }
            };
            let id = pictures
                .next_handle()
                .inspect_err(|error| tracing::warn!("cannot picture {output:?}: {error}"))
                .ok()?;
            let object =
                manager.capture_output(id.0, &output, u32::from(cursors), &pictures.handle, id);
            Some((id, object))
        });
        let Some((id, object)) = asked else {
            ready(None);
            return;
        };
        self.0.pictures.borrow_mut().picturing.insert(
            id,
            Picturing {
                object,
                ready: Box::new(ready),
            },
        );
        self.flush();
    }
}
