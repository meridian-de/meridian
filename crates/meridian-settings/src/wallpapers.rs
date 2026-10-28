//! The wallpapers to choose from, each a light picture and a dark one, which
//! may be the same: those installed, listed in the XML files of the
//! background-properties folders of the system's data, and the pictures
//! chosen in Settings, copied into the backgrounds folder of the user's.
//! Their thumbnails are kept in the thumbnail cache, where other programs
//! find them too.

use std::{
    io::Cursor,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use gio::prelude::*;
use serde::Deserialize;

const LISTS: &str = "gnome-background-properties";

/// Thumbnails are made as the cache's x-large ones: 512 pixels at most
/// either way, enough for a tile on a display at 2x.
const THUMBNAIL: u32 = 512;
const CACHE: &str = "thumbnails/x-large";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wallpaper {
    pub name: String,
    /// URIs of the pictures.
    pub light: String,
    pub dark: String,
    /// A copy in the user's backgrounds folder, which Settings may delete.
    pub added: bool,
}

impl Wallpaper {
    pub fn single(uri: &str, added: bool) -> Self {
        let name = gio::File::for_uri(uri)
            .basename()
            .map(|name| name.display().to_string())
            .unwrap_or_default();
        Self {
            name,
            light: uri.to_owned(),
            dark: uri.to_owned(),
            added,
        }
    }
}

#[derive(Deserialize)]
struct List {
    #[serde(rename = "wallpaper", default)]
    wallpapers: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "@deleted", default)]
    deleted: Option<String>,
    #[serde(default)]
    name: Vec<Name>,
    filename: Option<String>,
    #[serde(rename = "filename-dark")]
    filename_dark: Option<String>,
}

#[derive(Deserialize)]
struct Name {
    #[serde(rename = "@xml:lang")]
    lang: Option<String>,
    #[serde(rename = "$text", default)]
    text: String,
}

/// The wallpapers installed, in the order of the lists' names; those whose
/// pictures are missing, and slideshows, are left out.
pub fn installed() -> Vec<Wallpaper> {
    let mut wallpapers: Vec<Wallpaper> = Vec::new();
    for folder in glib::system_data_dirs() {
        let Ok(entries) = std::fs::read_dir(folder.join(LISTS)) else {
            continue;
        };
        let mut lists: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|extension| extension == "xml"))
            .collect();
        lists.sort();
        for list in lists {
            let Ok(text) = std::fs::read_to_string(&list) else {
                continue;
            };
            for wallpaper in parse(&text) {
                if !wallpapers.contains(&wallpaper) {
                    wallpapers.push(wallpaper);
                }
            }
        }
    }
    wallpapers
}

fn parse(text: &str) -> Vec<Wallpaper> {
    let Ok(list) = quick_xml::de::from_str::<List>(text) else {
        return Vec::new();
    };
    let picture = |path: Option<String>| {
        let path = PathBuf::from(path?.trim());
        let shown = path.extension().is_some_and(|extension| extension != "xml") && path.exists();
        shown.then(|| gio::File::for_path(&path).uri().to_string())
    };
    list.wallpapers
        .into_iter()
        .filter(|entry| entry.deleted.as_deref() != Some("true"))
        .filter_map(|entry| {
            let light = picture(entry.filename)?;
            let dark = picture(entry.filename_dark).unwrap_or_else(|| light.clone());
            let name = entry
                .name
                .into_iter()
                .find(|name| name.lang.is_none())
                .map(|name| name.text)
                .unwrap_or_default();
            Some(Wallpaper {
                name,
                light,
                dark,
                added: false,
            })
        })
        .collect()
}

/// Where pictures added from Settings are copied.
pub fn added_folder() -> PathBuf {
    glib::user_data_dir().join("backgrounds")
}

/// The pictures added, the latest last.
pub fn added() -> Vec<Wallpaper> {
    let Ok(entries) = std::fs::read_dir(added_folder()) else {
        return Vec::new();
    };
    let mut pictures: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| {
            let (kind, _) = gio::content_type_guess(Some(entry.path()), None);
            gio::content_type_is_mime_type(&kind, "image/*")
        })
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    pictures.sort();
    pictures
        .into_iter()
        .map(|(_, path)| Wallpaper::single(&gio::File::for_path(path).uri(), true))
        .collect()
}

/// Copies a picture among those added, unless it is one already, so that it
/// stays when the one chosen is moved or deleted; where the copy is.
pub fn add(path: &Path) -> std::io::Result<PathBuf> {
    let folder = added_folder();
    if path.parent() == Some(folder.as_path()) {
        return Ok(path.to_owned());
    }
    std::fs::create_dir_all(&folder)?;
    let copy = copy_name(path);
    std::fs::copy(path, &copy).map(|_| copy)
}

/// Sets the light and the dark picture as one change, so that no one sees
/// the light picture paired with the dark one before; a picture is shown
/// zoomed when none was.
pub fn set(settings: &gio::Settings, light: &str, dark: &str) {
    let Some(schema) = settings.schema_id() else {
        return;
    };
    let change = gio::Settings::new(&schema);
    change.delay();
    crate::rows::write(&change, "picture-uri", &light.to_variant());
    crate::rows::write(&change, "picture-uri-dark", &dark.to_variant());
    if !light.is_empty() && change.string("picture-options") == "none" {
        crate::rows::write(&change, "picture-options", &"zoom".to_variant());
    }
    change.apply();
}

/// A name in the added folder for a copy of `path`, which is its own name
/// unless a picture has it already.
pub fn copy_name(path: &Path) -> PathBuf {
    let folder = added_folder();
    let name = path.file_name().unwrap_or(path.as_os_str());
    let (stem, extension) = (
        path.file_stem().unwrap_or(name).to_string_lossy(),
        path.extension()
            .map(|extension| extension.to_string_lossy()),
    );
    (1..=u16::MAX)
        .map(|count| {
            if count == 1 {
                folder.join(name)
            } else if let Some(extension) = &extension {
                folder.join(format!("{stem}-{count}.{extension}"))
            } else {
                folder.join(format!("{stem}-{count}"))
            }
        })
        .find(|copy| !copy.exists())
        .unwrap_or_else(|| folder.join(name))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_gives_its_pairs_and_single_pictures() {
        let folder = std::env::temp_dir().join(format!("wallpapers-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["day.png", "night.png", "plain.png"] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        let at = |name: &str| folder.join(name).display().to_string();
        let text = format!(
            r#"<?xml version="1.0"?>
<!DOCTYPE wallpapers SYSTEM "gnome-wp-list.dtd">
<wallpapers>
  <wallpaper deleted="false">
    <name xml:lang="de">Tag</name>
    <name>Day &amp; Night</name>
    <filename>{day}</filename>
    <filename-dark>{night}</filename-dark>
    <options>zoom</options>
  </wallpaper>
  <wallpaper>
    <name>Plain</name>
    <filename>{plain}</filename>
  </wallpaper>
  <wallpaper deleted="true">
    <name>Gone</name>
    <filename>{plain}</filename>
  </wallpaper>
  <wallpaper>
    <name>Missing</name>
    <filename>{missing}</filename>
  </wallpaper>
  <wallpaper>
    <name>Slideshow</name>
    <filename>{slides}</filename>
  </wallpaper>
</wallpapers>"#,
            day = at("day.png"),
            night = at("night.png"),
            plain = at("plain.png"),
            missing = at("missing.png"),
            slides = at("slides.xml"),
        );
        let uri = |name: &str| gio::File::for_path(folder.join(name)).uri().to_string();
        let listed = parse(&text);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(
            listed,
            [
                Wallpaper {
                    name: "Day & Night".to_owned(),
                    light: uri("day.png"),
                    dark: uri("night.png"),
                    added: false,
                },
                Wallpaper {
                    name: "Plain".to_owned(),
                    light: uri("plain.png"),
                    dark: uri("plain.png"),
                    added: false,
                },
            ]
        );
    }
}
