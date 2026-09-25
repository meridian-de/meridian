//! Meridian's own protocols, generated from their definitions.

#![allow(clippy::all, clippy::pedantic, non_upper_case_globals)]

pub mod window_boxes {
    use wayland_client;
    use wayland_protocols_wlr::foreign_toplevel::v1::client::*;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        use wayland_protocols_wlr::foreign_toplevel::v1::client::__interfaces::*;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-window-boxes-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-window-boxes-v1.xml");
}

pub mod window_icons {
    use wayland_client;
    use wayland_protocols_wlr::foreign_toplevel::v1::client::*;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        use wayland_protocols_wlr::foreign_toplevel::v1::client::__interfaces::*;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-window-icons-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-window-icons-v1.xml");
}

pub mod glass {
    use wayland_client::{self, protocol::*};

    pub mod __interfaces {
        use wayland_client::{backend as wayland_backend, protocol::__interfaces::*};
        wayland_scanner::generate_interfaces!("../../protocols/meridian-glass-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-glass-v1.xml");
}
