//! `meridian_glass_v1` as clients see it.

#![allow(
    clippy::wildcard_imports,
    reason = "wayland-scanner's code needs the interfaces in scope, where an expect is never fulfilled"
)]

use wayland_client::{self, protocol::*};

pub mod __interfaces {
    use wayland_client::{backend as wayland_backend, protocol::__interfaces::*};
    wayland_scanner::generate_interfaces!("../../protocols/meridian-glass-v1.xml");
}
use self::__interfaces::*;

wayland_scanner::generate_client_code!("../../protocols/meridian-glass-v1.xml");
