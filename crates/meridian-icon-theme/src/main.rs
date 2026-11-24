//! Draws Meridian's icon theme into `data/icons/Meridian`.
//!
//! `meridian-icon-theme DATA_ICONS` writes every drawing again from the
//! code here; the SVGs it writes are kept in the repository.

#![expect(
    clippy::many_single_char_names,
    reason = "shapes are placed by x, y, w, h and r, as SVG names them"
)]

mod apps;
mod devices;
mod draw;
mod marks;
mod mimetypes;
mod outline;
mod pixels;
mod places;
mod symbolic;
mod theme;
mod tones;

use std::{path::PathBuf, process::ExitCode};

use theme::Theme;

fn main() -> ExitCode {
    let Some(icons) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: meridian-icon-theme DATA_ICONS");
        return ExitCode::FAILURE;
    };
    let theme = Theme::new(&icons.join("Meridian"));
    let written = symbolic::write(&theme, &icons)
        .and_then(|()| places::write(&theme))
        .and_then(|()| mimetypes::write(&theme))
        .and_then(|()| devices::write(&theme))
        .and_then(|()| apps::write(&icons.join("apps")));
    if let Err(error) = written {
        eprintln!("cannot write the theme in {}: {error}", icons.display());
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
