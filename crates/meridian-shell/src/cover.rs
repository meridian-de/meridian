//! Covers of what plays, as files the toolkit reads pictures from: one
//! from afar is fetched into a file off the main loop, the last few kept;
//! and the color a cover has most of.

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

/// The cover at `url`, a URI, as a file: its own where it is one, else
/// fetched into the session's runtime directory, the last few kept there;
/// none when it cannot be fetched.
pub async fn local(url: &str) -> Option<PathBuf> {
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
    let mut loader = glycin::Loader::new(gio::File::for_path(path));
    loader.accepted_memory_formats(glycin::MemoryFormatSelection::R8g8b8a8);
    let frame = loader.load().await.ok()?.next_frame().await.ok()?;
    if frame.memory_format() != glycin::MemoryFormat::R8g8b8a8 {
        return None;
    }
    let (width, height, stride) = (frame.width(), frame.height(), frame.stride());
    let bytes = frame.buf_slice().to_vec();
    gio::spawn_blocking(move || {
        let cells = shrunk(&bytes, (width, height, stride as usize));
        most(cells.into_iter()).map(|[red, green, blue]| [red, green, blue, 1.0])
    })
    .await
    .ok()
    .flatten()
}

fn shrunk(bytes: &[u8], (width, height, stride): (u32, u32, usize)) -> Vec<[f32; 3]> {
    let cells = SAMPLED as usize;
    let mut sums = vec![([0.0_f32; 3], 0_u32); cells * cells];
    for (y, row) in bytes.chunks(stride).take(height as usize).enumerate() {
        let down = y * cells / height.max(1) as usize;
        for (x, pixel) in row.chunks_exact(4).take(width as usize).enumerate() {
            let (sum, count) = &mut sums[down * cells + x * cells / width.max(1) as usize];
            for (channel, &value) in sum.iter_mut().zip(&pixel[..3]) {
                *channel += f32::from(value) / 255.0;
            }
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
