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
    time::{Duration, Instant},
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

#[repr(C)]
struct Deadline {
    deadline_ns: u64,
    pad: u64,
}

const SET_DEADLINE: ioctl::Opcode = opcode::write::<Deadline>(b'>', 5);

/// Tells the drivers behind `sync_file`'s fences it is wanted signaled by
/// `at`: one that raises its GPU's clock for work running late does so for
/// this work too.
///
/// # Errors
/// When the kernel has no such ioctl (before 6.6) or the descriptor is no
/// sync file.
pub fn set_deadline(sync_file: BorrowedFd<'_>, at: Instant) -> io::Result<()> {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let now = Duration::new(
        u64::try_from(now.tv_sec).unwrap_or_default(),
        u32::try_from(now.tv_nsec).unwrap_or_default(),
    );
    let at = match at.checked_duration_since(Instant::now()) {
        Some(ahead) => now + ahead,
        None => now.saturating_sub(Instant::now().saturating_duration_since(at)),
    };
    let deadline = Deadline {
        deadline_ns: u64::try_from(at.as_nanos()).unwrap_or(u64::MAX),
        pad: 0,
    };
    // SAFETY: SYNC_IOC_SET_DEADLINE is _IOW('>', 5) over this structure,
    // which the kernel only reads.
    unsafe { ioctl::ioctl(sync_file, Setter::<SET_DEADLINE, Deadline>::new(deadline)) }?;
    Ok(())
}

#[repr(C)]
struct FenceInfo {
    obj_name: [u8; 32],
    driver_name: [u8; 32],
    status: i32,
    flags: u32,
    timestamp_ns: u64,
}

#[repr(C)]
struct FileInfo {
    name: [u8; 32],
    status: i32,
    flags: u32,
    num_fences: u32,
    pad: u32,
    sync_fence_info: u64,
}

const FILE_INFO: ioctl::Opcode = opcode::read_write::<FileInfo>(b'>', 4);

/// When `sync_file` signaled, on the monotonic clock: when the last of its
/// fences did. None while one has not, or when the kernel does not say.
pub fn signalled_at(sync_file: BorrowedFd<'_>) -> Option<Instant> {
    let empty = FenceInfo {
        obj_name: [0; 32],
        driver_name: [0; 32],
        status: 0,
        flags: 0,
        timestamp_ns: 0,
    };
    let mut info = FileInfo {
        name: [0; 32],
        status: 0,
        flags: 0,
        num_fences: 0,
        pad: 0,
        sync_fence_info: 0,
    };
    // SAFETY: SYNC_IOC_FILE_INFO is _IOWR('>', 4) over this structure; with
    // no fences asked for the kernel writes only their count.
    unsafe { ioctl::ioctl(sync_file, Updater::<FILE_INFO, FileInfo>::new(&mut info)) }.ok()?;
    if info.status != 1 {
        return None;
    }
    let mut fences: Vec<FenceInfo> = (0..info.num_fences)
        .map(|_| FenceInfo { ..empty })
        .collect();
    info.sync_fence_info = fences.as_mut_ptr() as u64;
    // SAFETY: the kernel writes `num_fences` entries into `fences`, which
    // holds that many and outlives the call.
    unsafe { ioctl::ioctl(sync_file, Updater::<FILE_INFO, FileInfo>::new(&mut info)) }.ok()?;
    let last = fences.iter().map(|fence| fence.timestamp_ns).max()?;
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let now = u64::try_from(now.tv_sec).ok()? * 1_000_000_000 + u64::try_from(now.tv_nsec).ok()?;
    Instant::now().checked_sub(Duration::from_nanos(now.saturating_sub(last)))
}

#[repr(C)]
struct MergeData {
    name: [u8; 32],
    fd2: i32,
    fence: i32,
    flags: u32,
    pad: u32,
}

const MERGE: ioctl::Opcode = opcode::read_write::<MergeData>(b'>', 3);

/// A sync file that signals once both `a` and `b` have signaled.
///
/// # Errors
/// When either descriptor is not a sync file or the kernel refuses the merge.
pub fn merge_sync_files(a: BorrowedFd<'_>, b: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    let mut name = [0u8; 32];
    name[..8].copy_from_slice(b"meridian");
    let mut data = MergeData {
        name,
        fd2: b.as_raw_fd(),
        fence: -1,
        flags: 0,
        pad: 0,
    };
    // SAFETY: SYNC_IOC_MERGE is _IOWR('>', 3) over this structure: the kernel
    // reads the name, second descriptor and flags, and writes the merged fd.
    unsafe { ioctl::ioctl(a, Updater::<MERGE, MergeData>::new(&mut data)) }?;
    // SAFETY: on success the kernel created this descriptor for the caller.
    Ok(unsafe { OwnedFd::from_raw_fd(data.fence) })
}
