//! Covers of what plays, as files the toolkit reads pictures from: one
//! from afar is fetched into a file off the main loop, the last few kept;
//! the color a cover has most of; and whether a cover is only the app's
//! icon.
//!
//! A player names its cover by an address, and the shell reads it with
//! more than the player may have: only files, https and data addresses are
//! taken, a few mebibytes at most, and from a player in a sandbox only data
//! and files in the folders its sandbox shares.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};

use gio::prelude::*;
use meridian_toolkit::style::Color;

/// What shows where there is no cover.
pub const NO_COVER: &str = "audio-x-generic-symbolic";
const KEPT: usize = 8;
const LARGEST: usize = 4 << 20;
/// How long a fetch waits for more of a cover before it gives up.
const STALLED: Duration = Duration::from_secs(15);
const CHUNK: usize = 64 * 1024;
const SAMPLED: u32 = 6;
/// A cover and an app's icon are drawn this many pixels across to tell
/// whether they are one picture, and how far apart they are at most then,
/// on average over every channel: an icon's own files at sizes from 48 to
/// 256 pixels are 0.004 apart, other pictures, other icons too, over 0.18.
const COMPARED: u32 = 16;
const SAME_ICON: f32 = 0.02;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Runs {
    Host,
    Flatpak(String),
    Unknown,
}

async fn runs(player: &str) -> Runs {
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
        return Runs::Unknown;
    };
    let owner = bus
        .call_future(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            Some(&(player,).to_variant()),
            glib::VariantTy::new("(u)").ok(),
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await;
    let Some((pid,)) = owner.ok().and_then(|owner| owner.get::<(u32,)>()) else {
        return Runs::Unknown;
    };
    match std::fs::read_to_string(format!("/proc/{pid}/cgroup")) {
        Ok(cgroup) => crate::apps::flatpak_of(&cgroup).map_or(Runs::Host, Runs::Flatpak),
        Err(_) => Runs::Unknown,
    }
}

async fn local(url: &str, runs: &Runs) -> Option<PathBuf> {
    let scheme = glib::Uri::peek_scheme(url)?;
    let path = kept_path(url);
    let bytes = match (scheme.as_str(), runs) {
        ("file", Runs::Host) => return gio::File::for_uri(url).path(),
        ("data", _) => data(url)?,
        ("file", Runs::Flatpak(app)) => {
            let (app, named) = (app.clone(), gio::File::for_uri(url).path()?);
            gio::spawn_blocking(move || exported(&app, &named))
                .await
                .ok()?
                .map_err(|error| tracing::warn!("cover {url} not read: {error}"))
                .ok()?
        }
        ("https", Runs::Host) if path.exists() => return Some(path),
        ("https", Runs::Host) => fetched(url).await?,
        _ => {
            tracing::debug!("cover {url} not taken from a player that runs as {runs:?}");
            return None;
        }
    };
    let written = path.clone();
    gio::spawn_blocking(move || {
        let fetched = written.parent().map(Path::to_owned).unwrap_or_default();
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

fn kept_path(url: &str) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    glib::user_runtime_dir()
        .join("meridian-shell")
        .join("covers")
        .join(format!("{:016x}", hasher.finish()))
}

fn data(url: &str) -> Option<Vec<u8>> {
    let (header, payload) = url.split_once(',')?;
    let unescaped = glib::Uri::unescape_bytes(payload, None).ok()?;
    let bytes = if header.to_ascii_lowercase().ends_with(";base64") {
        glib::base64_decode(std::str::from_utf8(&unescaped).ok()?)
    } else {
        unescaped.to_vec()
    };
    (bytes.len() <= LARGEST).then_some(bytes)
}

/// The cover at the https address `url`, fetched; none past [`LARGEST`]
/// bytes, or once nothing more comes for [`STALLED`].
async fn fetched(url: &str) -> Option<Vec<u8>> {
    let file = gio::File::for_uri(url);
    let stream = glib::future_with_timeout(STALLED, file.read_future(glib::Priority::DEFAULT))
        .await
        .map_err(|_| tracing::warn!("cover {url}: no answer"))
        .ok()?
        .map_err(|error| tracing::warn!("cover {url}: {error}"))
        .ok()?;
    read_capped(stream.upcast_ref(), STALLED)
        .await
        .map_err(|error| tracing::warn!("cover {url}: {error}"))
        .ok()
}

/// All of `stream`, unless it holds more than [`LARGEST`] bytes or sends
/// nothing for `stalled`.
async fn read_capped(stream: &gio::InputStream, stalled: Duration) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        let chunk = glib::future_with_timeout(
            stalled,
            stream.read_bytes_future(CHUNK, glib::Priority::DEFAULT),
        )
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "nothing more came"))?
        .map_err(io::Error::other)?;
        if chunk.is_empty() {
            return Ok(bytes);
        }
        if bytes.len() + chunk.len() > LARGEST {
            return Err(io::Error::other(format!("more than {LARGEST} bytes")));
        }
        bytes.extend_from_slice(&chunk);
    }
}

fn exported(app: &str, path: &Path) -> io::Result<Vec<u8>> {
    let runtime = glib::user_runtime_dir();
    let shared = [
        glib::home_dir().join(".var/app").join(app),
        runtime.join("app").join(app),
        runtime.join("doc"),
    ];
    let (folder, inside) = shared
        .iter()
        .find_map(|folder| Some((folder, path.strip_prefix(folder).ok()?)))
        .ok_or_else(|| io::Error::other(format!("{} is not shared with {app}", path.display())))?;
    read_beneath(folder, inside)
}

fn read_beneath(folder: &Path, inside: &Path) -> io::Result<Vec<u8>> {
    use rustix::fs::{Mode, OFlags, ResolveFlags};
    let folder = rustix::fs::open(
        folder,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    // Not waiting on a pipe to be written to.
    let file = std::fs::File::from(rustix::fs::openat2(
        &folder,
        inside,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS,
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a file"));
    }
    let mut bytes = Vec::new();
    file.take(LARGEST as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > LARGEST {
        return Err(io::Error::other(format!("more than {LARGEST} bytes")));
    }
    Ok(bytes)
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

/// The cover at `url` as a file, from the player at the bus name
/// `player`, unless it is only the icon of the app whose desktop entry is
/// `entry`, which a player can name in place of a cover it has yet to
/// have.
pub async fn of(url: &str, entry: &str, player: &str) -> Option<PathBuf> {
    let path = local(url, &runs(player).await).await?;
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

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn a_data_address_holds_its_bytes_unless_too_many() {
        assert_eq!(
            data("data:image/png;base64,iVBORw==").as_deref(),
            Some(&[0x89, b'P', b'N', b'G'][..])
        );
        assert_eq!(data("data:,a%20b").as_deref(), Some(&b"a b"[..]));
        let large = format!("data:,{}", "a".repeat(LARGEST + 1));
        assert_eq!(data(&large), None);
    }

    #[test]
    fn a_cover_is_read_beneath_its_folder_alone() {
        let folder = tempfile::tempdir().expect("a folder");
        let shared = folder.path().join("shared");
        std::fs::create_dir(&shared).expect("the folder shared");
        std::fs::write(shared.join("cover.png"), b"cover").expect("a cover");
        std::fs::write(folder.path().join("secret"), b"secret").expect("a file beside");
        std::os::unix::fs::symlink(folder.path().join("secret"), shared.join("out"))
            .expect("a link out");
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            shared.join("pipe"),
            rustix::fs::Mode::from_raw_mode(0o600),
        )
        .expect("a pipe");
        assert_eq!(
            read_beneath(&shared, Path::new("cover.png")).expect("the cover"),
            b"cover"
        );
        for named in ["../secret", "out", "pipe"] {
            assert!(read_beneath(&shared, Path::new(named)).is_err(), "{named}");
        }
    }

    #[test]
    fn a_fetch_ends_past_its_most_bytes_or_once_nothing_comes() {
        let context = glib::MainContext::new();
        let stream = |bytes: Vec<u8>| {
            gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes)).upcast()
        };
        let read = |stream: gio::InputStream| {
            context.block_on(async move { read_capped(&stream, STALLED).await })
        };
        assert_eq!(read(stream(vec![1; 100])).expect("all of it").len(), 100);
        assert!(read(stream(vec![1; LARGEST + 1])).is_err());
        let (quiet, _kept) = UnixStream::pair().expect("a pair of sockets");
        let quiet: gio::InputStream = gio_unix::InputStream::take_fd(quiet.into()).upcast();
        let stalled =
            context.block_on(async move { read_capped(&quiet, Duration::from_millis(100)).await });
        assert_eq!(
            stalled.map(drop).map_err(|error| error.kind()),
            Err(io::ErrorKind::TimedOut)
        );
    }

    #[test]
    fn a_player_has_the_shell_read_only_what_it_could_itself() {
        let context = glib::MainContext::new();
        let local = |url: &str, runs: Runs| context.block_on(local(url, &runs));
        assert_eq!(
            local("file:///home/someone/cover.png", Runs::Host),
            Some(PathBuf::from("/home/someone/cover.png"))
        );
        for (url, runs) in [
            ("http://example.org/cover.png", Runs::Host),
            ("smb://example.org/cover.png", Runs::Host),
            (
                "https://example.org/cover.png",
                Runs::Flatpak("org.example.Player".to_owned()),
            ),
            (
                "file:///home/someone/.ssh/id",
                Runs::Flatpak("org.example.Player".to_owned()),
            ),
            ("file:///home/someone/cover.png", Runs::Unknown),
        ] {
            assert_eq!(local(url, runs.clone()), None, "{url} from {runs:?}");
        }
    }
}
