use std::{ffi::OsString, path::PathBuf};

use smithay::utils::{Physical, Size};

use crate::settings::Desktop;

/// How Meridian is started: where it draws, and what it runs.
#[derive(Debug, Clone)]
pub struct Config {
    pub backend: BackendKind,
    /// Mode of every output the backend creates; each output's preferred
    /// mode when unset.
    pub output_size: Option<Size<i32, Physical>>,
    /// The control socket. `None` puts it in `$XDG_RUNTIME_DIR`, named after
    /// the Wayland socket.
    pub control_socket: Option<PathBuf>,
    /// A shell command run once the compositor is up.
    pub startup: Option<String>,
    /// The desktop settings to start with, which the session's replace
    /// when `follow_session` is set.
    pub desktop: Desktop,
    /// Whether to read the session's settings and follow them as they
    /// change.
    pub follow_session: bool,
    /// Set for everything Meridian runs, on top of its own environment.
    pub environment: Vec<(OsString, OsString)>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            backend: BackendKind::Headless { outputs: 1 },
            output_size: None,
            control_socket: None,
            startup: None,
            desktop: Desktop::default(),
            follow_session: false,
            environment: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// Outputs of nothing but memory, drawn on the first GPU's render node.
    Headless { outputs: usize },
}
