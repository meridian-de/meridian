//! Covers of what plays, as files the toolkit reads pictures from: one
//! from afar is fetched into a file off the main loop, the last few kept;
//! the color a cover has most of; and whether a cover is only the app's
//! icon.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
};

use gio::prelude::*;
use meridian_toolkit::style::Color;

/// What shows where there is no cover.
pub const NO_COVER: &str = "audio-x-generic-symbolic";
const KEPT: usize = 8;
const SAMPLED: u32 = 6;
/// A cover and an app's icon are drawn this many pixels across to tell
/// whether they are one picture, and how far apart they are at most then,
/// on average over every channel: an icon's own files at sizes from 48 to
/// 256 pixels are 0.004 apart, other pictures, other icons too, over 0.18.
const COMPARED: u32 = 16;
const SAME_ICON: f32 = 0.02;

async fn local(url: &str) -> Option<PathBuf> {
    let file = gio::File::for_uri(url);
    if let Some(path) = file.path() {
        return Some(path);
    }
    let fetched = glib::user_runtime_dir()
        .join("meridian-shell")
        .join("covers");
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    let path = fetched.join(format!("{:016x}", hasher.finish()));
    if path.exists() {
        return Some(path);
    }
    let (bytes, _) = file.load_bytes_future().await.ok()?;
    let written = path.clone();
    gio::spawn_blocking(move || {
        std::fs::create_dir_all(&fetched)?;
        // Written whole before it is there to read.
        let partial = written.with_extension("partial");
        std::fs::write(&partial, &bytes)?;
        std::fs::rename(&partial, &written)?;
        forget_older(&fetched)
    })
    .await
    .ok()?
    .map_err(|error| tracing::warn!("cover {url} not kept: {error}"))
    .ok()?;
    Some(path)
}

fn forget_older(fetched: &std::path::Path) -> std::io::Result<()> {
    let mut covers: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(fetched)?
        .filter_map(Result::ok)
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    covers.sort_unstable_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (_, older) in covers.into_iter().skip(KEPT) {
        std::fs::remove_file(older)?;
    }
    Ok(())
}

/// The color the picture in the file at `path` has most of, as
/// [`color`] finds it, read off the main loop; none when it cannot be
/// read.
pub async fn color_of_file(path: &Path) -> Option<Color> {
    let pixels = pixels(path).await?;
    gio::spawn_blocking(move || {
        let cells = shrunk(&pixels, SAMPLED);
        most(
            cells
                .into_iter()
                .filter(|[.., alpha]| *alpha > 0.0)
                .map(|[red, green, blue, alpha]| [red / alpha, green / alpha, blue / alpha]),
        )
        .map(|[red, green, blue]| [red, green, blue, 1.0])
    })
    .await
    .ok()
    .flatten()
}

/// The cover at `url` as a file, unless it is only the icon of the app
/// whose desktop entry is `entry`, which a player can name in place of a
/// cover it has yet to have.
pub async fn of(url: &str, entry: &str) -> Option<PathBuf> {
    let path = local(url).await?;
    (!is_app_icon(&path, entry).await).then_some(path)
}

async fn is_app_icon(path: &Path, entry: &str) -> bool {
    let icon =
        gio_unix::DesktopAppInfo::new(&format!("{entry}.desktop")).and_then(|app| app.icon());
    let Some(icon) = icon else {
        return false;
    };
    let Some(cover) = pixels(path)
        .await
        .filter(|cover| cover.width == cover.height)
    else {
        return false;
    };
    let (file, names) = match (
        icon.downcast_ref::<gio::FileIcon>(),
        icon.downcast_ref::<gio::ThemedIcon>(),
    ) {
        (Some(file), _) => (file.file().path(), Vec::new()),
        (None, Some(themed)) => (
            None,
            themed.names().iter().map(ToString::to_string).collect(),
        ),
        (None, None) => return false,
    };
    let size = cover.width;
    let file = match file {
        Some(file) => Some(file),
        None => gio::spawn_blocking(move || {
            let theme = meridian_icons::IconTheme::load(&meridian_apps::theme_name());
            names.iter().find_map(|name| theme.find(name, size, 1))
        })
        .await
        .ok()
        .flatten(),
    };
    let Some(icon) = file else {
        return false;
    };
    let Some(icon) = pixels(&icon).await else {
        return false;
    };
    gio::spawn_blocking(move || {
        let (cover, icon) = (shrunk(&cover, COMPARED), shrunk(&icon, COMPARED));
        let apart: f32 = cover
            .iter()
            .flatten()
            .zip(icon.iter().flatten())
            .map(|(one, other)| (one - other).abs())
            .sum();
        apart / (cover.len() * 4).max(1) as f32 <= SAME_ICON
    })
    .await
    .unwrap_or(false)
}

struct Pixels {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
    stride: usize,
}

async fn pixels(path: &Path) -> Option<Pixels> {
    let mut loader = glycin::Loader::new(gio::File::for_path(path));
    loader.accepted_memory_formats(glycin::MemoryFormatSelection::R8g8b8a8);
    let frame = loader.load().await.ok()?.next_frame().await.ok()?;
    if frame.memory_format() != glycin::MemoryFormat::R8g8b8a8 {
        return None;
    }
    Some(Pixels {
        bytes: frame.buf_slice().to_vec(),
        width: frame.width(),
        height: frame.height(),
        stride: frame.stride() as usize,
    })
}

fn shrunk(pixels: &Pixels, cells: u32) -> Vec<[f32; 4]> {
    let Pixels {
        bytes,
        width,
        height,
        stride,
    } = pixels;
    let cells = cells as usize;
    let mut sums = vec![([0.0_f32; 4], 0_u32); cells * cells];
    for (y, row) in bytes.chunks(*stride).take(*height as usize).enumerate() {
        let down = y * cells / (*height).max(1) as usize;
        for (x, pixel) in row.chunks_exact(4).take(*width as usize).enumerate() {
            let (sum, count) = &mut sums[down * cells + x * cells / (*width).max(1) as usize];
            let alpha = f32::from(pixel[3]) / 255.0;
            for (channel, &value) in sum.iter_mut().zip(&pixel[..3]) {
                *channel += f32::from(value) / 255.0 * alpha;
            }
            sum[3] += alpha;
            *count += 1;
        }
    }
    sums.into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(sum, count)| sum.map(|channel| channel / count as f32))
        .collect()
}

fn most(pixels: impl Iterator<Item = [f32; 3]>) -> Option<[f32; 3]> {
    let (mut sum, mut weights) = ([0.0_f32; 3], 0.0_f32);
    for [red, green, blue] in pixels {
        let (high, low) = (red.max(green).max(blue), red.min(green).min(blue));
        // Colourful pixels count most, gray ones a little.
        let weight = 0.1 + (high - low) * high;
        sum = [
            sum[0] + red * weight,
            sum[1] + green * weight,
            sum[2] + blue * weight,
        ];
        weights += weight;
    }
    (weights > 0.0).then(|| sum.map(|channel| channel / weights))
}

/// Whether text reads better on `color`, sRGB, dark than light.
pub fn reads_dark([red, green, blue, _]: Color) -> bool {
    0.2126 * red + 0.7152 * green + 0.0722 * blue > 0.6
}
