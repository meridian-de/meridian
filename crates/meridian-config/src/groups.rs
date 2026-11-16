//! The desktop's groups of settings, read by its parts and written by
//! Settings and `meridian settings`.

use serde::{Deserialize, Serialize};

use crate::Group;

/// The workspaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Workspaces {
    /// One empty workspace always waits after the others, and an empty
    /// one goes once it is left. Otherwise there are `count`.
    pub dynamic: bool,
    pub count: u32,
}

impl Default for Workspaces {
    fn default() -> Self {
        Self {
            dynamic: true,
            count: 4,
        }
    }
}

impl Group for Workspaces {
    const NAME: &'static str = "workspaces";
}
