//! Thumbnails of the wallpapers, kept in the thumbnail cache, where other
//! programs find them too, and pictures made smaller.

use std::{
    io::Cursor,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use gio::prelude::*;

/// Thumbnails are made as the cache's x-large ones: 512 pixels at most
/// either way, enough for a tile on a display at 2x.
const THUMBNAIL: u32 = 512;
const CACHE: &str = "thumbnails/x-large";

/// Sets the pictures through a settings object of its own, as holding its
/// changes back would hold back whatever else `settings` is used for.
pub fn set(settings: &gio::Settings, light: &str, dark: &str) {
    if let Some(schema) = settings.schema_id() {
        meridian_themes::set(&gio::Settings::new(&schema), light, dark);
    }
}

/// Sets the pictures back to those the system sets, as one change.
pub fn reset(settings: &gio::Settings) {
    if let Some(schema) = settings.schema_id() {
        let change = gio::Settings::new(&schema);
        change.delay();
        change.reset("picture-uri");
        change.reset("picture-uri-dark");
        change.apply();
    }
}

/// Why a picture was not made smaller and kept.
#[derive(Debug, thiserror::Error)]
pub enum PictureError {
    #[error("{0} is in no file")]
    NoFile(String),
    #[error("{0}")]
    Undecoded(#[from] Box<glycin::ErrorCtx>),
    #[error("{0}")]
    Unencoded(#[from] png::EncodingError),
    #[error("{0}")]
    Unsaved(#[from] std::io::Error),
    #[error("the cache has no folder")]
    NoFolder,
    #[error("the picture was not made")]
    NotMade,
}

/// The thumbnail of the picture at `uri`, from the cache when it is there
/// and as new as the picture, and otherwise decoded and put there: where
/// it is kept, or the picture itself when it is in no file.
pub async fn thumbnail(uri: &str) -> Result<PathBuf, PictureError> {
    let file = gio::File::for_uri(uri);
    let path = file
        .path()
        .ok_or_else(|| PictureError::NoFile(uri.to_owned()))?;
    let modified = std::fs::metadata(&path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|time| time.as_secs().to_string())
        .unwrap_or_default();
    let cached = glib::user_cache_dir().join(CACHE).join(format!(
        "{}.png",
        glib::compute_checksum_for_string(glib::ChecksumType::Md5, uri).unwrap_or_default()
    ));
    let (checked, wanted) = (cached.clone(), (uri.to_owned(), modified.clone()));
    let kept = gio::spawn_blocking(move || is_thumbnail_of(&checked, &wanted))
        .await
        .unwrap_or(false);
    if kept {
        return Ok(cached);
    }
    let mut loader = glycin::Loader::new(file);
    loader.accepted_memory_formats(glycin::MemoryFormatSelection::R8g8b8a8);
    let frame = loader
        .load()
        .await
        .map_err(Box::new)?
        .next_frame()
        .await
        .map_err(Box::new)?;
    let (width, height, stride) = (frame.width(), frame.height(), frame.stride());
    let pixels = frame.buf_slice().to_vec();
    let uri = uri.to_owned();
    gio::spawn_blocking(move || {
        let (width, height, pixels) = shrunk(width, height, stride as usize, &pixels, THUMBNAIL);
        keep(width, height, &pixels, &cached, &uri, &modified)?;
        Ok(cached)
    })
    .await
    .map_err(|_| PictureError::NotMade)?
}

fn is_thumbnail_of(cached: &Path, (uri, modified): &(String, String)) -> bool {
    let Ok(file) = std::fs::File::open(cached) else {
        return false;
    };
    let Ok(reader) = png::Decoder::new(std::io::BufReader::new(file)).read_info() else {
        return false;
    };
    let text = |keyword: &str| {
        reader
            .info()
            .uncompressed_latin1_text
            .iter()
            .find(|chunk| chunk.keyword == keyword)
            .map(|chunk| chunk.text.clone())
    };
    text("Thumb::URI").as_deref() == Some(uri.as_str())
        && text("Thumb::MTime").as_deref() == Some(modified.as_str())
}

/// RGBA pixels `width` by `height`, rows `stride` bytes apart, shrunk to
/// fit in `most` each way, each pixel the mean of those it covers.
pub fn shrunk(
    width: u32,
    height: u32,
    stride: usize,
    pixels: &[u8],
    most: u32,
) -> (u32, u32, Vec<u8>) {
    let largest = width.max(height).max(1);
    if largest <= most {
        let rows = (0..height as usize)
            .flat_map(|row| &pixels[row * stride..row * stride + width as usize * 4])
            .copied()
            .collect();
        return (width, height, rows);
    }
    let side = |length: u32| (u64::from(length) * u64::from(most) / u64::from(largest)).max(1);
    #[expect(clippy::cast_possible_truncation, reason = "at most `most`")]
    let (shown_width, shown_height) = (side(width) as u32, side(height) as u32);
    let mut shown = Vec::with_capacity(shown_width as usize * shown_height as usize * 4);
    for y in 0..shown_height {
        let rows = (y * height / shown_height)
            ..((y + 1) * height / shown_height).max(y * height / shown_height + 1);
        for x in 0..shown_width {
            let columns = (x * width / shown_width)
                ..((x + 1) * width / shown_width).max(x * width / shown_width + 1);
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for row in rows.clone() {
                for column in columns.clone() {
                    let at = row as usize * stride + column as usize * 4;
                    for (channel, value) in sum.iter_mut().zip(&pixels[at..at + 4]) {
                        *channel += u64::from(*value);
                    }
                    count += 1;
                }
            }
            #[expect(clippy::cast_possible_truncation, reason = "a mean of bytes")]
            shown.extend(sum.map(|channel| (channel / count.max(1)) as u8));
        }
    }
    (shown_width, shown_height, shown)
}

fn keep(
    width: u32,
    height: u32,
    pixels: &[u8],
    cached: &Path,
    uri: &str,
    modified: &str,
) -> Result<(), PictureError> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    let folder = cached.parent().ok_or(PictureError::NoFolder)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)?;
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(Cursor::new(&mut png), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        for (keyword, text) in [("Thumb::URI", uri), ("Thumb::MTime", modified)] {
            encoder.add_text_chunk(keyword.to_owned(), text.to_owned())?;
        }
        encoder.write_header()?.write_image_data(pixels)?;
    }
    let partial = cached.with_extension(format!("{}.part", std::process::id()));
    let written = std::fs::write(&partial, &png)
        .and_then(|()| std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o600)))
        .and_then(|()| std::fs::rename(&partial, cached));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&partial);
        return Err(error.into());
    }
    Ok(())
}
