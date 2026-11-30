//! Meridian's own Wayland protocols, and a newer presentation-time than
//! wayland-protocols has, as client code with the `client` feature and
//! server code with `server`: `meridian_protocols::canvas::client`, for
//! one.

#![allow(
    clippy::wildcard_imports,
    clippy::single_component_path_imports,
    clippy::doc_markdown,
    reason = "wayland-scanner's code needs the interfaces in scope, where an expect is never fulfilled"
)]

/// `meridian_canvas_v1`: surfaces drawn by the compositor from a tree of nodes.
pub mod canvas {
    #[cfg(feature = "client")]
    pub mod client {
        use wayland_client;
        use wayland_client::protocol::*;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/meridian-canvas-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/meridian-canvas-v1.xml");
    }

    #[cfg(feature = "server")]
    pub mod server {
        use wayland_server;
        use wayland_server::protocol::*;

        pub mod __interfaces {
            use wayland_server::backend as wayland_backend;
            use wayland_server::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/meridian-canvas-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/meridian-canvas-v1.xml");
    }
}

/// `meridian_eis_v1`: connections to the compositor's input emulation.
pub mod eis {
    #[cfg(feature = "client")]
    pub mod client {
        use wayland_client;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-eis-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/meridian-eis-v1.xml");
    }

    #[cfg(feature = "server")]
    pub mod server {
        use wayland_server;

        pub mod __interfaces {
            use wayland_server::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-eis-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/meridian-eis-v1.xml");
    }
}

/// `meridian_frames_v1`: the frames of a display, as they are drawn.
pub mod frames {
    #[cfg(feature = "client")]
    pub mod client {
        use wayland_client;
        use wayland_client::protocol::*;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/meridian-frames-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/meridian-frames-v1.xml");
    }

    #[cfg(feature = "server")]
    pub mod server {
        use wayland_server;
        use wayland_server::protocol::*;

        pub mod __interfaces {
            use wayland_server::backend as wayland_backend;
            use wayland_server::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/meridian-frames-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/meridian-frames-v1.xml");
    }
}

/// `meridian_haptics_v1`: the vibration motor, for the session's own clients.
pub mod haptics {
    #[cfg(feature = "client")]
    pub mod client {
        use wayland_client;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-haptics-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/meridian-haptics-v1.xml");
    }

    #[cfg(feature = "server")]
    pub mod server {
        use wayland_server;

        pub mod __interfaces {
            use wayland_server::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-haptics-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/meridian-haptics-v1.xml");
    }
}

/// `meridian_hdr_v1`: high dynamic range on the displays.
pub mod hdr {
    #[cfg(feature = "client")]
    pub mod client {
        use wayland_client;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-hdr-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/meridian-hdr-v1.xml");
    }

    #[cfg(feature = "server")]
    pub mod server {
        use wayland_server;

        pub mod __interfaces {
            use wayland_server::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-hdr-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/meridian-hdr-v1.xml");
    }
}

/// `meridian_input_capture_v1`: the keyboard and pointer taken for a client.
pub mod input_capture {
    #[cfg(feature = "client")]
    pub mod client {
        use wayland_client;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-input-capture-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/meridian-input-capture-v1.xml");
    }

    #[cfg(feature = "server")]
    pub mod server {
        use wayland_server;

        pub mod __interfaces {
            use wayland_server::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-input-capture-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/meridian-input-capture-v1.xml");
    }
}

/// `meridian_shortcuts_v1`: keys taken from the session for a client.
pub mod shortcuts {
    #[cfg(feature = "client")]
    pub mod client {
        use wayland_client;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-shortcuts-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/meridian-shortcuts-v1.xml");
    }

    #[cfg(feature = "server")]
    pub mod server {
        use wayland_server;

        pub mod __interfaces {
            use wayland_server::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-shortcuts-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/meridian-shortcuts-v1.xml");
    }
}

/// `meridian_stream_workspace_v1`: another machine's display as a workspace of its own.
pub mod stream_workspace {
    #[cfg(feature = "client")]
    pub mod client {
        use wayland_client;
        use wayland_protocols::xdg::shell::client::*;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            use wayland_protocols::xdg::shell::client::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/meridian-stream-workspace-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/meridian-stream-workspace-v1.xml");
    }

    #[cfg(feature = "server")]
    pub mod server {
        use wayland_protocols::xdg::shell::server::*;
        use wayland_server;

        pub mod __interfaces {
            use wayland_protocols::xdg::shell::server::__interfaces::*;
            use wayland_server::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-stream-workspace-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/meridian-stream-workspace-v1.xml");
    }
}

/// `meridian_window_boxes_v1`: where windows are.
pub mod window_boxes {
    #[cfg(feature = "client")]
    pub mod client {
        use wayland_client;
        use wayland_protocols_wlr::foreign_toplevel::v1::client::*;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            use wayland_protocols_wlr::foreign_toplevel::v1::client::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/meridian-window-boxes-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/meridian-window-boxes-v1.xml");
    }

    #[cfg(feature = "server")]
    pub mod server {
        use wayland_protocols_wlr::foreign_toplevel::v1::server::*;
        use wayland_server;

        pub mod __interfaces {
            use wayland_protocols_wlr::foreign_toplevel::v1::server::__interfaces::*;
            use wayland_server::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-window-boxes-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/meridian-window-boxes-v1.xml");
    }
}

/// `meridian_window_icons_v1`: the icons windows set for themselves.
pub mod window_icons {
    #[cfg(feature = "client")]
    pub mod client {
        use wayland_client;
        use wayland_protocols_wlr::foreign_toplevel::v1::client::*;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            use wayland_protocols_wlr::foreign_toplevel::v1::client::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/meridian-window-icons-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/meridian-window-icons-v1.xml");
    }

    #[cfg(feature = "server")]
    pub mod server {
        use wayland_protocols_wlr::foreign_toplevel::v1::server::*;
        use wayland_server;

        pub mod __interfaces {
            use wayland_protocols_wlr::foreign_toplevel::v1::server::__interfaces::*;
            use wayland_server::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-window-icons-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/meridian-window-icons-v1.xml");
    }
}

/// `meridian_idle_inhibit_v1`: session-wide idle inhibition for privileged clients.
pub mod idle_inhibit {
    #[cfg(feature = "client")]
    pub mod client {
        use wayland_client;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-idle-inhibit-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/meridian-idle-inhibit-v1.xml");
    }

    #[cfg(feature = "server")]
    pub mod server {
        use wayland_server;

        pub mod __interfaces {
            use wayland_server::backend as wayland_backend;
            wayland_scanner::generate_interfaces!("protocols/meridian-idle-inhibit-v1.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/meridian-idle-inhibit-v1.xml");
    }
}

/// `wp_presentation`, newer than wayland-protocols has it.
pub mod presentation_time {
    #[cfg(feature = "client")]
    pub mod client {
        use wayland_client;
        use wayland_client::protocol::*;

        pub mod __interfaces {
            use wayland_client::backend as wayland_backend;
            use wayland_client::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/presentation-time.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_client_code!("protocols/presentation-time.xml");
    }

    #[cfg(feature = "server")]
    pub mod server {
        use wayland_server;
        use wayland_server::protocol::*;

        pub mod __interfaces {
            use wayland_server::backend as wayland_backend;
            use wayland_server::protocol::__interfaces::*;
            wayland_scanner::generate_interfaces!("protocols/presentation-time.xml");
        }
        use self::__interfaces::*;

        wayland_scanner::generate_server_code!("protocols/presentation-time.xml");
    }
}
