//! The stream workspace a window showing another machine asks for, over
//! `meridian_stream_workspaces_v1`.

use meridian_protocols::stream_workspace::client as protocol;

pub use protocol::meridian_stream_workspace_v1::MeridianStreamWorkspaceV1;
pub use protocol::meridian_stream_workspaces_v1::MeridianStreamWorkspacesV1;
pub use protocol::{meridian_stream_workspace_v1, meridian_stream_workspaces_v1};
