//! Meridian's own protocols, generated from their definitions.

#![allow(clippy::all, clippy::pedantic, missing_docs, non_upper_case_globals)]

pub mod eis {
    use smithay::reexports::wayland_server;

    pub mod __interfaces {
        use smithay::reexports::wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-eis-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-eis-v1.xml");
}
