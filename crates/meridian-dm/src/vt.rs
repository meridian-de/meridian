//! The virtual terminal the login screen and the sessions are on.

use std::{
    fs::{File, OpenOptions},
    io,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
};

// linux/vt.h.
const VT_ACTIVATE: libc::c_ulong = 0x5606;
const VT_WAITACTIVE: libc::c_ulong = 0x5607;

fn open(vt: u32) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY)
        .open(format!("/dev/tty{vt}"))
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
