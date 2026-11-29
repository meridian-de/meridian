//! Files on the user's side: following changes to them, the trash and
//! thumbnails as the freedesktop specifications have them, and the
//! user's folders.

pub mod size;
pub mod thumbnail;
pub mod trash;
pub mod user;
pub mod watch;
pub mod write;

pub use watch::Watch;
pub use write::{Mode, WriteOptions, write_whole};
