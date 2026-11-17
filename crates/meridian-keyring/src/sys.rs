//! What needs unsafe code: memory for secrets in the clear, on pages of
//! their own kept out of swap and core dumps and wiped before they go
//! back, and the socket systemd passes.

#![expect(
    unsafe_code,
    reason = "mapping pages and taking a passed descriptor are unsafe in rustix and std"
)]

use std::{fmt, path::PathBuf, ptr, ptr::NonNull, slice};

use rustix::{
    mm::{self, MapFlags, ProtFlags},
    process::{self, DumpableBehavior, Resource, Rlimit},
};
use zeroize::Zeroize;

/// Bytes on locked pages. Their length is fixed when made; the pages are
/// wiped and unmapped when it goes.
pub struct Locked {
    pages: NonNull<u8>,
    mapped: usize,
    len: usize,
}

// SAFETY: the pages are this value's alone, like a Box's allocation.
unsafe impl Send for Locked {}
// SAFETY: shared references only read.
unsafe impl Sync for Locked {}

#[cfg(not(miri))]
static UNLOCKABLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Locked {
    /// `len` zero bytes.
    pub fn new(len: usize) -> Self {
        let page = rustix::param::page_size();
        let mapped = len.max(1).div_ceil(page) * page;
        // SAFETY: a fresh private mapping, overlapping nothing.
        let pages = unsafe {
            mm::mmap_anonymous(
                ptr::null_mut(),
                mapped,
                ProtFlags::READ | ProtFlags::WRITE,
                MapFlags::PRIVATE,
            )
        }
        .unwrap_or_else(|error| panic!("cannot map {mapped} bytes for a secret: {error}"));
        // Miri, which the parsers are tested under, cannot lock pages.
        #[cfg(not(miri))]
        {
            // SAFETY: the mapping just made, whole.
            if let Err(error) = unsafe { mm::mlock(pages, mapped) }
                && !UNLOCKABLE.swap(true, std::sync::atomic::Ordering::Relaxed)
            {
                tracing::warn!("secrets can be swapped out: mlock failed: {error}");
            }
            // SAFETY: as above. Advice only; a kernel without it dumps the pages.
            let _ = unsafe { mm::madvise(pages, mapped, mm::Advice::LinuxDontDump) };
        }
        Self {
            pages: NonNull::new(pages.cast()).expect("mmap does not return null"),
            mapped,
            len,
        }
    }

    pub fn from_slice(bytes: &[u8]) -> Self {
        let mut locked = Self::new(bytes.len());
        locked.copy_from_slice(bytes);
        locked
    }

    /// Shortens it to `len`, wiping what is cut off.
    pub fn truncate(&mut self, len: usize) {
        if len < self.len {
            self[len..].zeroize();
            self.len = len;
        }
    }
}

impl std::ops::Deref for Locked {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SAFETY: `len` bytes of the mapping, initialized as mmap zeroes it.
        unsafe { slice::from_raw_parts(self.pages.as_ptr(), self.len) }
    }
}

impl std::ops::DerefMut for Locked {
    fn deref_mut(&mut self) -> &mut [u8] {
        // SAFETY: as in deref, and borrowed mutably through self.
        unsafe { slice::from_raw_parts_mut(self.pages.as_ptr(), self.len) }
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        // SAFETY: the whole mapping, which only this value refers to.
        unsafe {
            slice::from_raw_parts_mut(self.pages.as_ptr(), self.mapped).zeroize();
            #[cfg(not(miri))]
            let _ = mm::munlock(self.pages.as_ptr().cast(), self.mapped);
            let _ = mm::munmap(self.pages.as_ptr().cast(), self.mapped);
        }
    }
}

impl fmt::Debug for Locked {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Locked({} bytes)", self.len)
    }
}

/// Keeps the process from being dumped or traced by the user's other
/// processes, which could read its secrets out.
pub fn harden() {
    if let Err(error) = process::set_dumpable_behavior(DumpableBehavior::NotDumpable) {
        tracing::warn!("the process can be traced and dumped: {error}");
    }
    let none = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    if let Err(error) = process::setrlimit(Resource::Core, none) {
        tracing::warn!("the process can leave a core dump: {error}");
    }
}

/// The sockets systemd passed, as `sd_listen_fds(3)` describes, by the
/// names their units give them; each closed on exec, so that what the
/// daemon runs does not hold them.
pub fn passed_sockets() -> Vec<(String, std::os::fd::OwnedFd)> {
    const FIRST: std::os::fd::RawFd = 3;
    let pid: Option<u32> = std::env::var("LISTEN_PID")
        .ok()
        .and_then(|pid| pid.parse().ok());
    let count: Option<i32> = std::env::var("LISTEN_FDS")
        .ok()
        .and_then(|count| count.parse().ok());
    let (Some(pid), Some(count)) = (pid, count) else {
        return Vec::new();
    };
    if pid != std::process::id() || !(1..=16).contains(&count) {
        return Vec::new();
    }
    let names = std::env::var("LISTEN_FDNAMES").unwrap_or_default();
    let mut names = names.split(':');
    (FIRST..FIRST + count)
        .map(|fd| {
            // SAFETY: systemd passed these to this process for it to own,
            // and nothing else in it took them: this runs once, at start.
            let fd: std::os::fd::OwnedFd = unsafe { std::os::fd::FromRawFd::from_raw_fd(fd) };
            let _ = rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC);
            (names.next().unwrap_or_default().to_owned(), fd)
        })
        .collect()
}

/// `$XDG_DATA_HOME`, or `~/.local/share` where it is not set.
pub fn data_home() -> PathBuf {
    xdg_folder("XDG_DATA_HOME", ".local/share")
}

/// `$XDG_RUNTIME_DIR`, or the cache folder where it is not set.
pub fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|folder| folder.is_absolute())
        .unwrap_or_else(|| xdg_folder("XDG_CACHE_HOME", ".cache"))
}

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

fn xdg_folder(variable: &str, under_home: &str) -> PathBuf {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|folder| folder.is_absolute())
        .unwrap_or_else(|| home().join(under_home))
}

#[cfg(test)]
mod tests {
    use super::Locked;

    #[test]
    fn truncating_keeps_the_start() {
        let mut locked = Locked::from_slice(b"secret!");
        locked.truncate(6);
        assert_eq!(&*locked, b"secret");
        locked.truncate(9);
        assert_eq!(&*locked, b"secret");
    }

    #[test]
    fn an_empty_one_is_mapped_all_the_same() {
        assert!(Locked::new(0).is_empty());
    }
}
