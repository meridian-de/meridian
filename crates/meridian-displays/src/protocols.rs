//! Meridian's own protocols a display client speaks, generated from their
//! definitions.

#![allow(clippy::all, clippy::pedantic, missing_docs, non_upper_case_globals)]

pub mod hdr {
    use wayland_client;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-hdr-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-hdr-v1.xml");
}
