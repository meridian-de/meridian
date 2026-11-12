//! `meridian_canvas_v1`, as clients speak it.

#![allow(
    clippy::wildcard_imports,
    clippy::doc_markdown,
    reason = "wayland-scanner's code needs the interfaces in scope, where an expect is never fulfilled"
)]

pub mod haptics;
pub mod layout;

use wayland_client::{self, protocol::*};

pub mod __interfaces {
    use wayland_client::{backend as wayland_backend, protocol::__interfaces::*};
    wayland_scanner::generate_interfaces!("../../protocols/meridian-canvas-v1.xml");
}
use self::__interfaces::*;

wayland_scanner::generate_client_code!("../../protocols/meridian-canvas-v1.xml");
