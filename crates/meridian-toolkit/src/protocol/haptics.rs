//! `meridian_haptics_v1`, as clients speak it.

#![allow(
    clippy::wildcard_imports,
    clippy::doc_markdown,
    reason = "wayland-scanner's code needs the interfaces in scope, where an expect is never fulfilled"
)]

use wayland_client;

pub mod __interfaces {
    use wayland_client::backend as wayland_backend;
    wayland_scanner::generate_interfaces!("../../protocols/meridian-haptics-v1.xml");
}
use self::__interfaces::*;

wayland_scanner::generate_client_code!("../../protocols/meridian-haptics-v1.xml");
