//! meridian_glass_v1 as clients see it.

#![allow(clippy::all, clippy::pedantic, non_upper_case_globals)]

use wayland_client::{self, protocol::*};

pub mod __interfaces {
    use wayland_client::{backend as wayland_backend, protocol::__interfaces::*};
    wayland_scanner::generate_interfaces!("../../protocols/meridian-glass-v1.xml");
}
use self::__interfaces::*;

wayland_scanner::generate_client_code!("../../protocols/meridian-glass-v1.xml");
