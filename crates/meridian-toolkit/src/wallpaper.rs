//! Setting the desktop wallpaper through `org.freedesktop.portal.Wallpaper`,
//! reading the image file off the UI main loop.
//!
//! ```no_run
//! use meridian_toolkit::wallpaper;
//!
//! async fn apply(path: &std::path::Path) -> Result<bool, meridian_toolkit::PortalError> {
//!     wallpaper::set(path).await
//! }
//! ```

use std::{io, path::Path, sync::Arc};

use zbus::zvariant::{Fd, Value};

use crate::portal::{self, Answer, Options, PortalError};

const WALLPAPER: &str = "org.freedesktop.portal.Wallpaper";

/// Shows the picture in the file at `path` as the wallpaper; whether it
/// is, or the person declined.
///
/// # Errors
/// When the file cannot be opened, or the portal cannot be reached or
/// asked, goes away, or cannot show it.
pub async fn set(path: impl AsRef<Path>) -> Result<bool, PortalError> {
    let path = path.as_ref().to_path_buf();
    let file = meridian_loop::off_thread(move || std::fs::File::open(&path))
        .await
        .map_err(|_| PortalError::Io(Arc::new(io::Error::other("wallpaper file reader panicked"))))?
        .map_err(|error| PortalError::Io(Arc::new(error)))?;
    let options = Options::from([
        ("show-preview", Value::from(false)),
        ("set-on", Value::from("background")),
    ]);
    let (answer, _) = portal::request(WALLPAPER, "SetWallpaperFile", options, |parent, options| {
        (parent, Fd::from(&file), options)
    })
    .await?;
    Ok(answer == Answer::Done)
}
