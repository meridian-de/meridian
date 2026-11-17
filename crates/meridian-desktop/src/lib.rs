//! Desktop entries, file types, default apps and launching, as the
//! freedesktop specifications have them.

pub mod apps;
pub mod entry;
pub mod exec;
pub mod keyfile;

pub use entry::{Action, DesktopEntry, Icon};
pub use exec::Target;
pub use keyfile::KeyFile;
