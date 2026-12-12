//! Whether the network reaches beyond this machine: a default route in
//! the kernel's routing table, and each change of the table as the kernel
//! tells of it. With `http`, what an address holds, fetched, and the TLS
//! settings other HTTP clients share.

#[cfg(feature = "http")]
mod http;

#[cfg(feature = "http")]
pub use http::{fetch, tls_config};

use std::{
    io,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
};

use rustix::{
    io::Errno,
    net::{AddressFamily, SocketFlags, SocketType, netlink},
};

const ROUTE_GROUPS: u32 = 0x40 | 0x400;
const ERROR: u16 = 2;
const DONE: u16 = 3;
const NEW_ROUTE: u16 = 24;
const DELETED_ROUTE: u16 = 25;
const GET_ROUTE: u16 = 26;
const DUMP: u16 = 0x1 | 0x300;
const MAIN_TABLE: u8 = 254;
const UNICAST: u8 = 1;
/// The size of `nlmsghdr`, and of the `rtmsg` after it.
const HEADER: usize = 16;
const ROUTE: usize = 12;

/// Whether there is a default route that leads somewhere. When the table
/// cannot be read, the network is taken to be there, so that nothing
/// waits on a network this cannot see.
#[must_use]
pub fn online() -> bool {
    match default_route() {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!("the routing table was not read: {error}");
            true
        }
    }
}

fn default_route() -> io::Result<bool> {
    let socket = socket()?;
    let mut request = Vec::with_capacity(HEADER + ROUTE);
    request.extend_from_slice(&u32::try_from(HEADER + ROUTE).unwrap_or(0).to_ne_bytes());
    request.extend_from_slice(&GET_ROUTE.to_ne_bytes());
    request.extend_from_slice(&DUMP.to_ne_bytes());
    // Its sequence number and port, then an rtmsg of any family.
    request.extend_from_slice(&[0; 8 + ROUTE]);
    rustix::net::send(&socket, &request, rustix::net::SendFlags::empty())?;
    let mut buffer = vec![0; 32 * 1024];
    let mut found = false;
    loop {
        let read = rustix::io::read(&socket, &mut buffer)?;
        for (kind, body) in messages(&buffer[..read]) {
            match kind {
                DONE => return Ok(found),
                ERROR => return Err(io::Error::other("the kernel refused the request")),
                _ => found |= is_default(kind, body),
            }
        }
        if read == 0 {
            return Ok(found);
        }
    }
}

/// What changed in the routing table since last read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Change {
    /// A route was added or taken away.
    pub routes: bool,
    /// A default route that leads somewhere was added, as when a network
    /// comes or another takes over.
    pub default_added: bool,
}

/// The routing table followed: each change of it is read off this.
pub struct Routes {
    socket: OwnedFd,
    buffer: Vec<u8>,
}

impl Routes {
    /// Follows the routing table from now on.
    ///
    /// # Errors
    /// When the kernel's netlink socket cannot be opened.
    pub fn follow() -> io::Result<Self> {
        let socket = socket()?;
        rustix::fs::fcntl_setfl(&socket, rustix::fs::OFlags::NONBLOCK)?;
        rustix::net::bind(&socket, &netlink::SocketAddrNetlink::new(0, ROUTE_GROUPS))?;
        Ok(Self {
            socket,
            buffer: vec![0; 32 * 1024],
        })
    }

    /// Reads what the kernel told since last asked. Changes told faster
    /// than they were read are lost, and any of them may have been one.
    ///
    /// # Errors
    /// When the socket can no longer be read.
    pub fn changed(&mut self) -> io::Result<Change> {
        let mut changed = Change::default();
        loop {
            match rustix::io::read(&self.socket, &mut self.buffer) {
                Ok(0) | Err(Errno::AGAIN) => return Ok(changed),
                Ok(read) => {
                    for (kind, body) in messages(&self.buffer[..read]) {
                        changed.routes |= matches!(kind, NEW_ROUTE | DELETED_ROUTE);
                        changed.default_added |= is_default(kind, body);
                    }
                }
                Err(Errno::NOBUFS) => {
                    changed = Change {
                        routes: true,
                        default_added: true,
                    };
                }
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Waits for the next change of the table.
    ///
    /// # Errors
    /// When the socket can no longer be read.
    pub async fn next(&mut self) -> io::Result<Change> {
        loop {
            let changed = self.changed()?;
            if changed.routes {
                return Ok(changed);
            }
            async_io::Async::new(self.socket.as_fd())?
                .readable()
                .await?;
        }
    }
}

impl AsFd for Routes {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

fn socket() -> io::Result<OwnedFd> {
    Ok(rustix::net::socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::CLOEXEC,
        // NETLINK_ROUTE is the default protocol.
        None,
    )?)
}

fn messages(read: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    let mut rest = read;
    std::iter::from_fn(move || {
        let header = rest.get(..HEADER)?;
        let length = u32::from_ne_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let kind = u16::from_ne_bytes([header[4], header[5]]);
        if length < HEADER || length > rest.len() {
            return None;
        }
        let body = &rest[HEADER..length];
        rest = rest.get(length.next_multiple_of(4)..).unwrap_or_default();
        Some((kind, body))
    })
}

fn is_default(kind: u16, body: &[u8]) -> bool {
    // rtmsg: family, destination length, source length, tos, table,
    // protocol, scope, type.
    kind == NEW_ROUTE
        && body
            .get(..ROUTE)
            .is_some_and(|route| route[1] == 0 && route[4] == MAIN_TABLE && route[7] == UNICAST)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(kind: u16, destination_length: u8, table: u8, route_kind: u8) -> Vec<u8> {
        let mut message = Vec::new();
        let length = u32::try_from(HEADER + ROUTE + 3).expect("a short message");
        message.extend_from_slice(&length.to_ne_bytes());
        message.extend_from_slice(&kind.to_ne_bytes());
        message.extend_from_slice(&[0; 10]);
        message.extend_from_slice(&[2, destination_length, 0, 0, table, 3, 0, route_kind]);
        message.extend_from_slice(&[0; 4 + 3 + 1]);
        message
    }

    fn defaults(read: &[u8]) -> usize {
        messages(read)
            .filter(|(kind, body)| is_default(*kind, body))
            .count()
    }

    #[test]
    fn only_a_default_route_of_the_main_table_that_leads_somewhere_counts() {
        assert_eq!(defaults(&message(NEW_ROUTE, 0, MAIN_TABLE, UNICAST)), 1);
        assert_eq!(defaults(&message(NEW_ROUTE, 24, MAIN_TABLE, UNICAST)), 0);
        assert_eq!(defaults(&message(NEW_ROUTE, 0, MAIN_TABLE, 6)), 0);
        assert_eq!(defaults(&message(NEW_ROUTE, 0, 52, UNICAST)), 0);
        assert_eq!(defaults(&message(DELETED_ROUTE, 0, MAIN_TABLE, UNICAST)), 0);
    }

    #[test]
    fn messages_are_read_one_after_another_and_a_cut_one_is_left() {
        let mut both = message(NEW_ROUTE, 24, MAIN_TABLE, UNICAST);
        both.extend(message(NEW_ROUTE, 0, MAIN_TABLE, UNICAST));
        assert_eq!(defaults(&both), 1);
        assert_eq!(messages(&both[..both.len() - 2]).count(), 1);
    }

    #[test]
    fn a_default_route_the_kernel_lists_is_found() {
        // The kernel's own list of the main table's IPv4 routes: a default
        // one there is found, whether this machine is online or not.
        let listed = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
        let listed_default = listed.lines().skip(1).any(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            fields.get(1) == Some(&"00000000") && fields.get(7) == Some(&"00000000")
        });
        let found = default_route().expect("the routing table");
        assert!(
            found || !listed_default,
            "a default route listed was not found"
        );
    }
}
