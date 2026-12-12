//! Covers of what plays, as files the toolkit reads pictures from, taken
//! as `meridian_mpris::cover` takes a player's; the color a cover has
//! most of; and whether a cover is only the app's icon.

use std::path::{Path, PathBuf};

use meridian_toolkit::style::Color;

/// What shows where there is no cover.
pub const NO_COVER: &str = "audio-x-generic-symbolic";
const SAMPLED: u32 = 6;
/// A cover and an app's icon are drawn this many pixels across to tell
/// whether they are one picture, and how far apart they are at most then,
/// on average over every channel: an icon's own files at sizes from 48 to
/// 256 pixels are 0.004 apart, other pictures, other icons too, over 0.18.
const COMPARED: u32 = 16;
const SAME_ICON: f32 = 0.02;

/// The color the picture in the file at `path` has most of, as
/// [`color`] finds it, read off the main loop; none when it cannot be
/// read.
pub async fn color_of_file(path: &Path) -> Option<Color> {
    let pixels = pixels(path).await?;
    meridian_loop::off_thread(move || {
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

/// The cover at `url` as a file, from the player at the bus name
/// `player`, unless it is only the icon of the app whose desktop entry is
/// `entry`, which a player can name in place of a cover it has yet to
/// have.
pub async fn of(url: &str, entry: &str, player: &str) -> Option<PathBuf> {
    let covers = meridian_dirs::runtime_dir()?.join("meridian-shell/covers");
    let path = meridian_mpris::cover::file(url, player, &covers).await?;
    (!is_app_icon(&path, entry).await).then_some(path)
}

async fn is_app_icon(path: &Path, entry: &str) -> bool {
    let Some(icon) = crate::apps::find(entry).and_then(|app| app.icon()) else {
        return false;
    };
    let Some(cover) = pixels(path)
        .await
        .filter(|cover| cover.width == cover.height)
    else {
        return false;
    };
    let (file, names) = match icon {
        meridian_desktop::Icon::File(path) => (Some(path), Vec::new()),
        meridian_desktop::Icon::Named(name) => (None, vec![name]),
    };
    let size = cover.width;
    let file = match file {
        Some(file) => Some(file),
        None => meridian_loop::off_thread(move || {
            let theme = meridian_icons::IconTheme::cached(&meridian_apps::theme_name());
            theme.find_first(&names, size, 1).map(|(_, file)| file)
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
    meridian_loop::off_thread(move || {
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
    let picture = meridian_picture::load(path, None).await.ok()?;
    Some(Pixels {
        stride: picture.width as usize * 4,
        width: picture.width,
        height: picture.height,
        bytes: picture.pixels,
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
        for (x, pixel) in row
            .as_chunks::<4>()
            .0
            .iter()
            .take(*width as usize)
            .enumerate()
        {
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
