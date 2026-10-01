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

pub mod window_boxes {
    use smithay::reexports::{
        wayland_protocols_wlr::foreign_toplevel::v1::server::*, wayland_server,
    };

    pub mod __interfaces {
        use smithay::reexports::{
            wayland_protocols_wlr::foreign_toplevel::v1::server::__interfaces::*,
            wayland_server::backend as wayland_backend,
        };
        wayland_scanner::generate_interfaces!("../../protocols/meridian-window-boxes-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-window-boxes-v1.xml");
}

pub mod window_icons {
    use smithay::reexports::{
        wayland_protocols_wlr::foreign_toplevel::v1::server::*, wayland_server,
    };

    pub mod __interfaces {
        use smithay::reexports::{
            wayland_protocols_wlr::foreign_toplevel::v1::server::__interfaces::*,
            wayland_server::backend as wayland_backend,
        };
        wayland_scanner::generate_interfaces!("../../protocols/meridian-window-icons-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-window-icons-v1.xml");
}

pub mod glass {
    use smithay::reexports::wayland_server::{self, protocol::*};

    pub mod __interfaces {
        use smithay::reexports::wayland_server::{
            backend as wayland_backend, protocol::__interfaces::*,
        };
        wayland_scanner::generate_interfaces!("../../protocols/meridian-glass-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-glass-v1.xml");
}

pub mod hdr {
    use smithay::reexports::wayland_server;

    pub mod __interfaces {
        use smithay::reexports::wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-hdr-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-hdr-v1.xml");
}

pub mod shortcuts {
    use smithay::reexports::wayland_server;

    pub mod __interfaces {
        use smithay::reexports::wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-shortcuts-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-shortcuts-v1.xml");
}

pub mod input_capture {
    use smithay::reexports::wayland_server;

    pub mod __interfaces {
        use smithay::reexports::wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-input-capture-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-input-capture-v1.xml");
}
