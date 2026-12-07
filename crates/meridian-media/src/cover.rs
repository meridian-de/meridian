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
    ffi::OsStr,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read},
    path::{Component, Path, PathBuf},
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

fn is_valid_app_id(app: &str) -> bool {
    !app.is_empty() && app != "." && app != ".." && !app.contains(['/', '\\', '\0'])
}

fn shared_folders_in(app: &str, home: Option<&Path>, runtime: Option<&Path>) -> Vec<PathBuf> {
    if !is_valid_app_id(app) {
        return Vec::new();
    }
    let mut shared = Vec::new();
    if let Some(home) = home {
        shared.push(home.join(".var/app").join(app));
    }
    if let Some(runtime) = runtime {
        shared.push(runtime.join("app").join(app));
        shared.push(runtime.join("doc/by-app").join(app));
    }
    shared
}

fn resolve_shared_target(
    app: &str,
    path: &Path,
    home: Option<&Path>,
    runtime: Option<&Path>,
) -> Option<(PathBuf, PathBuf)> {
    if !is_valid_app_id(app) {
        return None;
    }
    for folder in shared_folders_in(app, home, runtime) {
        if let Ok(inside) = path.strip_prefix(&folder) {
            return Some((folder, inside.to_path_buf()));
        }
    }
    // Flatpak mounts `$XDG_RUNTIME_DIR/doc/by-app/<app>` at `$XDG_RUNTIME_DIR/doc`
    // inside the sandbox, so host opens must remap through `by-app/<app>`.
    let runtime = runtime?;
    let inside = path.strip_prefix(runtime.join("doc")).ok()?;
    let first = inside
        .components()
        .find(|component| !matches!(component, Component::CurDir))?;
    if first == Component::Normal(OsStr::new("by-app")) {
        return None;
    }
    Some((runtime.join("doc/by-app").join(app), inside.to_path_buf()))
}

fn open_shared_file_in(
    app: &str,
    path: &Path,
    home: Option<&Path>,
    runtime: Option<&Path>,
) -> io::Result<std::fs::File> {
    let (folder, inside) = resolve_shared_target(app, path, home, runtime)
        .ok_or_else(|| io::Error::other(format!("{} is not shared with {app}", path.display())))?;
    let file = open_beneath(&folder, &inside)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a file"));
    }
    Ok(file)
}

/// The host folders a Flatpak app's sandbox shares with the host.
#[must_use]
pub fn shared_folders(app: &str) -> Vec<PathBuf> {
    shared_folders_in(
        app,
        std::env::home_dir().as_deref(),
        meridian_dirs::runtime_dir().as_deref(),
    )
}

/// Opens a regular file inside one of the folders shared with Flatpak `app`
/// without following links or `..` outside that folder, verifying with `fstat`
/// on the opened descriptor.
///
/// # Errors
/// Returns an error if `path` is outside `app`'s shared folders, cannot be
/// opened safely beneath the shared root, or is not a regular file.
pub fn open_shared_file(app: &str, path: &Path) -> io::Result<std::fs::File> {
    open_shared_file_in(
        app,
        path,
        std::env::home_dir().as_deref(),
        meridian_dirs::runtime_dir().as_deref(),
    )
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

    #[test]
    fn document_portal_access_is_scoped_to_each_app() {
        let folders = shared_folders("org.example.Player");
        if let Some(runtime) = meridian_dirs::runtime_dir() {
            assert!(
                !folders.contains(&runtime.join("doc")),
                "shared_folders must not expose host document-portal root"
            );
            assert!(
                folders.contains(&runtime.join("doc/by-app/org.example.Player")),
                "shared_folders must scope document-portal root to by-app/<app>"
            );
        }
        for bad in ["", ".", "..", "../org.other.App", "org.example/sub"] {
            assert!(
                shared_folders(bad).is_empty(),
                "invalid app id {bad:?} must have no shared folders"
            );
        }
    }

    #[test]
    fn open_shared_file_enforces_per_app_document_portal_isolation() {
        let root = tempfile::tempdir().expect("temp root");
        let home = root.path().join("home");
        let runtime = root.path().join("runtime");

        let own_doc = runtime.join("doc/by-app/org.example.Player/doc-own");
        let other_doc = runtime.join("doc/by-app/org.other.App/doc-other");
        let host_other_doc = runtime.join("doc/doc-other");
        std::fs::create_dir_all(&own_doc).expect("own doc dir");
        std::fs::create_dir_all(&other_doc).expect("other doc dir");
        std::fs::create_dir_all(&host_other_doc).expect("host doc dir");

        std::fs::write(own_doc.join("cover.png"), b"own-cover").expect("own cover");
        std::fs::write(other_doc.join("secret.png"), b"other-secret").expect("other secret");
        std::fs::write(host_other_doc.join("secret.png"), b"other-secret").expect("host secret");
        std::os::unix::fs::symlink(other_doc.join("secret.png"), own_doc.join("escape.png"))
            .expect("escape symlink");

        let read = |app: &str, path: PathBuf| {
            open_shared_file_in(app, &path, Some(&home), Some(&runtime)).and_then(read_bounded)
        };

        assert_eq!(
            read("org.example.Player", runtime.join("doc/doc-own/cover.png"))
                .expect("remapped own document-portal file opens"),
            b"own-cover"
        );
        assert_eq!(
            read("org.example.Player", own_doc.join("cover.png"))
                .expect("direct by-app own document opens"),
            b"own-cover"
        );

        for forbidden in [
            runtime.join("doc/doc-other/secret.png"),
            other_doc.join("secret.png"),
            runtime.join("doc/./by-app/org.other.App/doc-other/secret.png"),
            runtime.join("doc/doc-own/../../org.other.App/doc-other/secret.png"),
            runtime.join("doc/doc-own/escape.png"),
        ] {
            assert!(
                read("org.example.Player", forbidden.clone()).is_err(),
                "must reject cross-app document path {}",
                forbidden.display()
            );
        }

        assert!(
            read("../org.other.App", runtime.join("doc/doc-other/secret.png")).is_err(),
            "must reject traversal app id"
        );
    }
}
