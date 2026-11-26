//! Pictures the program holds: pixels in memory, copied to the compositor
//! once, or a buffer on the GPU, which the compositor reads in place. Any
//! canvas of the connection draws one while a view shows it, for as long
//! as the program holds it.

use std::{
    cell::RefCell,
    fmt,
    fs::File,
    io::{self, Write},
    os::fd::{AsFd, BorrowedFd},
    rc::{Rc, Weak},
    sync::Mutex,
};

use meridian_canvas::ImageId;
use rustix::fs::MemfdFlags;
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_shm,
    },
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};

use crate::{
    display::{Canvases, Display, Heard},
    drawing::OwnDrawing,
    picture::Picturing,
    protocol::meridian_canvas_image_v1::{self, MeridianCanvasImageV1},
};

/// A picture held for views to show; let go of as the last clone of it
/// goes.
#[derive(Clone)]
pub struct Image(Rc<Held>);

struct Held {
    id: ImageId,
    size: (u32, u32),
    object: Handed,
    connection: Connection,
}

pub(crate) enum Handed {
    Compositor(MeridianCanvasImageV1),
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

/// Live frame sink that replaces GPU dmabuf or pixel frames in place without
/// rebuilding the component's view tree.
#[derive(Clone)]
pub struct FrameSink(Rc<RefCell<LiveFrame>>);

type OwnLive = (ImageId, Weak<OwnDrawing>, Option<Box<dyn FnOnce() + Send>>);

struct LiveFrame {
    display: Display,
    own: Option<OwnLive>,
    compositor: Option<Image>,
    size: Option<(u32, u32)>,
}

impl Drop for LiveFrame {
    fn drop(&mut self) {
        if let Some((id, drawing, released)) = self.own.take() {
            if let Some(drawing) = drawing.upgrade() {
                drawing.let_go_of_image(id.0);
            }
            if let Some(released) = released {
                released();
            }
        }
    }
}

impl PartialEq for FrameSink {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl fmt::Debug for FrameSink {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FrameSink")
            .field("size", &self.0.borrow().size)
            .finish()
    }
}

impl FrameSink {
    /// Size in pixels of the frame currently held, if any.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.0.borrow().size
    }

    /// Replaces the frame with a GPU dmabuf plane without rebuilding the view
    /// tree. Invokes `released` once the previous or replaced buffer is no
    /// longer in use.
    pub fn update_dmabuf(
        &self,
        plane: Dmabuf<'_>,
        released: impl FnOnce() + Send + 'static,
    ) -> bool {
        let mut live = self.0.borrow_mut();
        if let Canvases::Own(drawing) = &live.display.0.globals.canvases {
            let drawing = Rc::clone(drawing);
            let id = if let Some((id, _, _)) = &live.own {
                *id
            } else {
                let Ok(id) = live.display.0.pictures.borrow_mut().next_handle() else {
                    return false;
                };
                id
            };
            if let Err(error) = drawing.image_of_dmabuf(id.0, plane) {
                tracing::warn!("cannot update live dmabuf frame: {error}");
                return false;
            }
            let prev_released = live.own.as_mut().and_then(|(_, _, r)| r.take());
            live.own = Some((id, Rc::downgrade(&drawing), Some(Box::new(released))));
            live.size = Some((plane.width, plane.height));
            drawing.all_due();
            live.display.0.heard.borrow_mut().changed = true;
            let display = live.display.clone();
            drop(live);
            if let Some(prev) = prev_released {
                prev();
            }
            display.tell();
            return true;
        }
        let display = live.display.clone();
        drop(live);
        let Some(image) = display.image_from_dmabuf(plane, released) else {
            return false;
        };
        let mut live = self.0.borrow_mut();
        live.size = Some(image.size());
        live.compositor = Some(image);
        display.0.heard.borrow_mut().changed = true;
        drop(live);
        display.tell();
        true
    }

    /// Replaces the frame with premultiplied ARGB8888 pixels without
    /// rebuilding the view tree.
    pub fn update_pixels(&self, width: u32, height: u32, stride: u32, pixels: &[u8]) -> bool {
        let mut live = self.0.borrow_mut();
        if let Canvases::Own(drawing) = &live.display.0.globals.canvases {
            let drawing = Rc::clone(drawing);
            let id = if let Some((id, _, _)) = &live.own {
                *id
            } else {
                let Ok(id) = live.display.0.pictures.borrow_mut().next_handle() else {
                    return false;
                };
                id
            };
            if let Err(error) = drawing.image(id.0, (width, height), stride, pixels) {
                tracing::warn!("cannot update live pixel frame: {error}");
                return false;
            }
            let prev_released = live.own.as_mut().and_then(|(_, _, r)| r.take());
            live.own = Some((id, Rc::downgrade(&drawing), None));
            live.size = Some((width, height));
            drawing.all_due();
            live.display.0.heard.borrow_mut().changed = true;
            let display = live.display.clone();
            drop(live);
            if let Some(prev) = prev_released {
                prev();
            }
            display.tell();
            return true;
        }
        let display = live.display.clone();
        drop(live);
        let Some(image) = display.image_from_pixels(width, height, stride, pixels) else {
            return false;
        };
        let mut live = self.0.borrow_mut();
        live.size = Some(image.size());
        live.compositor = Some(image);
        display.0.heard.borrow_mut().changed = true;
        drop(live);
        display.tell();
        true
    }

    /// Clears the current frame so views showing this sink draw nothing until
    /// another frame arrives.
    pub fn clear(&self) {
        let mut live = self.0.borrow_mut();
        let prev_released = live.own.take().and_then(|(id, drawing, released)| {
            if let Some(drawing) = drawing.upgrade() {
                drawing.let_go_of_image(id.0);
                drawing.all_due();
            }
            released
        });
        live.compositor = None;
        live.size = None;
        let display = live.display.clone();
        display.0.heard.borrow_mut().changed = true;
        drop(live);
        if let Some(prev) = prev_released {
            prev();
        }
        display.tell();
    }

    pub(crate) fn current(&self) -> Option<(ImageId, (u32, u32))> {
        let live = self.0.borrow();
        let size = live.size?;
        if let Some((id, _, _)) = &live.own {
            return Some((*id, size));
        }
        live.compositor.as_ref().map(|img| (img.id(), img.size()))
    }
}

/// Pixels copied out of the compositor: `height` rows of `width`, `stride`
/// bytes apart, in `wl_shm`'s ARGB8888 in the machine's byte order and
/// premultiplied.
#[derive(Clone, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub bytes: Vec<u8>,
}

impl Pixels {
    /// The pixels of `png`, premultiplied as the compositor takes them.
    ///
    /// # Errors
    /// When `png` cannot be read as a PNG.
    pub fn from_png(png: &[u8]) -> Result<Self, png::DecodingError> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let mut reader = decoder.read_info()?;
        let mut bytes = vec![0; reader.output_buffer_size().unwrap_or(0)];
        let frame = reader.next_frame(&mut bytes)?;
        let (width, height) = (frame.width, frame.height);
        let channels = frame.color_type.samples();
        let row = frame.line_size;
        let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
        for line in bytes.chunks(row).take(height as usize) {
            for pixel in line.chunks(channels).take(width as usize) {
                let (red, green, blue, alpha) = match *pixel {
                    [grey] => (grey, grey, grey, 0xFF),
                    [grey, alpha] => (grey, grey, grey, alpha),
                    [red, green, blue] => (red, green, blue, 0xFF),
                    [red, green, blue, alpha, ..] => (red, green, blue, alpha),
                    _ => (0, 0, 0, 0),
                };
                let premultiplied = |channel: u8| {
                    u8::try_from((u16::from(channel) * u16::from(alpha) + 127) / 255)
                        .unwrap_or(0xFF)
                };
                pixels.extend(
                    u32::from_be_bytes([
                        alpha,
                        premultiplied(red),
                        premultiplied(green),
                        premultiplied(blue),
                    ])
                    .to_ne_bytes(),
                );
            }
        }
        Ok(Self {
            width,
            height,
            stride: width * 4,
            bytes: pixels,
        })
    }

    /// Straight RGBA rows with no gaps, as PNGs and notifications take
    /// them.
    #[must_use]
    pub fn straight(&self) -> Vec<u8> {
        let row = self.stride as usize;
        let mut straight = Vec::with_capacity(self.width as usize * self.height as usize * 4);
        for line in self.bytes.chunks(row).take(self.height as usize) {
            for pixel in line.chunks_exact(4).take(self.width as usize) {
                let [alpha, red, green, blue] =
                    u32::from_ne_bytes([pixel[0], pixel[1], pixel[2], pixel[3]]).to_be_bytes();
                let unmultiplied = |channel: u8| match alpha {
                    0 => 0,
                    0xFF => channel,
                    _ => u8::try_from(
                        (u32::from(channel) * 255 + u32::from(alpha) / 2) / u32::from(alpha),
                    )
                    .unwrap_or(0xFF),
                };
                straight.extend([
                    unmultiplied(red),
                    unmultiplied(green),
                    unmultiplied(blue),
                    alpha,
                ]);
            }
        }
        straight
    }

    /// The pixels as a PNG, written fast or squeezed `small`.
    ///
    /// # Errors
    /// When the PNG cannot be written.
    pub fn png(&self, small: bool) -> Result<Vec<u8>, png::EncodingError> {
        let mut png = Vec::new();
        let mut encoder = png::Encoder::new(&mut png, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(if small {
            png::Compression::Balanced
        } else {
            png::Compression::Fast
        });
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&self.straight())?;
        writer.finish()?;
        Ok(png)
    }
}

impl fmt::Debug for Pixels {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Pixels")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

/// One plane of a buffer on the GPU: a DRM fourcc and modifier, and where
/// its rows lie in the file.
#[derive(Debug, Clone, Copy)]
pub struct Dmabuf<'a> {
    pub fd: BorrowedFd<'a>,
    pub width: u32,
    pub height: u32,
    pub fourcc: u32,
    pub modifier: u64,
    pub stride: u32,
    pub offset: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    Copied,
    UntilReleased,
}

type Released = Mutex<Option<Box<dyn FnOnce() + Send>>>;

impl Display {
    /// Creates a live [`FrameSink`] that updates video or camera frames in
    /// place without rebuilding the app's view tree.
    pub fn frame_sink(&self) -> FrameSink {
        FrameSink(Rc::new(RefCell::new(LiveFrame {
            display: self.clone(),
            own: None,
            compositor: None,
            size: None,
        })))
    }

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
        if let Canvases::Own(drawing) = &self.0.globals.canvases {
            return self.own_image(
                drawing,
                (width, height),
                |drawing, id| drawing.image(id, (width, height), stride, pixels),
                None,
            );
        }
        self.hand_over(width, height, |pictures| {
            let shm = pictures
                .shm
                .as_ref()
                .ok_or_else(|| io::Error::other("no wl_shm"))?;
            let too_large = || io::Error::other(format!("{width}x{height} is too large"));
            let length =
                i32::try_from(u64::from(stride) * u64::from(height)).map_err(|_| too_large())?;
            let (Ok(shown_width), Ok(shown_height), Ok(row)) = (
                i32::try_from(width),
                i32::try_from(height),
                i32::try_from(stride),
            ) else {
                return Err(too_large());
            };
            let mut file = File::from(rustix::fs::memfd_create("image", MemfdFlags::CLOEXEC)?);
            file.set_len(length.unsigned_abs().into())?;
            // The last row can stop short of the stride.
            file.write_all(&pixels[..pixels.len().min(length.unsigned_abs() as usize)])?;
            let pool = shm.create_pool(file.as_fd(), length, &pictures.handle, ());
            let buffer = pool.create_buffer(
                0,
                shown_width,
                shown_height,
                row,
                wl_shm::Format::Argb8888,
                &pictures.handle,
                (),
            );
            pool.destroy();
            Ok((buffer, Kept::Copied))
        })
    }

    /// An image the compositor reads from `plane` for as long as it is
    /// held or drawn; `released` is told once it is done with it, when
    /// what is in the buffer may change. None when the compositor cannot
    /// take buffers on the GPU.
    pub fn image_from_dmabuf(
        &self,
        plane: Dmabuf<'_>,
        released: impl FnOnce() + Send + 'static,
    ) -> Option<Image> {
        if let Canvases::Own(drawing) = &self.0.globals.canvases {
            return self.own_image(
                drawing,
                (plane.width, plane.height),
                |drawing, id| drawing.image_of_dmabuf(id, plane),
                Some(Box::new(released)),
            );
        }
        let released: Released = Mutex::new(Some(Box::new(released)));
        self.hand_over(plane.width, plane.height, move |pictures| {
            let dmabuf = pictures
                .dmabuf
                .as_ref()
                .ok_or_else(|| io::Error::other("no zwp_linux_dmabuf_v1"))?;
            let (Ok(width), Ok(height)) = (i32::try_from(plane.width), i32::try_from(plane.height))
            else {
                return Err(io::Error::other("too large"));
            };
            let params = dmabuf.create_params(&pictures.handle, ());
            params.add(
                plane.fd,
                0,
                plane.offset,
                plane.stride,
                (plane.modifier >> 32) as u32,
                (plane.modifier & 0xffff_ffff) as u32,
            );
            let buffer = params.create_immed(
                width,
                height,
                plane.fourcc,
                zwp_linux_buffer_params_v1::Flags::empty(),
                &pictures.handle,
                released,
            );
            params.destroy();
            Ok((buffer, Kept::UntilReleased))
        })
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
        make: impl FnOnce(&crate::picture::Pictures) -> io::Result<(WlBuffer, Kept)>,
    ) -> Option<Image> {
        let handed = {
            let mut pictures = self.0.pictures.borrow_mut();
            make(&pictures).and_then(|(buffer, kept)| {
                let Canvases::Compositor(manager) = pictures.canvases.clone() else {
                    return Err(io::Error::other("the compositor draws no canvases"));
                };
                let id = pictures.next_handle()?;
                let object = Handed::Compositor(manager.create_image(
                    id.0,
                    &buffer,
                    &pictures.handle,
                    (width, height),
                ));
                if kept == Kept::Copied {
                    buffer.destroy();
                }
                Ok((id, object))
            })
        };
        let (id, object) = handed
            .inspect_err(|error| tracing::warn!("cannot hand an image over: {error}"))
            .ok()?;
        self.flush();
        Some(Image(Rc::new(Held {
            id,
            size: (width, height),
            object,
            connection: self.0.connection.clone(),
        })))
    }

    fn own_image(
        &self,
        drawing: &Rc<OwnDrawing>,
        size: (u32, u32),
        take: impl FnOnce(&OwnDrawing, u32) -> Result<(), meridian_vulkan::VulkanError>,
        released: Option<Box<dyn FnOnce()>>,
    ) -> Option<Image> {
        let id = self
            .0
            .pictures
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
                released: RefCell::new(released),
            },
            connection: self.0.connection.clone(),
        })))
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
                _ => {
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

#[cfg(test)]
mod tests {
    use super::Pixels;

    #[test]
    fn a_png_read_back_is_the_pixels_it_was_written_from() {
        // Half see-through red, and opaque blue, premultiplied.
        let argb = |pixel: [u8; 4]| u32::from_be_bytes(pixel).to_ne_bytes();
        let bytes = [argb([0x80, 0x80, 0, 0]), argb([0xFF, 0, 0, 0xFF])].concat();
        let pixels = Pixels {
            width: 2,
            height: 1,
            stride: 8,
            bytes,
        };
        let png = pixels.png(false).unwrap();
        assert_eq!(pixels.straight(), [0xFF, 0, 0, 0x80, 0, 0, 0xFF, 0xFF]);
        assert_eq!(Pixels::from_png(&png).unwrap(), pixels);
    }
}
