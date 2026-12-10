//! `wl_shm`: buffers in memory a client shares as a file. The file is read and
//! written with system calls, never mapped: a client that shrinks it under
//! its buffers yields a short read without risking SIGBUS in the compositor
//! as touching a mapping past the end of its file would.

use std::{
    io::{self, IoSlice, IoSliceMut},
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::{
        Arc, LazyLock,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Sender},
    },
};

use meridian_vulkan::{Pixels, Row, VulkanError};
use tracing::warn;
use wayland_server::{
    Client, DataInit, DisplayHandle, New, Resource, WEnum,
    protocol::{
        wl_buffer::{self, WlBuffer},
        wl_shm::{self, WlShm},
        wl_shm_pool::{self, WlShmPool},
    },
};

pub use self::ahead::{Ahead, Read, ReadAhead, Reader, take_read_ahead};
use crate::{
    buffers::Refused,
    dispatch::{Binds, Requests},
    geometry::{Buffer, Size},
    state::State,
};

mod ahead;

const VERSION: u32 = 2;

const ROWS_PER_CALL: usize = 1024;

/// Offers buffers in memory of the formats `fourccs` names that Meridian
/// draws.
pub fn create_global(display: &DisplayHandle, fourccs: &[u32]) {
    let formats = fourccs
        .iter()
        .filter_map(|&fourcc| {
            let pixel = meridian_vulkan::format_of(fourcc)?.bytes_per_pixel();
            Some(Offered {
                format: format_of(fourcc)?,
                fourcc,
                pixel,
            })
        })
        .collect();
    display.create_global::<State, WlShm, _>(VERSION, Shm(Arc::new(formats)));
}

fn format_of(fourcc: u32) -> Option<wl_shm::Format> {
    const ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
    const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
    match fourcc {
        ARGB8888 => Some(wl_shm::Format::Argb8888),
        XRGB8888 => Some(wl_shm::Format::Xrgb8888),
        other => wl_shm::Format::try_from(other).ok(),
    }
}

#[derive(Debug, Clone, Copy)]
struct Offered {
    format: wl_shm::Format,
    fourcc: u32,
    pixel: usize,
}

static CLOSING: LazyLock<Option<Sender<OwnedFd>>> = LazyLock::new(|| {
    let (closing, files) = mpsc::channel::<OwnedFd>();
    std::thread::Builder::new()
        .name("closing shm".to_owned())
        .spawn(move || files.into_iter().for_each(drop))
        .inspect_err(|error| warn!("pools' files are closed on the loop: {error}"))
        .ok()
        .map(|_| closing)
});

#[derive(Debug)]
struct Pool {
    file: Option<OwnedFd>,
    size: AtomicUsize,
}

impl Pool {
    fn file(&self) -> BorrowedFd<'_> {
        self.file
            .as_ref()
            .expect("a pool's file goes only with the pool")
            .as_fd()
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        if let (Some(file), Some(closing)) = (self.file.take(), CLOSING.as_ref()) {
            let _ = closing.send(file);
        }
    }
}

/// A buffer in memory: where in its pool's file it lies, and its pixels.
#[derive(Debug)]
pub struct ShmBuffer {
    pool: Arc<Pool>,
    offset: usize,
    width: u32,
    height: u32,
    stride: usize,
    fourcc: u32,
}

/// The buffer in memory `buffer` is, if it is one.
pub fn buffer_of(buffer: &WlBuffer) -> Option<&ShmBuffer> {
    buffer.data::<ShmBuffer>()
}

impl ShmBuffer {
    pub fn size(&self) -> Size<i32, Buffer> {
        Size::from((self.width.cast_signed(), self.height.cast_signed()))
    }

    pub fn fourcc(&self) -> u32 {
        self.fourcc
    }

    /// The bytes from the start of one row to the next.
    pub fn stride(&self) -> usize {
        self.stride
    }

    /// Its pixels, rows `stride` bytes apart, as read from the file, on
    /// any thread.
    pub fn pixels(&self) -> Reading {
        Reading {
            pool: Arc::clone(&self.pool),
            offset: self.offset,
        }
    }

    /// Writes `rows`, each at the start of the row it is numbered.
    pub fn write<'a>(&self, rows: impl Iterator<Item = (usize, &'a [u8])>) -> io::Result<()> {
        let within =
            |line: usize, row: &[u8]| line < self.height as usize && row.len() <= self.stride;
        let mut rows = rows.peekable();
        while let Some((line, row)) = rows.next() {
            if !within(line, row) {
                return Err(io::Error::other("a row past the buffer"));
            }
            let at = self.offset + line * self.stride;
            let mut end = at + row.len();
            let mut slices = vec![IoSlice::new(row)];
            // Rows one after the other in the file are written in one call.
            while slices.len() < ROWS_PER_CALL
                && let Some((_, row)) = rows.next_if(|&(line, row)| {
                    within(line, row) && self.offset + line * self.stride == end
                })
            {
                end += row.len();
                slices.push(IoSlice::new(row));
            }
            write_all(self.pool.file(), &mut slices, at as u64)?;
        }
        Ok(())
    }
}

/// Ends the client of a buffer whose file cannot be read: the file was made
/// smaller than its pool, or was never one to read.
pub fn refuse(buffer: &WlBuffer, error: &VulkanError) {
    buffer.post_error(
        wl_shm::Error::InvalidFd,
        format!("the buffer cannot be read: {error}"),
    );
}

/// A buffer's pixels: its pool, and where in the pool's file it starts.
pub struct Reading {
    pool: Arc<Pool>,
    offset: usize,
}

impl Pixels for Reading {
    fn read(&mut self, rows: &mut [Row<'_>]) -> Result<(), VulkanError> {
        rows.sort_unstable_by_key(|row| row.offset);
        let file = self.pool.file();
        let mut rows = rows.iter_mut().peekable();
        while let Some(first) = rows.next() {
            let at = self.offset + first.offset;
            let mut end = first.offset + first.bytes.len();
            let mut slices = vec![IoSliceMut::new(first.bytes)];
            // Rows one after the other in the file are read in one call.
            while slices.len() < ROWS_PER_CALL
                && let Some(row) = rows.next_if(|row| row.offset == end)
            {
                end += row.bytes.len();
                slices.push(IoSliceMut::new(row.bytes));
            }
            read_all(file, &mut slices, at as u64).map_err(VulkanError::Unreadable)?;
        }
        Ok(())
    }
}

fn read_all(
    file: BorrowedFd<'_>,
    mut slices: &mut [IoSliceMut<'_>],
    mut at: u64,
) -> io::Result<()> {
    while !slices.is_empty() {
        let read = rustix::io::preadv(file, slices, at)?;
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        IoSliceMut::advance_slices(&mut slices, read);
        at += read as u64;
    }
    Ok(())
}

fn write_all(file: BorrowedFd<'_>, mut slices: &mut [IoSlice<'_>], mut at: u64) -> io::Result<()> {
    while !slices.is_empty() {
        let written = rustix::io::pwritev(file, slices, at)?;
        if written == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        IoSlice::advance_slices(&mut slices, written);
        at += written as u64;
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct Shm(Arc<Vec<Offered>>);

impl Binds<WlShm> for Shm {
    fn bind(
        &self,
        _state: &mut State,
        _display: &DisplayHandle,
        _client: &Client,
        resource: New<WlShm>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let shm = data_init.init(resource, self.clone());
        for offered in self.0.iter() {
            shm.format(offered.format);
        }
    }

    fn can_view(&self, _client: &Client) -> bool {
        true
    }
}

impl Requests<WlShm> for Shm {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WlShm,
        request: wl_shm::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let wl_shm::Request::CreatePool { id, fd, size } = request else {
            return;
        };
        // A file that cannot be read fails even to read nothing.
        let readable = rustix::io::pread(&fd, &mut [0_u8; 0], 0);
        let pool = Arc::new(Pool {
            file: Some(fd),
            size: AtomicUsize::new(usize::try_from(size).unwrap_or(0)),
        });
        data_init.init(
            id,
            Pooled {
                pool,
                formats: Arc::clone(&self.0),
            },
        );
        if size <= 0 {
            resource.post_error(
                wl_shm::Error::InvalidStride,
                format!("a pool of {size} bytes"),
            );
        } else if let Err(error) = readable {
            resource.post_error(
                wl_shm::Error::InvalidFd,
                format!("the pool's file cannot be read: {error}"),
            );
        }
    }
}

#[derive(Debug)]
struct Pooled {
    pool: Arc<Pool>,
    formats: Arc<Vec<Offered>>,
}

impl Pooled {
    fn buffer(
        &self,
        offset: i32,
        (width, height): (i32, i32),
        stride: i32,
        format: WEnum<wl_shm::Format>,
    ) -> Result<ShmBuffer, (wl_shm::Error, String)> {
        let offered = match format {
            WEnum::Value(format) => self
                .formats
                .iter()
                .find(|offered| offered.format == format)
                .copied(),
            WEnum::Unknown(_) => None,
        };
        let Some(Offered { fourcc, pixel, .. }) = offered else {
            return Err((
                wl_shm::Error::InvalidFormat,
                format!("the format {format:?} is not offered"),
            ));
        };
        let size = self.pool.size.load(Ordering::Relaxed);
        let fits = |offset: usize, width: usize, height: usize, stride: usize| {
            let row = width.checked_mul(pixel)?;
            let end = stride.checked_mul(height)?.checked_add(offset)?;
            (stride >= row && end <= size).then_some(())
        };
        match (
            usize::try_from(offset),
            usize::try_from(width),
            usize::try_from(height),
            usize::try_from(stride),
        ) {
            (Ok(at), Ok(across), Ok(down), Ok(apart))
                if across > 0 && down > 0 && fits(at, across, down, apart).is_some() =>
            {
                Ok(ShmBuffer {
                    pool: Arc::clone(&self.pool),
                    offset: at,
                    width: width.unsigned_abs(),
                    height: height.unsigned_abs(),
                    stride: apart,
                    fourcc,
                })
            }
            _ => Err((
                wl_shm::Error::InvalidStride,
                format!(
                    "a {width}x{height} buffer {stride} bytes a row at {offset} in a pool of {size} bytes"
                ),
            )),
        }
    }
}

impl Requests<WlShmPool> for Pooled {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        resource: &WlShmPool,
        request: wl_shm_pool::Request,
        _display: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            wl_shm_pool::Request::CreateBuffer {
                id,
                offset,
                width,
                height,
                stride,
                format,
            } => match self.buffer(offset, (width, height), stride, format) {
                Ok(buffer) => {
                    data_init.init(id, buffer);
                }
                Err((error, message)) => {
                    data_init.init(id, Refused);
                    resource.post_error(error, message);
                }
            },
            wl_shm_pool::Request::Resize { size } => {
                let grown = usize::try_from(size).is_ok_and(|target| {
                    let mut old = self.pool.size.load(Ordering::Relaxed);
                    loop {
                        if target < old {
                            return false;
                        }
                        match self.pool.size.compare_exchange_weak(
                            old,
                            target,
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        ) {
                            Ok(_) => return true,
                            Err(current) => old = current,
                        }
                    }
                });
                if !grown {
                    resource.post_error(
                        wl_shm::Error::InvalidFd,
                        format!("a pool made smaller, to {size} bytes"),
                    );
                }
            }
            _ => {}
        }
    }
}

impl Requests<WlBuffer> for ShmBuffer {
    fn request(
        &self,
        _state: &mut State,
        _client: &Client,
        _resource: &WlBuffer,
        _request: wl_buffer::Request,
        _display: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
    }
}
