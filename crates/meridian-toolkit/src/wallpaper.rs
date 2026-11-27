//! Showing a picture as the desktop's wallpaper, through the desktop
//! portal, which may show it to the person first.

use std::path::Path;

use zbus::zvariant::{Fd, Value};

use crate::portal::{self, Answer, Options, PortalError};

const WALLPAPER: &str = "org.freedesktop.portal.Wallpaper";

/// Shows the picture in the file at `path` as the wallpaper; whether it
/// is, or the person declined.
///
/// # Errors
/// When the file cannot be opened, or the portal cannot be reached or
/// asked, goes away, or cannot show it.
pub async fn set(path: &Path) -> Result<bool, PortalError> {
    let file = std::fs::File::open(path)
        .map_err(|error| PortalError::Unasked(zbus::Error::InputOutput(error.into())))?;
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
