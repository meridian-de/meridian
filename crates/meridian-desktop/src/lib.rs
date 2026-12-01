//! Desktop entries, file types, default apps and launching, as the
//! freedesktop specifications have them.

pub mod accelerator;
pub mod access;
pub mod apps;
pub mod defaults;
pub mod entry;
pub mod exec;
pub mod keyfile;
pub mod launch;
pub mod mime;
pub mod system;
pub mod terminal;

pub use entry::{Action, DesktopEntry, Icon};
pub use exec::Target;
pub use keyfile::KeyFile;
