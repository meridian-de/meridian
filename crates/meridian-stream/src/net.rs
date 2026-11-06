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

/// The most a datagram carries: below what any home network carries.
pub const DATAGRAM: usize = 1400;
/// The least, where the way to the other machine carries less: what any
/// tunnel that carries the internet's least, IPv6's 1280, still takes.
pub const LEAST_DATAGRAM: usize = 1200;

/// What a socket carries, for the class its datagrams are marked with: a
/// Wi-Fi network queues each class apart, the urgent ahead of the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carries {
    /// Pictures, and what goes with them: AF41, the video queue.
    Pictures,
    /// Only small datagrams that cannot wait, input and what is said of
    /// pictures that came: EF, the voice queue where the mapping of RFC 8325
    /// is used and the video queue where the class's first bits are.
    Urgent,
}

impl Carries {
    fn class(self) -> libc::c_int {
        match self {
            Self::Pictures => 34 << 2,
            Self::Urgent => 46 << 2,
        }
    }
}

const SOCKET_BUFFER: libc::c_int = 8 << 20;

/// How long a datagram to `peer` can be and go whole: within what the route
/// there carries, as a tunnel carries less than the network under it.
pub fn datagram_to(peer: std::net::SocketAddr) -> usize {
    let carried = || -> io::Result<usize> {
        let probe = UdpSocket::bind(if peer.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        })?;
        // Connecting sends nothing; it only finds the route.
        probe.connect(peer)?;
        let (level, name, headers) = if peer.is_ipv4() {
            (libc::IPPROTO_IP, libc::IP_MTU, 20 + 8)
        } else {
            (libc::IPPROTO_IPV6, libc::IPV6_MTU, 40 + 8)
        };
        let mut mtu: libc::c_int = 0;
        let mut length = size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: the socket is open and both out values live through the call.
        let result = unsafe {
            libc::getsockopt(
                probe.as_raw_fd(),
                level,
                name,
                (&raw mut mtu).cast(),
                &raw mut length,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(usize::try_from(mtu).unwrap_or(0).saturating_sub(headers))
    };
    match carried() {
        Ok(carried) => carried.clamp(LEAST_DATAGRAM, DATAGRAM),
        Err(error) => {
            tracing::debug!("the route to {peer} carries what it may: {error}");
            DATAGRAM
        }
    }
}

/// Sets what a socket is given by the network and the kernel, for what it
/// `carries`. Each is only asked for: the kernel may hold it to less.
pub fn tune(socket: &UdpSocket, carries: Carries) {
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
    set(
        libc::IPPROTO_IP,
        libc::IP_TOS,
        carries.class(),
        "the IP class",
    );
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
