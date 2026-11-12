//! Meridian's own protocols, and versions of others newer than
//! wayland-protocols has, generated from their definitions.

#![allow(
    clippy::wildcard_imports,
    reason = "wayland-scanner's code needs the interfaces in scope, where an expect is never fulfilled"
)]

pub mod stream_workspace {
    use wayland_protocols::xdg::shell::server::*;
    use wayland_server;

    pub mod __interfaces {
        use wayland_protocols::xdg::shell::server::__interfaces::*;
        use wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-stream-workspace-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-stream-workspace-v1.xml");
}

pub mod eis {
    use wayland_server;

    pub mod __interfaces {
        use wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-eis-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-eis-v1.xml");
}

pub mod window_boxes {
    use wayland_protocols_wlr::foreign_toplevel::v1::server::*;
    use wayland_server;

    pub mod __interfaces {
        use wayland_protocols_wlr::foreign_toplevel::v1::server::__interfaces::*;
        use wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-window-boxes-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-window-boxes-v1.xml");
}

pub mod window_icons {
    use wayland_protocols_wlr::foreign_toplevel::v1::server::*;
    use wayland_server;

    pub mod __interfaces {
        use wayland_protocols_wlr::foreign_toplevel::v1::server::__interfaces::*;
        use wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-window-icons-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-window-icons-v1.xml");
}

pub mod canvas {
    use wayland_server::{self, protocol::*};

    pub mod __interfaces {
        use wayland_server::{backend as wayland_backend, protocol::__interfaces::*};
        wayland_scanner::generate_interfaces!("../../protocols/meridian-canvas-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-canvas-v1.xml");
}

pub mod hdr {
    use wayland_server;

    pub mod __interfaces {
        use wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-hdr-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-hdr-v1.xml");
}

pub mod haptics {
    use wayland_server;

    pub mod __interfaces {
        use wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-haptics-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-haptics-v1.xml");
}

pub mod shortcuts {
    use wayland_server;

    pub mod __interfaces {
        use wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-shortcuts-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-shortcuts-v1.xml");
}

pub mod frames {
    use wayland_server;
    use wayland_server::protocol::*;

    pub mod __interfaces {
        use wayland_server::backend as wayland_backend;
        use wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-frames-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-frames-v1.xml");
}

pub mod input_capture {
    use wayland_server;

    pub mod __interfaces {
        use wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-input-capture-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-input-capture-v1.xml");
}

pub mod presentation_time {
    use wayland_server;
    use wayland_server::protocol::*;

    pub mod __interfaces {
        use wayland_server::backend as wayland_backend;
        use wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("../../protocols/presentation-time.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/presentation-time.xml");
}

pub mod layout {
    use wayland_server;

    pub mod __interfaces {
        use wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-layout-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!("../../protocols/meridian-layout-v1.xml");
}
