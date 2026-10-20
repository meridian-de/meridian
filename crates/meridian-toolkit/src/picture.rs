//! Pictures read from files: decoded by glycin's loaders, each in a
//! sandbox of its own, and handed to the compositor once, for the canvases
//! of the connection to draw for as long as one of them shows the picture.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Write},
    os::fd::AsFd,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
};

use meridian_canvas::ImageId;
use rustix::fs::MemfdFlags;
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    protocol::{
        wl_buffer::WlBuffer,
        wl_shm::{self, WlShm},
        wl_shm_pool::WlShmPool,
    },
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1;

use crate::{
    display::{Display, Heard, Shared},
    draw,
    protocol::{
        meridian_canvas_image_v1::{self, MeridianCanvasImageV1},
        meridian_canvas_manager_v1::MeridianCanvasManagerV1,
    },
};

/// How a picture's pixels lie in memory, as `wl_shm`'s ARGB8888 has them
/// in the machine's byte order, premultiplied as Wayland's buffers are.
#[cfg(target_endian = "little")]
const FORMAT: (glycin::MemoryFormat, glycin::MemoryFormatSelection) = (
    glycin::MemoryFormat::B8g8r8a8Premultiplied,
    glycin::MemoryFormatSelection::B8g8r8a8Premultiplied,
);
#[cfg(target_endian = "big")]
const FORMAT: (glycin::MemoryFormat, glycin::MemoryFormatSelection) = (
    glycin::MemoryFormat::A8r8g8b8Premultiplied,
    glycin::MemoryFormatSelection::A8r8g8b8Premultiplied,
);

pub(crate) struct Pictures {
    pub(crate) manager: MeridianCanvasManagerV1,
    pub(crate) shm: Option<WlShm>,
    pub(crate) dmabuf: Option<ZwpLinuxDmabufV1>,
    pub(crate) handle: QueueHandle<Heard>,
    shared: Weak<Shared>,
    kept: HashMap<PathBuf, Kept>,
    pub(crate) picturing: HashMap<ImageId, Picturing>,
    next: u32,
}

struct Kept {
    shown: usize,
    picture: Picture,
    waiting: Vec<Ready>,
}

type Ready = Box<dyn FnOnce(bool)>;

pub(crate) struct Picturing {
    pub(crate) object: MeridianCanvasImageV1,
    pub(crate) ready: Box<dyn FnOnce(Option<crate::Image>)>,
}

enum Picture {
    Reading(glib::JoinHandle<()>),
    Read {
        id: ImageId,
        size: (u32, u32),
        object: MeridianCanvasImageV1,
    },
    Unreadable,
}

impl Pictures {
    pub(crate) fn new(
        manager: MeridianCanvasManagerV1,
        (shm, dmabuf): (Option<WlShm>, Option<ZwpLinuxDmabufV1>),
        handle: QueueHandle<Heard>,
        shared: Weak<Shared>,
    ) -> Self {
        Self {
            manager,
            shm,
            dmabuf,
            handle,
            shared,
            kept: HashMap::new(),
            picturing: HashMap::new(),
            next: 0,
        }
    }

    fn shown(&mut self, before: &HashSet<PathBuf>, now: &HashSet<PathBuf>) {
        for path in now.difference(before) {
            if let Some(kept) = self.kept.get_mut(path) {
                kept.shown += 1;
            }
        }
        for path in before.difference(now) {
            self.let_go(path);
        }
    }

    fn let_go(&mut self, path: &Path) {
        let Some(kept) = self.kept.get_mut(path) else {
            return;
        };
        kept.shown = kept.shown.saturating_sub(1);
        if kept.shown > 0 {
            return;
        }
        match self.kept.remove(path).map(|kept| kept.picture) {
            Some(Picture::Reading(reading)) => reading.abort(),
            Some(Picture::Read { object, .. }) => object.destroy(),
            Some(Picture::Unreadable) | None => {}
        }
    }

    fn read(&self, path: &Path) -> Picture {
        if self.shm.is_none() {
            tracing::warn!("cannot hand {} over without wl_shm", path.display());
            return Picture::Unreadable;
        }
        let shared = self.shared.clone();
        let path = path.to_owned();
        let reading = glib::MainContext::ref_thread_default().spawn_local(async move {
            let decoded = decode(&path).await;
            let Some(shared) = shared.upgrade() else {
                return;
            };
            let (read, waiting) = shared.pictures.borrow_mut().decoded(&path, decoded);
            shared.heard.borrow_mut().changed = true;
            let display = Display(shared);
            display.flush();
            for ready in waiting {
                ready(read);
            }
            display.tell();
        });
        Picture::Reading(reading)
    }

    fn decoded(
        &mut self,
        path: &Path,
        decoded: Result<glycin::Frame, glycin::ErrorCtx>,
    ) -> (bool, Vec<Ready>) {
        if !self.kept.contains_key(path) {
            return (false, Vec::new());
        }
        let picture = match decoded {
            Ok(frame) => match self.hand_over(path, &frame) {
                Ok(picture) => picture,
                Err(error) => {
                    tracing::warn!("cannot hand {} over: {error}", path.display());
                    Picture::Unreadable
                }
            },
            Err(error) => {
                tracing::warn!("cannot read {}: {error}", path.display());
                Picture::Unreadable
            }
        };
        let read = matches!(picture, Picture::Read { .. });
        let Some(kept) = self.kept.get_mut(path) else {
            return (false, Vec::new());
        };
        kept.picture = picture;
        (read, std::mem::take(&mut kept.waiting))
    }

    fn kept(&mut self, path: &Path) -> &mut Kept {
        if !self.kept.contains_key(path) {
            let picture = self.read(path);
            self.kept.insert(
                path.to_owned(),
                Kept {
                    shown: 0,
                    picture,
                    waiting: Vec::new(),
                },
            );
        }
        self.kept.get_mut(path).expect("kept")
    }

    pub(crate) fn next_handle(&mut self) -> io::Result<ImageId> {
        let next = self
            .next
            .checked_add(1)
            .ok_or_else(|| io::Error::other("no image handles are left"))?;
        Ok(ImageId(std::mem::replace(&mut self.next, next)))
    }

    fn hand_over(&mut self, path: &Path, frame: &glycin::Frame) -> io::Result<Picture> {
        if frame.memory_format() != FORMAT.0 {
            return Err(io::Error::other(format!(
                "decoded as {:?}",
                frame.memory_format()
            )));
        }
        let (width, height, stride) = (frame.width(), frame.height(), frame.stride());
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
        let shm = self
            .shm
            .as_ref()
            .ok_or_else(|| io::Error::other("no wl_shm"))?;
        let mut file = File::from(rustix::fs::memfd_create("picture", MemfdFlags::CLOEXEC)?);
        file.set_len(length.unsigned_abs().into())?;
        // The last row can stop short of the stride.
        let bytes = frame.buf_slice();
        file.write_all(&bytes[..bytes.len().min(length.unsigned_abs() as usize)])?;
        let pool = shm.create_pool(file.as_fd(), length, &self.handle, ());
        let buffer = pool.create_buffer(
            0,
            shown_width,
            shown_height,
            row,
            wl_shm::Format::Argb8888,
            &self.handle,
            (),
        );
        let id = self.next_handle()?;
        let object = self
            .manager
            .create_image(id.0, &buffer, &self.handle, path.to_owned());
        buffer.destroy();
        pool.destroy();
        Ok(Picture::Read {
            id,
            size: (width, height),
            object,
        })
    }
}

impl draw::Pictures for Pictures {
    fn picture(&mut self, path: &Path) -> Option<(ImageId, (u32, u32))> {
        match self.kept(path).picture {
            Picture::Read { id, size, .. } => Some((id, size)),
            Picture::Reading(_) | Picture::Unreadable => None,
        }
    }
}

/// A picture read ahead of a surface showing it, kept read for as long as
/// this is held.
pub struct KeptPicture {
    path: PathBuf,
    shared: Weak<Shared>,
}

impl Display {
    /// Reads the picture in the file at `path` ahead of showing it, and
    /// tells `ready` whether it could be read once it is: at once, when it
    /// was read before. It stays read while what this returns is held, so
    /// a view showing it shows it from its first frame.
    pub fn read_picture(&self, path: &Path, ready: impl FnOnce(bool) + 'static) -> KeptPicture {
        let read = {
            let mut pictures = self.0.pictures.borrow_mut();
            let kept = pictures.kept(path);
            kept.shown += 1;
            match kept.picture {
                Picture::Reading(_) => {
                    kept.waiting.push(Box::new(ready));
                    None
                }
                Picture::Read { .. } => Some((true, ready)),
                Picture::Unreadable => Some((false, ready)),
            }
        };
        self.flush();
        if let Some((read, ready)) = read {
            ready(read);
        }
        KeptPicture {
            path: path.to_owned(),
            shared: Rc::downgrade(&self.0),
        }
    }
}

impl Display {
    /// How many pixels across and down the picture in the file at `path`
    /// is, once it is read, while a surface shows it or it is kept read.
    pub fn picture_size(&self, path: &Path) -> Option<(u32, u32)> {
        match self.0.pictures.borrow().kept.get(path)?.picture {
            Picture::Read { size, .. } => Some(size),
            Picture::Reading(_) | Picture::Unreadable => None,
        }
    }
}

impl Drop for KeptPicture {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.pictures.borrow_mut().let_go(&self.path);
        }
    }
}

async fn decode(path: &Path) -> Result<glycin::Frame, glycin::ErrorCtx> {
    let mut loader = glycin::Loader::new(gio::File::for_path(path));
    loader.accepted_memory_formats(FORMAT.1);
    loader.load().await?.next_frame().await
}

#[derive(Default)]
pub(crate) struct Shown {
    paths: HashSet<PathBuf>,
    shared: Weak<Shared>,
}

pub(crate) struct Asking<'a> {
    pub(crate) pictures: &'a mut Pictures,
    pub(crate) asked: HashSet<PathBuf>,
}

impl draw::Pictures for Asking<'_> {
    fn picture(&mut self, path: &Path) -> Option<(ImageId, (u32, u32))> {
        if !self.asked.contains(path) {
            self.asked.insert(path.to_owned());
        }
        self.pictures.picture(path)
    }
}

impl Shown {
    pub(crate) fn drawn(&mut self, display: &Display, asking: Asking<'_>) {
        if self.paths.is_empty() && asking.asked.is_empty() {
            return;
        }
        asking.pictures.shown(&self.paths, &asking.asked);
        self.paths = asking.asked;
        self.shared = Rc::downgrade(&display.0);
    }
}

impl Shown {
    pub(crate) fn read(&self, display: &Display) -> bool {
        let pictures = display.shared().pictures.borrow();
        self.paths.iter().all(|path| {
            !matches!(
                pictures.kept.get(path).map(|kept| &kept.picture),
                Some(Picture::Reading(_))
            )
        })
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        if let Some(shared) = self.shared.upgrade() {
            shared
                .pictures
                .borrow_mut()
                .shown(&self.paths, &HashSet::new());
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_picture_is_read_premultiplied_in_the_order_shared_memory_takes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("half.png");
        let file = std::fs::File::create(&path).unwrap();
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), 3, 2);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .write_header()
            .and_then(|mut writer| writer.write_image_data(&[0xFF, 0x80, 0x00, 0x80].repeat(6)))
            .unwrap();
        let frame = glib::MainContext::new()
            .block_on(super::decode(&path))
            .unwrap();
        assert_eq!((frame.width(), frame.height()), (3, 2));
        assert_eq!(frame.memory_format(), super::FORMAT.0);
        let pixel = &frame.buf_slice()[..4];
        let expected: [u8; 4] = if cfg!(target_endian = "little") {
            [0x00, 0x40, 0x80, 0x80]
        } else {
            [0x80, 0x80, 0x40, 0x00]
        };
        for (channel, expected) in pixel.iter().zip(expected) {
            assert!(channel.abs_diff(expected) <= 1, "{pixel:02x?}");
        }
    }
}

wayland_client::delegate_noop!(Heard: ignore WlShm);
wayland_client::delegate_noop!(Heard: ignore WlShmPool);
wayland_client::delegate_noop!(Heard: ignore WlBuffer);
impl Dispatch<MeridianCanvasImageV1, PathBuf> for Heard {
    fn event(
        _: &mut Self,
        _: &MeridianCanvasImageV1,
        event: meridian_canvas_image_v1::Event,
        path: &PathBuf,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let meridian_canvas_image_v1::Event::Failed { reason } = event {
            tracing::warn!("the compositor cannot draw {}: {reason}", path.display());
        }
    }
}
