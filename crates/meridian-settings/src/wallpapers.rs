//! The wallpapers to choose from, each a light picture and a dark one, which
//! may be the same: those installed, listed in the XML files of the
//! background-properties folders of the system's data, and the pictures
//! chosen in Settings, copied into the backgrounds folder of the user's.
//! Their thumbnails are kept in the thumbnail cache, where other programs
//! find them too.

use std::{
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gdk, gdk_pixbuf::Pixbuf};
use serde::Deserialize;

const LISTS: &str = "gnome-background-properties";

/// Thumbnails are made as the cache's x-large ones: 512 pixels at most
/// either way, enough for a tile on a display at 2x.
const THUMBNAIL: i32 = 512;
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

/// The thumbnail of the picture at `uri`, from the cache when it is there
/// and as new as the picture, and otherwise decoded and put there.
pub fn thumbnail(uri: &str) -> Result<gdk::Texture, glib::Error> {
    let file = gio::File::for_uri(uri);
    let Some(path) = file.path() else {
        return gdk::Texture::from_file(&file);
    };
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
    if let Ok(pixbuf) = Pixbuf::from_file(&cached)
        && pixbuf.option("tEXt::Thumb::URI").as_deref() == Some(uri)
        && pixbuf.option("tEXt::Thumb::MTime").as_deref() == Some(&*modified)
    {
        return Ok(texture(&pixbuf));
    }
    let (_, width, height) = Pixbuf::file_info(&path).ok_or_else(|| {
        glib::Error::new(
            gio::IOErrorEnum::InvalidData,
            "not a picture gdk-pixbuf reads",
        )
    })?;
    let scale = f64::from(THUMBNAIL) / f64::from(width.max(height).max(1));
    let pixbuf = if scale < 1.0 {
        let side = |length: i32| ((f64::from(length) * scale).round() as i32).max(1);
        Pixbuf::from_file_at_scale(&path, side(width), side(height), true)?
    } else {
        Pixbuf::from_file(&path)?
    };
    // Photos straight off a camera are often stored sideways.
    let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
    keep(&pixbuf, &cached, uri, &modified);
    Ok(texture(&pixbuf))
}

fn keep(pixbuf: &Pixbuf, cached: &Path, uri: &str, modified: &str) {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    let Some(folder) = cached.parent() else {
        return;
    };
    if std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
        .is_err()
    {
        return;
    }
    let partial = cached.with_extension(format!("{}.part", std::process::id()));
    let written = pixbuf.savev(
        &partial,
        "png",
        &[("tEXt::Thumb::URI", uri), ("tEXt::Thumb::MTime", modified)],
    );
    if written.is_err()
        || std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o600)).is_err()
        || std::fs::rename(&partial, cached).is_err()
    {
        let _ = std::fs::remove_file(&partial);
    }
}

fn texture(pixbuf: &Pixbuf) -> gdk::Texture {
    let format = if pixbuf.has_alpha() {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    gdk::MemoryTexture::new(
        pixbuf.width(),
        pixbuf.height(),
        format,
        &pixbuf.read_pixel_bytes(),
        usize::try_from(pixbuf.rowstride()).unwrap_or_default(),
    )
    .upcast()
}

mod imp {
    use std::cell::{Cell, RefCell};

    use adw::{prelude::*, subclass::prelude::*};
    use gtk::{gdk, graphene, gsk};

    #[derive(Default)]
    pub struct Thumb {
        pub light: RefCell<Option<gdk::Texture>>,
        pub dark: RefCell<Option<gdk::Texture>>,
        /// Whether the dark picture is another one, shown beside the light.
        pub pair: Cell<bool>,
        /// Shown until there is a picture, or instead of none.
        pub fill: Cell<Option<gdk::RGBA>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Thumb {
        const NAME: &'static str = "MeridianWallpaperThumb";
        type Type = super::Thumb;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("thumbnail");
        }
    }

    impl ObjectImpl for Thumb {}

    impl WidgetImpl for Thumb {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            if orientation == gtk::Orientation::Horizontal {
                return (140, 160, -1, -1);
            }
            let height = if for_size < 0 {
                100
            } else {
                for_size * 10 / 16
            };
            (height, height, -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let widget = self.obj();
            let bounds =
                graphene::Rect::new(0.0, 0.0, widget.width() as f32, widget.height() as f32);
            if let Some(fill) = self.fill.get() {
                snapshot.append_color(&fill, &bounds);
            }
            if let Some(light) = &*self.light.borrow() {
                cover(snapshot, light, &bounds);
            }
            if !self.pair.get() {
                return;
            }
            if let Some(dark) = &*self.dark.borrow() {
                // The dark picture in the lower right half, across from the
                // top right corner to the bottom left.
                let half = gsk::PathBuilder::new();
                half.move_to(bounds.width(), 0.0);
                half.line_to(bounds.width(), bounds.height());
                half.line_to(0.0, bounds.height());
                half.close();
                snapshot.push_fill(&half.to_path(), gsk::FillRule::Winding);
                cover(snapshot, dark, &bounds);
                snapshot.pop();
            }
        }
    }

    fn cover(snapshot: &gtk::Snapshot, texture: &gdk::Texture, bounds: &graphene::Rect) {
        let (width, height) = (texture.width() as f32, texture.height() as f32);
        let scale = (bounds.width() / width).max(bounds.height() / height);
        let (drawn_width, drawn_height) = (width * scale, height * scale);
        snapshot.push_clip(bounds);
        snapshot.append_scaled_texture(
            texture,
            gsk::ScalingFilter::Trilinear,
            &graphene::Rect::new(
                (bounds.width() - drawn_width) / 2.0,
                (bounds.height() - drawn_height) / 2.0,
                drawn_width,
                drawn_height,
            ),
        );
        snapshot.pop();
    }
}

glib::wrapper! {
    /// A wallpaper in small: its light picture, and its dark one across the
    /// lower right half when it has another.
    pub struct Thumb(ObjectSubclass<imp::Thumb>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for Thumb {
    fn default() -> Self {
        glib::Object::new()
    }
}

impl Thumb {
    pub fn set_pair(&self, pair: bool) {
        self.imp().pair.set(pair);
        self.queue_draw();
    }

    pub fn set_light(&self, texture: Option<&gdk::Texture>) {
        self.imp().light.replace(texture.cloned());
        self.queue_draw();
    }

    pub fn set_dark(&self, texture: Option<&gdk::Texture>) {
        self.imp().dark.replace(texture.cloned());
        self.queue_draw();
    }

    pub fn set_fill(&self, fill: Option<gdk::RGBA>) {
        self.imp().fill.set(fill);
        self.queue_draw();
    }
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
