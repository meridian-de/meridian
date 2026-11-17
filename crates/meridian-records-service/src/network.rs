//! Whether the network came back: a default route appearing in the
//! kernel's routing table, as it tells of each change.

use rustix::{
    io::Errno,
    net::{AddressFamily, SocketFlags, SocketType, netlink},
};

const ROUTE_GROUPS: u32 = 0x40 | 0x400;
const NEW_ROUTE: u16 = 24;
const UNICAST: u8 = 1;
/// The size of `nlmsghdr`, and of the `rtmsg` after it.
const HEADER: usize = 16;
const ROUTE: usize = 12;

/// Calls `came` each time a default route is added, for as long as the
/// source is kept.
///
/// # Errors
/// When the routing table cannot be followed.
pub fn follow(mut came: impl FnMut() + 'static) -> std::io::Result<meridian_loop::Source> {
    let socket = rustix::net::socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        // NETLINK_ROUTE is the default protocol.
        None,
    )?;
    rustix::net::bind(&socket, &netlink::SocketAddrNetlink::new(0, ROUTE_GROUPS))?;
    let reading = socket.try_clone()?;
    let mut buffer = vec![0; 32 * 1024];
    meridian_loop::readable(socket, move || {
        loop {
            match rustix::io::read(&reading, &mut buffer) {
                Ok(0) | Err(Errno::AGAIN) => return true,
                Ok(read) => {
                    if default_route_added(&buffer[..read]) {
                        came();
                    }
                }
                // Changes came faster than they were read and some were
                // lost: one of them may have been the route.
                Err(Errno::NOBUFS) => came(),
                Err(Errno::INTR) => {}
                Err(error) => {
                    tracing::warn!("the routing table is no longer followed: {error}");
                    return false;
                }
            }
        }
    })
}

fn default_route_added(messages: &[u8]) -> bool {
    let mut rest = messages;
    while let Some(header) = rest.get(..HEADER) {
        let length = u32::from_ne_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let kind = u16::from_ne_bytes([header[4], header[5]]);
        if length < HEADER || length > rest.len() {
            break;
        }
        if kind == NEW_ROUTE
            && let Some(route) = rest
                .get(HEADER..HEADER + ROUTE)
                .filter(|_| length >= HEADER + ROUTE)
        {
            // rtmsg: family, destination length, ..., type at 7.
            if route[1] == 0 && route[7] == UNICAST {
                return true;
            }
        }
        rest = rest.get(length.next_multiple_of(4)..).unwrap_or_default();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(kind: u16, destination_length: u8, route_kind: u8) -> Vec<u8> {
        let mut message = Vec::new();
        let length = u32::try_from(HEADER + ROUTE + 3).unwrap();
        message.extend_from_slice(&length.to_ne_bytes());
        message.extend_from_slice(&kind.to_ne_bytes());
        message.extend_from_slice(&[0; 10]);
        message.extend_from_slice(&[2, destination_length, 0, 0, 254, 3, 0, route_kind]);
        message.extend_from_slice(&[0; 4 + 3 + 1]);
        message
    }

    #[test]
    fn only_a_default_route_that_leads_somewhere_brings_the_network_back() {
        assert!(default_route_added(&message(NEW_ROUTE, 0, UNICAST)));
        assert!(!default_route_added(&message(NEW_ROUTE, 24, UNICAST)));
        assert!(!default_route_added(&message(NEW_ROUTE, 0, 6)));
        assert!(!default_route_added(&message(NEW_ROUTE + 1, 0, UNICAST)));
        let mut both = message(NEW_ROUTE, 24, UNICAST);
        both.extend(message(NEW_ROUTE, 0, UNICAST));
        assert!(default_route_added(&both));
        assert!(!default_route_added(&both[..both.len() - 1][..20]));
    }
}
