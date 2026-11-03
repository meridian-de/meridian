//! The stream workspace a window showing another machine asks for, over
//! `meridian_stream_workspaces_v1`.

mod protocol {
    #![allow(
        clippy::wildcard_imports,
        reason = "wayland-scanner's code needs the interfaces in scope, where an expect is never fulfilled"
    )]

    use wayland_client;
    use wayland_protocols::xdg::shell::client::*;

    pub mod __interfaces {
        use wayland_client::backend as wayland_backend;
        use wayland_protocols::xdg::shell::client::__interfaces::*;
        wayland_scanner::generate_interfaces!("../../protocols/meridian-stream-workspace-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("../../protocols/meridian-stream-workspace-v1.xml");
}

pub use protocol::meridian_stream_workspace_v1::MeridianStreamWorkspaceV1;
pub use protocol::meridian_stream_workspaces_v1::MeridianStreamWorkspacesV1;
pub use protocol::{meridian_stream_workspace_v1, meridian_stream_workspaces_v1};
