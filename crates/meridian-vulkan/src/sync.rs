//! A dmabuf's implicit fences, as sync files: what the GPU waits for before
//! reading or writing a buffer shared with a process that does not hand
//! fences over itself, and what it leaves behind for such a process.

#![expect(
    unsafe_code,
    reason = "the dma-buf sync file ioctls take raw structures"
)]

use std::{
    io,
    os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd},
};

use rustix::ioctl::{self, Setter, Updater, opcode};

const DMA_BUF_SYNC_READ: u32 = 1 << 0;
const DMA_BUF_SYNC_WRITE: u32 = 1 << 1;

#[repr(C)]
struct SyncFile {
    flags: u32,
    fd: i32,
}

const EXPORT: ioctl::Opcode = opcode::read_write::<SyncFile>(b'b', 2);
const IMPORT: ioctl::Opcode = opcode::write::<SyncFile>(b'b', 3);

/// What the buffer is used for, which decides the fences that matter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Reading waits for the writers before it.
    Read,
    /// Writing waits for readers and writers alike.
    Write,
}

impl Access {
    fn flags(self) -> u32 {
        match self {
            Self::Read => DMA_BUF_SYNC_READ,
            Self::Write => DMA_BUF_SYNC_WRITE,
        }
    }
}

/// A sync file that signals once `dmabuf` may be used for `access`.
///
/// # Errors
/// When the kernel has no such ioctl (before 6.0) or the descriptor is no
/// dmabuf.
pub fn export_sync_file(dmabuf: BorrowedFd<'_>, access: Access) -> io::Result<OwnedFd> {
    let mut export = SyncFile {
        flags: access.flags(),
        fd: -1,
    };
    // SAFETY: DMA_BUF_IOCTL_EXPORT_SYNC_FILE is _IOWR('b', 2) over this
    // structure: the kernel reads the flags and writes the descriptor.
    unsafe { ioctl::ioctl(dmabuf, Updater::<EXPORT, SyncFile>::new(&mut export)) }?;
    // SAFETY: on success the kernel made this descriptor for the caller,
    // and nothing else owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(export.fd) })
}

/// Adds the fence of `sync_file` to `dmabuf` as one of its `access`: those
/// who use the buffer implicitly synchronized wait for it.
///
/// # Errors
/// When the kernel has no such ioctl or either descriptor is not one.
pub fn import_sync_file(
    dmabuf: BorrowedFd<'_>,
    sync_file: BorrowedFd<'_>,
    access: Access,
) -> io::Result<()> {
    let import = SyncFile {
        flags: access.flags(),
        fd: sync_file.as_raw_fd(),
    };
    // SAFETY: DMA_BUF_IOCTL_IMPORT_SYNC_FILE is _IOW('b', 3) over this
    // structure, which the kernel only reads; the descriptor in it lives
    // through the call.
    unsafe { ioctl::ioctl(dmabuf, Setter::<IMPORT, SyncFile>::new(import)) }?;
    Ok(())
}
