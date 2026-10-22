//! The virtual terminals the login screen and the sessions are on.

#![expect(unsafe_code, reason = "the virtual terminals are driven by ioctls")]

use std::{
    fs::{File, OpenOptions},
    io,
    net::Shutdown,
    os::{
        fd::AsRawFd,
        unix::{fs::OpenOptionsExt, net::UnixStream},
    },
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

// linux/kd.h and linux/vt.h.
const KDGETMODE: libc::c_ulong = 0x4B3B;
const KD_GRAPHICS: libc::c_int = 1;
const VT_OPENQRY: libc::c_ulong = 0x5600;
const VT_GETSTATE: libc::c_ulong = 0x5603;
const VT_ACTIVATE: libc::c_ulong = 0x5606;
const VT_WAITACTIVE: libc::c_ulong = 0x5607;

/// How long a compositor has to take its terminal before it is shown
/// anyway.
const TAKING: Duration = Duration::from_secs(10);
/// How long the login screen's watch waits on the console at a time, and so
/// how long it may outlive the stream it watches.
const WATCHING: Duration = Duration::from_secs(1);

fn open(vt: u32) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(format!("/dev/tty{vt}"))
}

/// Whether a compositor has taken `vt`, which logind puts in graphics mode
/// for it, so the console will not draw there.
fn taken(vt: u32) -> bool {
    let Ok(terminal) = open(vt) else {
        return false;
    };
    let mut mode: libc::c_int = 0;
    // SAFETY: KDGETMODE writes an int.
    let result = unsafe { libc::ioctl(terminal.as_raw_fd(), KDGETMODE, &raw mut mode) };
    result == 0 && mode == KD_GRAPHICS
}

fn console() -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open("/dev/tty0")
}

/// The terminal in front.
///
/// # Errors
/// When the console cannot be asked.
pub fn active() -> io::Result<u32> {
    // struct vt_stat: the terminal in front, then two more shorts.
    let mut state = [0_u16; 3];
    // SAFETY: VT_GETSTATE writes a struct vt_stat, three unsigned shorts.
    if unsafe { libc::ioctl(console()?.as_raw_fd(), VT_GETSTATE, &raw mut state) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(u32::from(state[0]))
}

/// The first terminal no one has open, for a session of its own.
///
/// # Errors
/// When the console cannot be asked, or every terminal is taken.
pub fn free() -> io::Result<u32> {
    let console = console()?;
    let mut vt: libc::c_int = -1;
    // SAFETY: VT_OPENQRY writes an int.
    if unsafe { libc::ioctl(console.as_raw_fd(), VT_OPENQRY, &raw mut vt) } < 0 {
        return Err(io::Error::last_os_error());
    }
    u32::try_from(vt)
        .ok()
        .filter(|&vt| vt > 0)
        .ok_or_else(|| io::Error::other("every terminal is taken"))
}

/// Waits until another terminal comes to the front, or `longest` passed.
/// The kernel tells of each switch through the console's `active` file.
pub fn wait_for_switch(longest: Duration) {
    let Ok(mut active) = File::open("/sys/class/tty/tty0/active") else {
        thread::sleep(longest);
        return;
    };
    // The file has to be read once for a change after to be told.
    let _ = io::Read::read(&mut active, &mut [0; 16]);
    let mut watched = libc::pollfd {
        fd: active.as_raw_fd(),
        events: libc::POLLPRI | libc::POLLERR,
        revents: 0,
    };
    let millis = libc::c_int::try_from(longest.as_millis()).unwrap_or(libc::c_int::MAX);
    // SAFETY: one pollfd, valid for the call.
    unsafe { libc::poll(&raw mut watched, 1, millis) };
}

/// Brings `vt` to the front and waits until it is.
///
/// # Errors
/// When the terminal cannot be switched to.
pub fn activate(vt: u32) -> io::Result<()> {
    let terminal = open(vt)?;
    for request in [VT_ACTIVATE, VT_WAITACTIVE] {
        // SAFETY: both take the terminal's number as their argument.
        if unsafe { libc::ioctl(terminal.as_raw_fd(), request, libc::c_ulong::from(vt)) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Brings `vt` to the front once a compositor has taken it and it is
/// `ready`, or once `gone` says it never will be taken. What was in front
/// stays on the displays until then: switching to a terminal still in text
/// mode would show the console in between.
///
/// # Errors
/// When the terminal cannot be switched to.
pub fn hand_over(vt: u32, ready: Instant, mut gone: impl FnMut() -> bool) -> io::Result<()> {
    let deadline = Instant::now() + TAKING;
    while Instant::now() < deadline && !gone() {
        if Instant::now() >= ready && taken(vt) {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    activate(vt)
}

/// Shuts `stream` down once another terminal than `vt` is in front while
/// `starting` is false, which ends the login screen on the other end of it;
/// the flag handed back tells that it was. It watches for as long as the
/// stream is kept.
pub fn end_when_left(
    vt: u32,
    stream: &Arc<UnixStream>,
    starting: &Arc<AtomicBool>,
) -> Arc<AtomicBool> {
    watch_leaving(vt, stream, starting, active, || wait_for_switch(WATCHING))
}

fn watch_leaving(
    vt: u32,
    stream: &Arc<UnixStream>,
    starting: &Arc<AtomicBool>,
    active: impl Fn() -> io::Result<u32> + Send + 'static,
    wait: impl Fn() + Send + 'static,
) -> Arc<AtomicBool> {
    let left = Arc::new(AtomicBool::new(false));
    let (stream, starting, told) = (
        Arc::downgrade(stream),
        Arc::clone(starting),
        Arc::clone(&left),
    );
    thread::spawn(move || {
        loop {
            wait();
            let Some(stream) = stream.upgrade() else {
                return;
            };
            if !starting.load(Ordering::Acquire) && active().is_ok_and(|active| active != vt) {
                told.store(true, Ordering::Release);
                let _ = stream.shutdown(Shutdown::Both);
                return;
            }
        }
    });
    left
}

#[cfg(test)]
mod tests {
    use std::{io::Read, sync::atomic::AtomicU32};

    use super::*;

    fn login_screen() -> (Arc<UnixStream>, UnixStream) {
        let (kept, other) = UnixStream::pair().unwrap();
        (Arc::new(kept), other)
    }

    fn ended(mut other: &UnixStream) -> bool {
        other
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        matches!(other.read(&mut [0; 1]), Ok(0))
    }

    #[test]
    fn the_login_screen_ends_once_another_terminal_is_in_front() {
        let (kept, other) = login_screen();
        let front = Arc::new(AtomicU32::new(1));
        let read = Arc::clone(&front);
        let starting = Arc::new(AtomicBool::new(false));
        let left = watch_leaving(
            1,
            &kept,
            &starting,
            move || Ok(read.load(Ordering::Acquire)),
            || thread::sleep(Duration::from_millis(10)),
        );
        thread::sleep(Duration::from_millis(100));
        assert!(!left.load(Ordering::Acquire), "ended in front");
        front.store(2, Ordering::Release);
        assert!(ended(&other));
        assert!(left.load(Ordering::Acquire));
    }

    #[test]
    fn a_session_it_started_coming_to_the_front_does_not_end_it() {
        let (kept, other) = login_screen();
        let starting = Arc::new(AtomicBool::new(true));
        let left = watch_leaving(
            1,
            &kept,
            &starting,
            || Ok(2),
            || thread::sleep(Duration::from_millis(10)),
        );
        thread::sleep(Duration::from_millis(100));
        assert!(!left.load(Ordering::Acquire));
        other.set_nonblocking(true).unwrap();
        assert_eq!(
            (&other).read(&mut [0; 1]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock,
            "the stream was shut"
        );
        // Started no session after all, the login screen goes as it is left.
        starting.store(false, Ordering::Release);
        other.set_nonblocking(false).unwrap();
        assert!(ended(&other));
    }
}
