//! A player's cover as a file to read: one from afar fetched into a file
//! off the main loop, the last few kept.
//!
//! A player names its cover by an address, and what shows it reads it with
//! more than the player may have: only files, https and data addresses are
//! taken, a few mebibytes at most, and from a player in a sandbox only data
//! and files in the folders its sandbox shares. Otherwise an app in a
//! sandbox with no network could have addresses fetched for it, carrying
//! whatever it puts in them, and have files outside its sandbox shown.

use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read},
    path::{Path, PathBuf},
    time::Duration,
};

use base64ct::{Base64, Base64Unpadded, Encoding};

const KEPT: usize = 8;
const LARGEST: usize = 4 << 20;
/// How long a fetch waits for more of a cover before it gives up.
const STALLED: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Runs {
    Host,
    Flatpak(String),
    Unknown,
}

/// The cover at `url`, a URI, as a file, from the player at the bus name
/// `player`: its own file where the player could read it itself, else
/// fetched or copied into `folder`, the last few kept there; none when it
/// cannot be, or is not to be.
pub async fn file(url: &str, player: &str, folder: &Path) -> Option<PathBuf> {
    local(url, &runs(player).await, folder).await
}

async fn runs(player: &str) -> Runs {
    let owner = async {
        let bus = meridian_loop::bus::session().await?;
        let name = zbus::names::BusName::try_from(player)?;
        zbus::fdo::DBusProxy::new(&bus)
            .await?
            .get_connection_unix_process_id(name)
            .await
            .map_err(zbus::Error::from)
    };
    let Ok(pid) = owner.await else {
        return Runs::Unknown;
    };
    if !meridian_desktop::access::sandboxed(pid) {
        return Runs::Host;
    }
    meridian_desktop::access::app_id(pid).map_or(Runs::Unknown, Runs::Flatpak)
}

async fn local(url: &str, runs: &Runs, folder: &Path) -> Option<PathBuf> {
    let (scheme, _) = url.split_once(':')?;
    let scheme = scheme.to_ascii_lowercase();
    let path = kept_path(url, folder);
    let bytes = match (scheme.as_str(), runs) {
        ("file", Runs::Host) => return meridian_desktop::exec::path_of_uri(url),
        ("data", _) => data(url)?,
        ("file", Runs::Flatpak(app)) => {
            let (app, named) = (app.clone(), meridian_desktop::exec::path_of_uri(url)?);
            meridian_loop::off_thread(move || read_shared_file(&app, &named))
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
    let folder = folder.to_owned();
    meridian_loop::off_thread(move || {
        // Written whole before it is there to read.
        meridian_files::write_whole(&written, &bytes, meridian_files::WriteOptions::DEFAULT)?;
        forget_older(&folder)
    })
    .await
    .ok()?
    .map_err(|error| tracing::warn!("cover {url} not kept: {error}"))
    .ok()?;
    Some(path)
}

fn kept_path(url: &str, folder: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    folder.join(format!("{:016x}", hasher.finish()))
}

fn data(url: &str) -> Option<Vec<u8>> {
    let (header, payload) = url.split_once(',')?;
    let unescaped: Vec<u8> = percent_encoding::percent_decode_str(payload).collect();
    let bytes = if header.to_ascii_lowercase().ends_with(";base64") {
        let text = std::str::from_utf8(&unescaped).ok()?;
        Base64::decode_vec(text)
            .or_else(|_| Base64Unpadded::decode_vec(text))
            .ok()?
    } else {
        unescaped
    };
    (bytes.len() <= LARGEST).then_some(bytes)
}

/// The cover at the https address `url`, fetched; none past [`LARGEST`]
/// bytes, or once nothing more comes for [`STALLED`].
async fn fetched(url: &str) -> Option<Vec<u8>> {
    let fetching = url.to_owned();
    meridian_loop::off_thread(move || meridian_network::fetch(&fetching, LARGEST as u64, STALLED))
        .await
        .ok()?
        .map_err(|error| tracing::warn!("cover {url}: {error}"))
        .ok()
}

/// The host folders a Flatpak app's sandbox shares with the host.
#[must_use]
pub fn shared_folders(app: &str) -> Vec<PathBuf> {
    let mut shared = Vec::new();
    if let Some(home) = std::env::home_dir() {
        shared.push(home.join(".var/app").join(app));
    }
    if let Some(runtime) = meridian_dirs::runtime_dir() {
        shared.push(runtime.join("app").join(app));
        shared.push(runtime.join("doc"));
    }
    shared
}

/// Opens a regular file inside one of the folders shared with Flatpak `app`
/// without following links or `..` outside that folder, verifying with `fstat`
/// on the opened descriptor.
///
/// # Errors
/// Returns an error if `path` is outside `app`'s shared folders, cannot be
/// opened safely beneath the shared root, or is not a regular file.
pub fn open_shared_file(app: &str, path: &Path) -> io::Result<std::fs::File> {
    let shared = shared_folders(app);
    let (folder, inside) = shared
        .iter()
        .find_map(|folder| Some((folder, path.strip_prefix(folder).ok()?)))
        .ok_or_else(|| io::Error::other(format!("{} is not shared with {app}", path.display())))?;
    let file = open_beneath(folder, inside)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a file"));
    }
    Ok(file)
}

/// Reads the regular file `path` inside a folder shared with Flatpak `app`,
/// bounded to at most [`LARGEST`] bytes from the safely opened descriptor.
///
/// # Errors
/// Returns an error if [`open_shared_file`] fails, reading fails, or the file
/// exceeds [`LARGEST`] bytes.
pub fn read_shared_file(app: &str, path: &Path) -> io::Result<Vec<u8>> {
    read_bounded(open_shared_file(app, path)?)
}

fn open_beneath(folder: &Path, inside: &Path) -> io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags, ResolveFlags};
    let folder = rustix::fs::open(
        folder,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    // Not waiting on a pipe to be written to.
    Ok(std::fs::File::from(rustix::fs::openat2(
        &folder,
        inside,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_MAGICLINKS,
    )?))
}

fn read_bounded(file: std::fs::File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(LARGEST as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > LARGEST {
        return Err(io::Error::other(format!("more than {LARGEST} bytes")));
    }
    Ok(bytes)
}

#[cfg(test)]
fn read_beneath(folder: &Path, inside: &Path) -> io::Result<Vec<u8>> {
    let file = open_beneath(folder, inside)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a file"));
    }
    read_bounded(file)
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

#[cfg(test)]
mod tests {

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
    fn a_player_has_read_for_it_only_what_it_could_read_itself() {
        let folder = tempfile::tempdir().expect("a folder");
        let local = |url: &str, runs: Runs| zbus::block_on(local(url, &runs, folder.path()));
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
