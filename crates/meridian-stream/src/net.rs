//! Between two machines: one UDP port, every datagram but those opening a
//! session sealed. Nothing here waits for a retransmission a picture cannot
//! afford; what has to arrive is said again until it is heard.

#![expect(unsafe_code, reason = "socket options are set through libc")]

pub mod control;
pub mod identity;
pub mod input;
pub mod look;
pub mod pair;
pub mod playout;
pub mod rate;
pub mod recovery;
pub mod secure;
pub mod shards;
pub mod steer;
pub mod wire;

use std::{io, net::UdpSocket, os::fd::AsRawFd};

/// The port a PC listens on.
pub const PORT: u16 = 47_990;
/// Where a PC waits while it shows a pairing code, apart from any stream.
pub const PAIR_PORT: u16 = PORT + 1;

/// Kept below what any home network or tunnel over it carries.
pub const DATAGRAM: usize = 1400;

const DSCP_VIDEO: libc::c_int = 0x88;
const SOCKET_BUFFER: libc::c_int = 8 << 20;

/// Sets what a socket carrying pictures is given by the network and the kernel.
/// Each is only asked for: the kernel may hold it to less.
pub fn tune(socket: &UdpSocket) {
    let set = |level, name, value: libc::c_int, what: &str| {
        // SAFETY: the socket is open and the value lives through the call.
        let result = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                level,
                name,
                (&raw const value).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if result != 0 {
            tracing::debug!("cannot set {what}: {}", io::Error::last_os_error());
        }
    };
    set(libc::IPPROTO_IP, libc::IP_TOS, DSCP_VIDEO, "the IP class");
    set(
        libc::SOL_SOCKET,
        libc::SO_SNDBUF,
        SOCKET_BUFFER,
        "the send buffer",
    );
    set(
        libc::SOL_SOCKET,
        libc::SO_RCVBUF,
        SOCKET_BUFFER,
        "the receive buffer",
    );
}
