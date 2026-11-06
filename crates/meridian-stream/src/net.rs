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

use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket},
    os::fd::AsRawFd,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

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

/// Sends `datagram` to `to` marked as what it `carries`, whatever the socket is
/// marked as.
///
/// # Errors
/// As sending on the socket fails.
pub fn send_to(
    socket: &UdpSocket,
    to: SocketAddr,
    datagram: &[u8],
    carries: Carries,
) -> io::Result<usize> {
    // The class is the IPv4 header's; the socket only speaks IPv4.
    let SocketAddr::V4(to) = to else {
        return socket.send_to(datagram, to);
    };
    let address = libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: to.port().to_be(),
        sin_addr: libc::in_addr {
            s_addr: u32::from(*to.ip()).to_be(),
        },
        sin_zero: [0; 8],
    };
    let mut vector = libc::iovec {
        iov_base: datagram.as_ptr().cast_mut().cast(),
        iov_len: datagram.len(),
    };
    let class = carries.class();
    // Aligned for a control message's header, with room for its int.
    let mut control = [0_u64; 4];
    // SAFETY: all-zero is a valid msghdr.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_name = (&raw const address).cast_mut().cast();
    message.msg_namelen = size_of::<libc::sockaddr_in>() as libc::socklen_t;
    message.msg_iov = &raw mut vector;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    // SAFETY: CMSG_SPACE only works out a length.
    message.msg_controllen = unsafe { libc::CMSG_SPACE(size_of::<libc::c_int>() as u32) } as _;
    // SAFETY: the control buffer holds one message of an int, as set above;
    // the int is copied in as bytes, the data needing no alignment.
    unsafe {
        let header = libc::CMSG_FIRSTHDR(&raw const message);
        (*header).cmsg_level = libc::IPPROTO_IP;
        (*header).cmsg_type = libc::IP_TOS;
        (*header).cmsg_len = libc::CMSG_LEN(size_of::<libc::c_int>() as u32) as _;
        std::ptr::copy_nonoverlapping(
            (&raw const class).cast::<u8>(),
            libc::CMSG_DATA(header),
            size_of::<libc::c_int>(),
        );
    }
    // SAFETY: every pointer in the message is to memory that lives through the
    // call, with its length beside it.
    let sent = unsafe { libc::sendmsg(socket.as_raw_fd(), &raw const message, 0) };
    usize::try_from(sent).map_err(|_| io::Error::last_os_error())
}

/// Has the kernel stamp each datagram `socket` takes in with when it came, for
/// [`receive`].
pub fn stamp_arrivals(socket: &UdpSocket) {
    let on: libc::c_int = 1;
    // SAFETY: the socket is open and the value lives through the call.
    let result = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_TIMESTAMPNS,
            (&raw const on).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if result != 0 {
        tracing::debug!("datagrams come unstamped: {}", io::Error::last_os_error());
    }
}

/// Reads a datagram into `buffer`: its length, who sent it, and when it came.
/// That is when the kernel took it in, where it stamps them: a thread reading
/// late does not move it, and only the network's own queueing shows.
///
/// # Errors
/// As reading from the socket fails.
pub fn receive(socket: &UdpSocket, buffer: &mut [u8]) -> io::Result<(usize, SocketAddr, Instant)> {
    // SAFETY: all-zero is a valid value of these plain C structures.
    let mut address: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let mut vector = libc::iovec {
        iov_base: buffer.as_mut_ptr().cast(),
        iov_len: buffer.len(),
    };
    // Aligned for the control messages' headers, with room for a timestamp's.
    let mut control = [0_u64; 8];
    // SAFETY: as above.
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_name = (&raw mut address).cast();
    message.msg_namelen = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
    message.msg_iov = &raw mut vector;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = size_of_val(&control) as _;
    // SAFETY: every pointer in the message is to memory that lives through the
    // call, with its length beside it.
    let read = unsafe { libc::recvmsg(socket.as_raw_fd(), &raw mut message, 0) };
    let now = Instant::now();
    let read = usize::try_from(read).map_err(|_| io::Error::last_os_error())?;
    let mut came = now;
    // SAFETY: the control messages are walked within what recvmsg filled.
    let mut header = unsafe { libc::CMSG_FIRSTHDR(&raw const message) };
    while !header.is_null() {
        // SAFETY: a header CMSG_FIRSTHDR or CMSG_NXTHDR gave is within the
        // control buffer.
        let (level, kind) = unsafe { ((*header).cmsg_level, (*header).cmsg_type) };
        if level == libc::SOL_SOCKET && kind == libc::SCM_TIMESTAMPNS {
            // SAFETY: as above.
            let mut stamp: libc::timespec = unsafe { std::mem::zeroed() };
            // SAFETY: a timestamp's data is a timespec, copied out as bytes
            // as it may sit unaligned.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    libc::CMSG_DATA(header),
                    (&raw mut stamp).cast::<u8>(),
                    size_of::<libc::timespec>(),
                );
            }
            let stamped = Duration::new(
                u64::try_from(stamp.tv_sec).unwrap_or(0),
                u32::try_from(stamp.tv_nsec).unwrap_or(0),
            );
            // The stamp is on the wall clock: how long ago it was is taken
            // from it now, and from the monotonic clock. Set back meanwhile,
            // the wall clock gives none.
            let wall = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            came = now.checked_sub(wall.saturating_sub(stamped)).unwrap_or(now);
        }
        // SAFETY: as above.
        header = unsafe { libc::CMSG_NXTHDR(&raw const message, header) };
    }
    Ok((read, address_of(&address)?, came))
}

fn address_of(address: &libc::sockaddr_storage) -> io::Result<SocketAddr> {
    match libc::c_int::from(address.ss_family) {
        libc::AF_INET => {
            // SAFETY: the family says which structure the storage holds.
            let address = unsafe { &*(&raw const *address).cast::<libc::sockaddr_in>() };
            Ok(SocketAddr::from((
                Ipv4Addr::from(u32::from_be(address.sin_addr.s_addr)),
                u16::from_be(address.sin_port),
            )))
        }
        libc::AF_INET6 => {
            // SAFETY: as above.
            let address = unsafe { &*(&raw const *address).cast::<libc::sockaddr_in6>() };
            Ok(SocketAddr::V6(SocketAddrV6::new(
                Ipv6Addr::from(address.sin6_addr.s6_addr),
                u16::from_be(address.sin6_port),
                address.sin6_flowinfo,
                address.sin6_scope_id,
            )))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "a datagram from no address",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_datagram_read_late_tells_when_it_came() {
        let reading = UdpSocket::bind("127.0.0.1:0").unwrap();
        stamp_arrivals(&reading);
        let sending = UdpSocket::bind("127.0.0.1:0").unwrap();
        sending
            .send_to(b"shard", reading.local_addr().unwrap())
            .unwrap();
        let sent = Instant::now();
        std::thread::sleep(Duration::from_millis(50));
        let mut buffer = [0; 64];
        let (read, from, came) = receive(&reading, &mut buffer).unwrap();
        assert_eq!(
            (&buffer[..read], from),
            (&b"shard"[..], sending.local_addr().unwrap())
        );
        let late = came.duration_since(sent.checked_sub(Duration::from_millis(5)).unwrap());
        assert!(
            late < Duration::from_millis(20),
            "came {late:?} after it was sent"
        );
    }

    #[test]
    fn a_datagram_goes_marked_as_what_it_carries() {
        let reading = UdpSocket::bind("127.0.0.1:0").unwrap();
        let on: libc::c_int = 1;
        // SAFETY: the socket is open and the value lives through the call.
        let result = unsafe {
            libc::setsockopt(
                reading.as_raw_fd(),
                libc::IPPROTO_IP,
                libc::IP_RECVTOS,
                (&raw const on).cast(),
                size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        assert_eq!(result, 0);
        let sending = UdpSocket::bind("127.0.0.1:0").unwrap();
        tune(&sending, Carries::Pictures);
        let to = reading.local_addr().unwrap();
        for carries in [Carries::Urgent, Carries::Pictures] {
            send_to(&sending, to, b"pong", carries).unwrap();
            let mut buffer = [0_u8; 16];
            let mut vector = libc::iovec {
                iov_base: buffer.as_mut_ptr().cast(),
                iov_len: buffer.len(),
            };
            let mut control = [0_u64; 8];
            // SAFETY: as in `receive`.
            let class = unsafe {
                let mut message: libc::msghdr = std::mem::zeroed();
                message.msg_iov = &raw mut vector;
                message.msg_iovlen = 1;
                message.msg_control = control.as_mut_ptr().cast();
                message.msg_controllen = size_of_val(&control) as _;
                assert!(libc::recvmsg(reading.as_raw_fd(), &raw mut message, 0) > 0);
                let header = libc::CMSG_FIRSTHDR(&raw const message);
                assert!(!header.is_null());
                assert_eq!((*header).cmsg_type, libc::IP_TOS);
                *libc::CMSG_DATA(header)
            };
            assert_eq!(libc::c_int::from(class), carries.class());
        }
    }
}
