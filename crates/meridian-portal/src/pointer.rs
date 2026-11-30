//! The pointer over a recorded source, for streams that carry it beside the
//! picture instead of in it: where it is, and a copy of its image.

use std::{fs::File, os::fd::AsFd, os::unix::fs::FileExt, rc::Rc, sync::Arc};

use pipewire::spa::sys as spa_sys;
use wayland_client::{
    WEnum,
    protocol::{wl_buffer::WlBuffer, wl_shm},
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_cursor_session_v1::{self, ExtImageCopyCaptureCursorSessionV1},
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};

use crate::wayland::{Sink, Wayland};

pub enum PointerEvent {
    Cursor(ext_image_copy_capture_cursor_session_v1::Event),
    Images(ext_image_copy_capture_session_v1::Event),
    Frame(ext_image_copy_capture_frame_v1::Event),
}

/// What became of the pointer after it was heard from.
#[derive(Debug, PartialEq, Eq)]
pub enum News {
    Nothing,
    Changed,
    /// An image failed to come, and is to be asked for again later.
    Retry,
}

pub struct Image {
    pub width: u32,
    pub height: u32,
    pub stride: i32,
    /// One of the `SPA_VIDEO_FORMAT_` formats.
    pub format: u32,
    pub pixels: Vec<u8>,
    /// Goes up with every new image.
    pub serial: u64,
}

struct Memory {
    proxy: WlBuffer,
    file: File,
    format: wl_shm::Format,
}

pub struct Pointer {
    wayland: Rc<Wayland>,
    session: ExtImageCopyCaptureCursorSessionV1,
    images: ExtImageCopyCaptureSessionV1,
    hand_on: Arc<dyn Fn(PointerEvent) + Send + Sync>,
    entered: bool,
    /// Where the hotspot is, in the source's buffer.
    pub position: (i32, i32),
    pub hotspot: (i32, i32),
    offered_size: (u32, u32),
    offered_formats: Vec<wl_shm::Format>,
    memory: Option<Memory>,
    pub image: Image,
    frame: Option<ExtImageCopyCaptureFrameV1>,
    stopped: bool,
}

const LAYOUTS: [(wl_shm::Format, u32); 2] = [
    (wl_shm::Format::Argb8888, spa_sys::SPA_VIDEO_FORMAT_BGRA),
    (wl_shm::Format::Abgr8888, spa_sys::SPA_VIDEO_FORMAT_RGBA),
];

impl Pointer {
    /// Follows the pointer through `session`, handing what is heard of it
    /// to `hand_on` for [`Self::heard`].
    pub fn new(
        wayland: Rc<Wayland>,
        session: ExtImageCopyCaptureCursorSessionV1,
        hand_on: Arc<dyn Fn(PointerEvent) + Send + Sync>,
    ) -> Self {
        let images_hand_on = Arc::clone(&hand_on);
        let images = session.get_capture_session(
            &wayland.handle(),
            Sink::new(move |event| images_hand_on(PointerEvent::Images(event))),
        );
        Self {
            wayland,
            session,
            images,
            hand_on,
            entered: false,
            position: (0, 0),
            hotspot: (0, 0),
            offered_size: (0, 0),
            offered_formats: Vec::new(),
            memory: None,
            image: Image {
                width: 0,
                height: 0,
                stride: 0,
                format: 0,
                pixels: Vec::new(),
                serial: 0,
            },
            frame: None,
            stopped: false,
        }
    }

    /// Over the source, with an image to show.
    pub fn shown(&self) -> bool {
        self.entered && self.image.serial > 0
    }

    pub fn heard(&mut self, heard: &PointerEvent) -> News {
        use ext_image_copy_capture_cursor_session_v1::Event as Cursor;
        use ext_image_copy_capture_frame_v1::Event as Frame;
        use ext_image_copy_capture_session_v1::Event as Images;
        match heard {
            PointerEvent::Cursor(Cursor::Enter) => self.entered = true,
            PointerEvent::Cursor(Cursor::Leave) => self.entered = false,
            PointerEvent::Cursor(Cursor::Position { x, y }) => self.position = (*x, *y),
            PointerEvent::Cursor(Cursor::Hotspot { x, y }) => self.hotspot = (*x, *y),
            PointerEvent::Images(Images::BufferSize { width, height }) => {
                self.offered_size = (*width, *height);
                return News::Nothing;
            }
            PointerEvent::Images(Images::ShmFormat {
                format: WEnum::Value(format),
            }) => {
                self.offered_formats.push(*format);
                return News::Nothing;
            }
            PointerEvent::Images(Images::Done) => {
                self.apply_constraints();
                return News::Nothing;
            }
            PointerEvent::Images(Images::Stopped) => {
                self.stopped = true;
                self.entered = false;
            }
            PointerEvent::Frame(Frame::Ready) => {
                self.drop_frame();
                self.read_image();
                self.capture();
            }
            PointerEvent::Frame(Frame::Failed { .. }) => {
                self.drop_frame();
                // A frame can fail while the pointer is away; the session
                // says so itself if it is over for good.
                return if self.stopped {
                    News::Nothing
                } else {
                    News::Retry
                };
            }
            _ => return News::Nothing,
        }
        News::Changed
    }

    fn apply_constraints(&mut self) {
        let offered = std::mem::take(&mut self.offered_formats);
        let (width, height) = self.offered_size;
        let Some(&(format, video_format)) = LAYOUTS
            .iter()
            .find(|(format, _)| offered.contains(format))
            .filter(|_| width > 0 && height > 0)
        else {
            tracing::warn!("the compositor offers no cursor image to read");
            return;
        };
        if self
            .memory
            .as_ref()
            .is_some_and(|memory| memory.format == format)
            && (width, height) == (self.image.width, self.image.height)
        {
            return;
        }
        self.drop_frame();
        self.release();
        let stride = width * 4;
        let size = stride * height;
        let file = rustix::fs::memfd_create("meridian-cursor", rustix::fs::MemfdFlags::CLOEXEC)
            .map(File::from)
            .map_err(std::io::Error::from)
            .and_then(|file| {
                file.set_len(u64::from(size))?;
                Ok(file)
            });
        let file = match file {
            Ok(file) => file,
            Err(error) => {
                tracing::warn!("no memory for a {width}x{height} cursor: {error}");
                return;
            }
        };
        let handle = self.wayland.handle();
        let (stride, size) = (stride.cast_signed(), size.cast_signed());
        let pool = self
            .wayland
            .globals
            .shm
            .create_pool(file.as_fd(), size, &handle, ());
        let proxy = pool.create_buffer(
            0,
            width.cast_signed(),
            height.cast_signed(),
            stride,
            format,
            &handle,
            (),
        );
        pool.destroy();
        self.memory = Some(Memory {
            proxy,
            file,
            format,
        });
        self.image.width = width;
        self.image.height = height;
        self.image.stride = stride;
        self.image.format = video_format;
        self.capture();
    }

    /// Asks for the next image, which the compositor only answers once the
    /// image changes.
    pub fn capture(&mut self) {
        let Some(memory) = self
            .memory
            .as_ref()
            .filter(|_| self.frame.is_none() && !self.stopped)
        else {
            return;
        };
        let hand_on = Arc::clone(&self.hand_on);
        let frame = self.images.create_frame(
            &self.wayland.handle(),
            Sink::new(move |event| hand_on(PointerEvent::Frame(event))),
        );
        frame.attach_buffer(&memory.proxy);
        frame.damage_buffer(
            0,
            0,
            self.image.width.cast_signed(),
            self.image.height.cast_signed(),
        );
        frame.capture();
        self.wayland.flush();
        self.frame = Some(frame);
    }

    /// A copy, since the next image is written into the same memory.
    fn read_image(&mut self) {
        let Some(memory) = &self.memory else {
            return;
        };
        let size = (self.image.stride.unsigned_abs() * self.image.height) as usize;
        let mut pixels = vec![0; size];
        if memory.file.read_exact_at(&mut pixels, 0).is_ok() {
            self.image.pixels = pixels;
            self.image.serial += 1;
        }
    }

    fn drop_frame(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
    }

    fn release(&mut self) {
        if let Some(memory) = self.memory.take() {
            memory.proxy.destroy();
        }
    }
}

impl Drop for Pointer {
    fn drop(&mut self) {
        self.drop_frame();
        self.images.destroy();
        self.session.destroy();
        self.release();
        self.wayland.flush();
    }
}
