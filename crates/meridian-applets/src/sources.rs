//! Where applets that are programs are found besides the user's own
//! folder: git repositories and other folders, added in Settings.
//!
//! A repository is cloned into the user's cache and kept there at the
//! commit last offered; an applet enabled from it runs from a checkout of
//! the commit approved, in the user's state folder. Nothing is fetched but
//! when a source is added or updated, and git never asks for a password.

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::OsStr,
    path::{Path, PathBuf},
};

use futures_channel::oneshot;

use meridian_config::groups::{AppletSource, AppletSourceKind, Panel};

use crate::program;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Git,
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub name: String,
    pub kind: Kind,
    /// A repository's address, or a folder's path.
    pub location: String,
}

impl Source {
    /// Where its applets are offered from: a repository's clone, or the
    /// folder.
    pub fn folder(&self) -> PathBuf {
        match self.kind {
            Kind::Git => clone_folder(&self.name),
            Kind::Folder => PathBuf::from(&self.location),
        }
    }
}

/// The sources added, by name.
pub fn sources(panel: &Panel) -> Vec<Source> {
    panel
        .applet_sources
        .iter()
        .filter_map(|(name, source)| {
            if !is_name(name) {
                tracing::warn!("passing over the applet source named {name:?}");
                return None;
            }
            Some(Source {
                name: name.clone(),
                kind: match source.kind {
                    AppletSourceKind::Git => Kind::Git,
                    AppletSourceKind::Folder => Kind::Folder,
                },
                location: source.location.clone(),
            })
        })
        .collect()
}

/// Adds the source at `location`, named after its last part, and returns
/// it.
pub fn add(panel: &mut Panel, kind: Kind, location: &str) -> Source {
    let last = location
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or_default();
    let last = last.strip_suffix(".git").unwrap_or(last);
    let base: String = last
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || "-_.".contains(*character))
        .collect();
    let base = if base.is_empty() || base.starts_with('.') {
        "source".to_owned()
    } else {
        base
    };
    let taken =
        |name: &str| name == program::LOCAL_SOURCE || panel.applet_sources.contains_key(name);
    let mut name = base.clone();
    let mut number = 1;
    while taken(&name) {
        number += 1;
        name = format!("{base}-{number}");
    }
    let source = Source {
        name,
        kind,
        location: location.to_owned(),
    };
    panel.applet_sources.insert(
        source.name.clone(),
        AppletSource {
            kind: match kind {
                Kind::Git => AppletSourceKind::Git,
                Kind::Folder => AppletSourceKind::Folder,
            },
            location: source.location.clone(),
        },
    );
    source
}

/// Takes the source `name` away, with its applets; [`delete_fetched`]
/// then deletes what was fetched for it.
pub fn take_away(panel: &mut Panel, name: &str) {
    panel.applet_sources.remove(name);
    panel
        .enabled_applets
        .retain(|_, enabled| enabled.source != name);
}

/// Deletes what was fetched for the source `name`, once taken away.
pub async fn delete_fetched(name: &str) {
    if !is_name(name) {
        return;
    }
    delete(clone_folder(name)).await;
    delete(checkouts_folder(name)).await;
}

/// Deletes `folder` and what is in it, on a thread: a clone can be large.
pub async fn delete(folder: PathBuf) {
    let deleted = meridian_loop::off_thread(move || match std::fs::remove_dir_all(&folder) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("removing {}: {error}", folder.display()))
        }
        _ => Ok(()),
    })
    .await;
    if let Ok(Err(error)) = deleted {
        tracing::warn!("{error}");
    }
}

/// Whether `name` can name a source and its folders: letters, digits,
/// "-", "_" and ".", but first. Names are kept in the settings, where
/// anything can be written, and folders named after them are deleted.
pub fn is_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character))
}

/// Whether `commit` is a commit's whole id, as an applet's folder is named
/// after.
pub fn is_commit(commit: &str) -> bool {
    matches!(commit.len(), 40 | 64)
        && commit
            .chars()
            .all(|character| character.is_ascii_hexdigit())
}

/// Whether the repository at `url` comes over a connection that anyone on
/// the way can read and change.
pub fn is_unencrypted(url: &str) -> bool {
    let scheme = url
        .trim_start()
        .split_once("://")
        .map_or("", |(scheme, _)| scheme);
    scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("git")
}

/// Where the repository of the source `name` is cloned.
pub fn clone_folder(name: &str) -> PathBuf {
    meridian_dirs::cache_home()
        .join("meridian")
        .join("applets")
        .join(name)
}

fn checkouts_folder(name: &str) -> PathBuf {
    meridian_dirs::state_home()
        .join("meridian")
        .join("applets")
        .join(name)
}

/// Where applets of the source `name` approved at `commit` run from.
pub fn checkout_folder(name: &str, commit: &str) -> PathBuf {
    checkouts_folder(name).join(commit)
}

/// Deletes the checkouts no applet is enabled at and nothing runs from,
/// as `in_use` tells of each: those an update left behind, or one made to
/// look at an update not taken.
pub async fn remove_unused_checkouts(panel: Panel, in_use: impl Fn(&Path) -> bool) {
    let enabled = program::enabled(&panel);
    for source in sources(&panel) {
        if source.kind != Kind::Git {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(checkouts_folder(&source.name)) else {
            continue;
        };
        for entry in entries.flatten() {
            // Not one being made, whose name is not a commit's yet.
            let Some(commit) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let approved =
                (enabled.values()).any(|(from, at)| *from == source.name && *at == commit);
            if is_commit(&commit) && !approved && !in_use(&entry.path()) {
                delete(entry.path()).await;
            }
        }
    }
}

/// A commit, as an update lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    /// Its subject, cleaned for showing.
    pub subject: String,
}

/// What fetching a repository brought.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Update {
    /// The commits the clone has not, the newest first.
    pub commits: Vec<Commit>,
    /// The files they change, those that run first.
    pub files: Vec<ChangedFile>,
    /// Whether the commit the clone is at is gone from the repository's
    /// history: what was approved may have been changed under it.
    pub rewritten: bool,
}

/// A file an update changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangedFile {
    /// Its path in the repository, cleaned for showing.
    pub path: String,
    /// The lines added and removed; none for a file that is not text.
    pub lines: Option<(u64, u64)>,
    pub kind: FileKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileKind {
    /// An applet's manifest.
    Manifest,
    /// A file that can be run, before or after.
    Program,
    Other,
}

/// `text` without the control characters and the marks that turn text
/// around, which could make what is shown read otherwise than it is.
pub fn cleaned(text: &str) -> String {
    text.chars()
        .filter(|&character| {
            !character.is_control()
                && !matches!(
                    character,
                    '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
                )
        })
        .collect()
}

impl Commit {
    /// Its id, as short as people write one.
    pub fn short(id: &str) -> &str {
        id.get(..12).unwrap_or(id)
    }
}

/// Why a source was not fetched, cloned or moved.
#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    #[error("git: {0}")]
    Run(#[source] std::io::Error),
    /// The last line git wrote to say why, as it wrote it.
    #[error("{0}")]
    Git(String),
    #[error("{}: {source}", .path.display())]
    Folder {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{}: no commit checked out", .0.display())]
    NoCommit(PathBuf),
    #[error("{}: no folder to check out in", .0.display())]
    NoFolder(PathBuf),
    #[error("{}: not checked out", .0.display())]
    NotCheckedOut(PathBuf),
    #[error("invalid commit: {0}")]
    InvalidCommit(String),
}

fn validate_commit(commit: &str) -> Result<(), SourceError> {
    if is_commit(commit) {
        Ok(())
    } else {
        Err(SourceError::InvalidCommit(commit.to_owned()))
    }
}

#[derive(Clone, Copy)]
enum Transport {
    None,
    Remote,
    Local,
}

impl Transport {
    fn for_location(location: &str) -> Self {
        if is_local_repository(location) {
            Self::Local
        } else {
            Self::Remote
        }
    }

    const fn allowed_protocols(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Remote => "git:http:https:ssh",
            Self::Local => "file",
        }
    }
}

fn is_local_repository(location: &str) -> bool {
    Path::new(location).is_absolute()
        || location
            .split_once("://")
            .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("file"))
}

fn folder_error(path: &Path) -> impl FnOnce(std::io::Error) -> SourceError {
    let path = path.to_owned();
    |source| SourceError::Folder { path, source }
}

async fn git(folder: Option<&Path>, args: &[&OsStr]) -> Result<String, SourceError> {
    git_with(folder, Transport::None, args).await
}

async fn git_with(
    folder: Option<&Path>,
    transport: Transport,
    args: &[&OsStr],
) -> Result<String, SourceError> {
    let mut launcher = async_process::Command::new("git");
    launcher.env("GIT_TERMINAL_PROMPT", "0");
    launcher.env("GIT_ASKPASS", "");
    launcher.env_remove("SSH_ASKPASS");
    launcher.env("GIT_CONFIG_GLOBAL", "/dev/null");
    launcher.env("GIT_CONFIG_NOSYSTEM", "1");
    // A remote that stops sending ends the fetch; one that is slow but
    // sends goes on, however long it takes.
    launcher.env("GIT_HTTP_LOW_SPEED_LIMIT", "1000");
    launcher.env("GIT_HTTP_LOW_SPEED_TIME", "30");
    launcher.env(
        "GIT_SSH_COMMAND",
        "ssh -o BatchMode=yes -o ConnectTimeout=15 -o ServerAliveInterval=15 \
         -o ServerAliveCountMax=4",
    );
    // Nothing that runs a command of the address, as ext:: does, and file:
    // only where the source itself is local.
    launcher.env("GIT_ALLOW_PROTOCOL", transport.allowed_protocols());
    // What is fetched is only what the commit holds, from where it was
    // fetched.
    launcher.env("GIT_LFS_SKIP_SMUDGE", "1");
    if let Some(folder) = folder {
        launcher.current_dir(folder);
    }
    let command = [
        // A link checked out could point out of what was approved: it is
        // checked out as a file holding where it points.
        OsStr::new("-c"),
        OsStr::new("core.symlinks=false"),
        // Programs the user's configuration names for their own
        // repositories are not run on these.
        OsStr::new("-c"),
        OsStr::new("core.hooksPath=/dev/null"),
        OsStr::new("-c"),
        OsStr::new("core.fsmonitor=false"),
        OsStr::new("-c"),
        OsStr::new("submodule.recurse=false"),
        OsStr::new("-c"),
        OsStr::new("core.attributesFile=/dev/null"),
    ];
    // Read as bytes: `-z` lists end each path with a NUL, where a C string
    // would end, and a path need not be UTF-8.
    let output = launcher
        .args(command)
        .args(args)
        .output()
        .await
        .map_err(SourceError::Run)?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&output.stderr);
        Err(SourceError::Git(
            err.lines()
                .rfind(|line| !line.trim().is_empty())
                .unwrap_or("git failed")
                .to_owned(),
        ))
    }
}

/// Clones the repository at `url` into `into`, and returns the commit it
/// is at.
///
/// # Errors
/// What git says when it cannot.
pub async fn clone(url: &str, into: &Path) -> Result<String, SourceError> {
    if let Some(parent) = into.parent() {
        std::fs::create_dir_all(parent).map_err(folder_error(parent))?;
    }
    git_with(
        None,
        Transport::for_location(url),
        &[
            "clone".as_ref(),
            "--quiet".as_ref(),
            "--".as_ref(),
            url.as_ref(),
            into.as_os_str(),
        ],
    )
    .await?;
    git(
        Some(into),
        &["checkout".as_ref(), "--quiet".as_ref(), "--detach".as_ref()],
    )
    .await?;
    head(into).ok_or_else(|| SourceError::NoCommit(into.to_owned()))
}

/// The commit the clone at `repository` is at.
pub fn head(repository: &Path) -> Option<String> {
    let head = std::fs::read_to_string(repository.join(".git").join("HEAD")).ok()?;
    let head = head.trim();
    (head.len() >= 40 && head.chars().all(|character| character.is_ascii_hexdigit()))
        .then(|| head.to_owned())
}

async fn origin_transport(repository: &Path) -> Result<Transport, SourceError> {
    let origin = git(
        Some(repository),
        &["remote".as_ref(), "get-url".as_ref(), "origin".as_ref()],
    )
    .await?;
    Ok(Transport::for_location(
        origin.trim_end_matches(['\r', '\n']),
    ))
}

fn parse_commits(log: &str) -> Vec<Commit> {
    log.lines()
        .filter_map(|line| {
            let (id, subject) = line.split_once('\t')?;
            Some(Commit {
                id: id.to_owned(),
                subject: cleaned(subject),
            })
        })
        .collect()
}

/// Fetches what is new for the clone at `repository`, and tells what it
/// brings.
///
/// # Errors
/// What git says when it cannot.
pub async fn fetch(repository: &Path) -> Result<Update, SourceError> {
    let transport = origin_transport(repository).await?;
    git_with(
        Some(repository),
        transport,
        &[
            "fetch".as_ref(),
            "--quiet".as_ref(),
            "--".as_ref(),
            "origin".as_ref(),
        ],
    )
    .await?;
    let log = git(
        Some(repository),
        &[
            "log".as_ref(),
            "--format=%H%x09%s".as_ref(),
            "HEAD..origin/HEAD".as_ref(),
            "--".as_ref(),
        ],
    )
    .await?;
    let commits = parse_commits(&log);
    let Some(newest) = commits.first() else {
        return Ok(Update::default());
    };
    let newest = newest.id.clone();
    let files = changed_files(repository, &newest).await?;
    let left_behind = git(
        Some(repository),
        &[
            "rev-list".as_ref(),
            "--count".as_ref(),
            format!("{newest}..HEAD").as_ref(),
            "--".as_ref(),
        ],
    )
    .await?;
    Ok(Update {
        commits,
        files,
        rewritten: left_behind.trim() != "0",
    })
}

async fn changed_files(repository: &Path, commit: &str) -> Result<Vec<ChangedFile>, SourceError> {
    validate_commit(commit)?;
    let between = |format: &'static str| {
        [
            "diff".as_ref(),
            format.as_ref(),
            "-z".as_ref(),
            "--no-renames".as_ref(),
            "--no-ext-diff".as_ref(),
            "--no-textconv".as_ref(),
            "HEAD".as_ref(),
            OsStr::new(commit),
            "--".as_ref(),
        ]
    };
    let lines = git(Some(repository), &between("--numstat")).await?;
    let modes = git(Some(repository), &between("--raw")).await?;
    // Each file is "ADDED\tREMOVED\tPATH", NUL ended, with "-" for a file
    // that is not text.
    let mut counted: HashMap<&str, Option<(u64, u64)>> = HashMap::new();
    for entry in lines.split('\0') {
        let mut parts = entry.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        counted.insert(path, added.parse().ok().zip(removed.parse().ok()));
    }
    // Each file is ":OLD NEW OLD_ID NEW_ID STATUS", NUL, then its path.
    let mut files: Vec<ChangedFile> = Vec::new();
    let mut entries = modes.split('\0');
    while let (Some(described), Some(path)) = (entries.next(), entries.next()) {
        let runs = (described.trim_start_matches(':').split(' '))
            .take(2)
            .any(|mode| mode == "100755");
        let manifest = Path::new(path).file_name() == Some(OsStr::new(program::MANIFEST));
        files.push(ChangedFile {
            path: cleaned(path),
            lines: counted.get(path).copied().flatten(),
            kind: if manifest {
                FileKind::Manifest
            } else if runs {
                FileKind::Program
            } else {
                FileKind::Other
            },
        });
    }
    files.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.path.cmp(&b.path)));
    Ok(files)
}

/// The whole difference between the clone at `repository` and `commit`,
/// as a patch.
///
/// # Errors
/// What git says when it cannot.
pub async fn changes(repository: &Path, commit: &str) -> Result<String, SourceError> {
    validate_commit(commit)?;
    git(
        Some(repository),
        &[
            "diff".as_ref(),
            "--no-color".as_ref(),
            "--no-ext-diff".as_ref(),
            "--no-textconv".as_ref(),
            "HEAD".as_ref(),
            commit.as_ref(),
            "--".as_ref(),
        ],
    )
    .await
}

/// Moves the clone at `repository` to `commit`, one it has fetched.
///
/// # Errors
/// What git says when it cannot.
pub async fn move_to(repository: &Path, commit: &str) -> Result<(), SourceError> {
    validate_commit(commit)?;
    git(
        Some(repository),
        &[
            "checkout".as_ref(),
            "--quiet".as_ref(),
            "--detach".as_ref(),
            commit.as_ref(),
        ],
    )
    .await
    .map(drop)
}

thread_local! {
    static CHECKING_OUT: RefCell<HashMap<PathBuf, Vec<oneshot::Sender<()>>>> =
        RefCell::default();
}

struct Making(PathBuf);

impl Drop for Making {
    fn drop(&mut self) {
        let waiting = CHECKING_OUT.with_borrow_mut(|making| making.remove(&self.0));
        for told in waiting.unwrap_or_default() {
            let _ = told.send(());
        }
    }
}

async fn clone_detached(repository: &Path, commit: &str, into: &Path) -> Result<(), SourceError> {
    let parent = into
        .parent()
        .ok_or_else(|| SourceError::NoFolder(into.to_owned()))?;
    std::fs::create_dir_all(parent).map_err(folder_error(parent))?;
    // Removed by itself where the clone or checkout fails.
    let prefix = into
        .file_name()
        .map(|name| format!(".{}.", name.to_string_lossy()))
        .unwrap_or_default();
    let part = tempfile::Builder::new()
        .prefix(&prefix)
        .tempdir_in(parent)
        .map_err(folder_error(parent))?;
    git_with(
        None,
        Transport::Local,
        &[
            "clone".as_ref(),
            "--quiet".as_ref(),
            "--no-checkout".as_ref(),
            "--".as_ref(),
            repository.as_os_str(),
            part.path().as_os_str(),
        ],
    )
    .await?;
    move_to(part.path(), commit).await?;
    match std::fs::rename(part.path(), into) {
        Ok(()) => {
            let _ = part.keep();
            Ok(())
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::DirectoryNotEmpty
            ) && into.is_dir() =>
        {
            Ok(())
        }
        Err(error) => Err(folder_error(into)(error)),
    }
}

/// Checks `commit` of the clone at `repository` out into `into`, unless
/// it is there already. One asked for while it is being made waits for
/// it, as both would make it in the same place.
///
/// # Errors
/// What git says when it cannot.
pub async fn check_out(repository: &Path, commit: &str, into: &Path) -> Result<(), SourceError> {
    validate_commit(commit)?;
    if into.is_dir() {
        return Ok(());
    }
    let waiting = CHECKING_OUT.with_borrow_mut(|making| {
        if let Some(waiting) = making.get_mut(into) {
            let (told, done) = oneshot::channel();
            waiting.push(told);
            Some(done)
        } else {
            making.insert(into.to_owned(), Vec::new());
            None
        }
    });
    if let Some(done) = waiting {
        let _ = done.await;
        return if into.is_dir() {
            Ok(())
        } else {
            Err(SourceError::NotCheckedOut(into.to_owned()))
        };
    }
    let _making = Making(into.to_owned());
    clone_detached(repository, commit, into).await
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    fn run(folder: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.name=A", "-c", "user.email=a@example.org"])
            .args(args)
            .current_dir(folder)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?}");
    }

    fn commit(repository: &Path, name: &str) {
        std::fs::write(
            repository.join("applet.ini"),
            format!("[Applet]\nId=someone/x\nName={name}\nExec=run\n"),
        )
        .expect("the manifest");
        run(repository, &["add", "."]);
        run(repository, &["commit", "--quiet", "-m", name]);
    }

    #[test]
    fn a_repository_cloned_checked_out_and_updated() {
        let folder = tempfile::tempdir().expect("a folder");
        let origin = folder.path().join("origin");
        std::fs::create_dir(&origin).expect("the origin");
        run(&origin, &["init", "--quiet"]);
        commit(&origin, "First");
        let clone_into = folder.path().join("clone");
        let first =
            zbus::block_on(clone(origin.to_str().expect("a path"), &clone_into)).expect("a clone");
        assert_eq!(head(&clone_into).as_deref(), Some(first.as_str()));
        assert_eq!(
            zbus::block_on(fetch(&clone_into)).expect("a fetch"),
            Update::default()
        );

        let approved = folder.path().join("checkouts").join(&first);
        zbus::block_on(check_out(&clone_into, &first, &approved)).expect("a checkout");
        let manifest = program::Manifest::read(&approved).expect("its manifest");
        assert_eq!(manifest.name, "First");

        commit(&origin, "Second");
        let new = zbus::block_on(fetch(&clone_into)).expect("a fetch").commits;
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].subject, "Second");
        assert_eq!(head(&clone_into).as_deref(), Some(first.as_str()));
        zbus::block_on(move_to(&clone_into, &new[0].id)).expect("the update");
        assert_eq!(head(&clone_into).as_deref(), Some(new[0].id.as_str()));
        assert_eq!(
            program::Manifest::read(&approved)
                .expect("its manifest")
                .name,
            "First"
        );
    }

    #[test]
    fn a_link_in_a_repository_is_checked_out_as_a_file() {
        let folder = tempfile::tempdir().expect("a folder");
        let origin = folder.path().join("origin");
        std::fs::create_dir(&origin).expect("the origin");
        run(&origin, &["init", "--quiet"]);
        std::os::unix::fs::symlink("/bin/true", origin.join("run")).expect("a link");
        commit(&origin, "Linked");
        let clone_into = folder.path().join("clone");
        let first =
            zbus::block_on(clone(origin.to_str().expect("a path"), &clone_into)).expect("a clone");
        let approved = folder.path().join("checkouts").join(&first);
        zbus::block_on(check_out(&clone_into, &first, &approved)).expect("a checkout");
        for checked_out in [clone_into.join("run"), approved.join("run")] {
            let kind = std::fs::symlink_metadata(&checked_out).expect("the program");
            assert!(kind.is_file(), "{}", checked_out.display());
        }
    }

    #[test]
    fn an_update_tells_what_it_changes() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().expect("a folder");
        let origin = folder.path().join("origin");
        std::fs::create_dir(&origin).expect("the origin");
        run(&origin, &["init", "--quiet"]);
        std::fs::write(origin.join("run"), "#!/bin/sh\n").expect("the program");
        std::fs::set_permissions(origin.join("run"), std::fs::Permissions::from_mode(0o755))
            .expect("its mode");
        commit(&origin, "First");
        let clone_into = folder.path().join("clone");
        zbus::block_on(clone(origin.to_str().expect("a path"), &clone_into)).expect("a clone");

        std::fs::write(origin.join("run"), "#!/bin/sh\necho\necho\n").expect("the program");
        std::fs::write(origin.join("logo.png"), [0, 159, 146, 150]).expect("a picture");
        std::fs::write(origin.join("README"), "Weather\n").expect("a readme");
        run(&origin, &["add", "."]);
        run(
            &origin,
            &["commit", "--quiet", "-m", "Faster \u{202E}txt.exe\u{1b}[2J"],
        );
        let update = zbus::block_on(fetch(&clone_into)).expect("a fetch");
        assert_eq!(update.commits[0].subject, "Faster txt.exe[2J");
        let file = |path: &str, lines, kind| ChangedFile {
            path: path.to_owned(),
            lines,
            kind,
        };
        assert_eq!(
            update.files,
            [
                file("run", Some((2, 0)), FileKind::Program),
                file("README", Some((1, 0)), FileKind::Other),
                file("logo.png", None, FileKind::Other),
            ]
        );
        assert!(!update.rewritten);
        let newest = &update.commits[0].id;
        let changes = zbus::block_on(changes(&clone_into, newest)).expect("the changes");
        assert!(changes.contains("+Weather"), "{changes}");

        zbus::block_on(move_to(&clone_into, newest)).expect("the update");
        commit(&origin, "Second");
        run(
            &origin,
            &["commit", "--quiet", "--amend", "-m", "Second, again"],
        );
        run(&origin, &["reset", "--quiet", "--hard", "HEAD~2"]);
        commit(&origin, "Third");
        let update = zbus::block_on(fetch(&clone_into)).expect("a fetch");
        assert_eq!(
            update.files[0],
            file("applet.ini", Some((1, 1)), FileKind::Manifest)
        );
        assert!(update.rewritten);
    }

    #[test]
    fn git_runs_no_hook_or_monitor_it_is_set_to() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().expect("a folder");
        let origin = folder.path().join("origin");
        std::fs::create_dir(&origin).expect("the origin");
        run(&origin, &["init", "--quiet"]);
        commit(&origin, "First");
        let clone_into = folder.path().join("clone");
        zbus::block_on(clone(origin.to_str().expect("a path"), &clone_into)).expect("a clone");
        commit(&origin, "Second");
        let new = zbus::block_on(fetch(&clone_into)).expect("a fetch").commits;

        let ran = folder.path().join("ran");
        let hooks = folder.path().join("hooks");
        std::fs::create_dir(&hooks).expect("the hooks");
        let monitor = folder.path().join("monitor");
        for (program, name) in [
            (hooks.join("post-checkout"), "hook"),
            (monitor.clone(), "monitor"),
        ] {
            std::fs::write(
                &program,
                format!("#!/bin/sh\necho {name} >> '{}'\n", ran.display()),
            )
            .expect("the program");
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
                .expect("its mode");
        }
        let (hooks, monitor) = (
            hooks.to_str().expect("a path"),
            monitor.to_str().expect("a path"),
        );
        run(&clone_into, &["config", "core.hooksPath", hooks]);
        run(&clone_into, &["config", "core.fsmonitor", monitor]);
        zbus::block_on(move_to(&clone_into, &new[0].id)).expect("the update");
        assert_eq!(std::fs::read_to_string(&ran).unwrap_or_default(), "");
    }

    #[test]
    fn a_remote_that_never_answers_is_given_up() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("its address").port();
        let folder = tempfile::tempdir().expect("a folder");
        let into = folder.path().join("clone");
        let (sender, cloned) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let url = format!("http://127.0.0.1:{port}/applets");
            let _ = sender.send(zbus::block_on(clone(&url, &into)).is_err());
        });
        let given_up = cloned.recv_timeout(std::time::Duration::from_mins(1));
        assert_eq!(given_up.ok(), Some(true));
        drop(listener);
    }

    #[test]
    fn a_name_or_commit_that_could_lead_out_of_its_folder_is_none() {
        for name in ["weather", "weather-2", "a.b_c"] {
            assert!(is_name(name), "{name}");
        }
        for name in ["", ".", "..", ".hidden", "a/b", "a b"] {
            assert!(!is_name(name), "{name}");
        }
        assert!(is_commit(&"a1".repeat(20)));
        assert!(is_commit(&"0f".repeat(32)));
        for commit in [
            "",
            "..",
            "a1b2",
            &"g".repeat(40),
            &format!("../{}", "a".repeat(37)),
        ] {
            assert!(!is_commit(commit), "{commit}");
        }
    }

    #[test]
    fn a_repository_over_plain_http_or_git_is_unencrypted() {
        for url in [
            "http://example.org/a",
            "HTTP://example.org/a",
            "git://example.org/a",
        ] {
            assert!(is_unencrypted(url), "{url}");
        }
        for url in [
            "https://example.org/a",
            "ssh://example.org/a",
            "git@example.org:a",
            "/home/someone/a",
            "file:///home/someone/a",
        ] {
            assert!(!is_unencrypted(url), "{url}");
        }
    }

    #[test]
    fn a_repository_that_is_not_there() {
        let folder = tempfile::tempdir().expect("a folder");
        let missing = folder.path().join("missing");
        let result = zbus::block_on(clone(
            missing.to_str().expect("a path"),
            &folder.path().join("clone"),
        ));
        assert!(result.is_err());
    }

    fn cloned_repo(root: &Path) -> (PathBuf, String) {
        let origin = root.join("origin");
        std::fs::create_dir(&origin).expect("the origin");
        run(&origin, &["init", "--quiet"]);
        commit(&origin, "First");
        let clone_into = root.join("clone");
        let first =
            zbus::block_on(clone(origin.to_str().expect("a path"), &clone_into)).expect("a clone");
        (clone_into, first)
    }

    #[test]
    fn a_checkout_succeeds_when_another_process_populates_the_target_first() {
        use std::task::{Context, Waker};

        let folder = tempfile::tempdir().expect("a folder");
        let (clone_into, first) = cloned_repo(folder.path());
        let prebuilt = folder.path().join("prebuilt");
        zbus::block_on(check_out(&clone_into, &first, &prebuilt)).expect("prebuilt checkout");

        let checkouts = folder.path().join("checkouts");
        let approved = checkouts.join(&first);
        let mut checkout = std::pin::pin!(check_out(&clone_into, &first, &approved));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(checkout.as_mut().poll(&mut cx).is_pending());

        std::fs::rename(&prebuilt, &approved).expect("peer publishes checkout");
        zbus::block_on(checkout).expect("concurrent checkout succeeds once target exists");
        assert_eq!(
            program::Manifest::read(&approved)
                .expect("its manifest")
                .name,
            "First"
        );
        assert_eq!(
            std::fs::read_dir(&checkouts)
                .expect("checkouts dir")
                .count(),
            1
        );
    }

    #[test]
    fn a_checkout_still_fails_when_a_file_occupies_the_target_path() {
        let folder = tempfile::tempdir().expect("a folder");
        let (clone_into, first) = cloned_repo(folder.path());
        let checkouts = folder.path().join("checkouts");
        std::fs::create_dir(&checkouts).expect("checkouts dir");
        let approved = checkouts.join(&first);
        std::fs::write(&approved, b"not a directory").expect("blocking file");

        let error = zbus::block_on(check_out(&clone_into, &first, &approved))
            .expect_err("file at target path must fail");
        assert!(matches!(error, SourceError::Folder { .. }), "{error}");
        assert_eq!(
            std::fs::read_dir(&checkouts)
                .expect("checkouts dir")
                .count(),
            1
        );
    }

    #[test]
    fn invalid_commit_arguments_are_rejected() {
        let folder = tempfile::tempdir().expect("a folder");
        let (clone_into, _first) = cloned_repo(folder.path());

        let changes_out = folder.path().join("changes-out");
        let changes_flag = format!("--output={}", changes_out.display());
        assert!(matches!(
            zbus::block_on(changes(&clone_into, &changes_flag)),
            Err(SourceError::InvalidCommit(_))
        ));
        assert!(!changes_out.exists());

        let files_out = folder.path().join("files-out");
        let files_flag = format!("--output={}", files_out.display());
        assert!(matches!(
            zbus::block_on(changed_files(&clone_into, &files_flag)),
            Err(SourceError::InvalidCommit(_))
        ));
        assert!(!files_out.exists());

        assert!(matches!(
            zbus::block_on(move_to(&clone_into, "HEAD")),
            Err(SourceError::InvalidCommit(_))
        ));
        assert!(matches!(
            zbus::block_on(move_to(&clone_into, "--detach")),
            Err(SourceError::InvalidCommit(_))
        ));

        let target = folder.path().join("bad-checkout");
        assert!(matches!(
            zbus::block_on(check_out(&clone_into, "HEAD", &target)),
            Err(SourceError::InvalidCommit(_))
        ));
        assert!(!target.exists());
    }

    #[test]
    fn check_out_treats_flag_like_repository_as_path() {
        let folder = tempfile::tempdir().expect("a folder");
        let (_clone_into, first) = cloned_repo(folder.path());
        let target = folder.path().join("target");

        let error = zbus::block_on(check_out(Path::new("--upload-pack=false"), &first, &target))
            .expect_err("missing repository must fail");
        assert!(error.to_string().contains("--upload-pack=false"), "{error}");
    }

    #[test]
    fn git_isolates_config_and_blocks_file_protocol_by_default() {
        let folder = tempfile::tempdir().expect("a folder");
        let origin = folder.path().join("origin");
        std::fs::create_dir(&origin).expect("the origin");
        run(&origin, &["init", "--quiet"]);
        commit(&origin, "First");

        let recurse = zbus::block_on(git(
            None,
            &[
                "config".as_ref(),
                "--get".as_ref(),
                "submodule.recurse".as_ref(),
            ],
        ))
        .expect("submodule.recurse is configured");
        assert_eq!(recurse.trim(), "false");

        let attributes = zbus::block_on(git(
            None,
            &[
                "config".as_ref(),
                "--get".as_ref(),
                "core.attributesFile".as_ref(),
            ],
        ))
        .expect("core.attributesFile is configured");
        assert_eq!(attributes.trim(), "/dev/null");

        let env = zbus::block_on(git(
            None,
            &[
                "-c".as_ref(),
                "alias.envcheck=!printf '%s|%s|%s' \"$GIT_CONFIG_GLOBAL\" \"$GIT_CONFIG_NOSYSTEM\" \"$GIT_ALLOW_PROTOCOL\""
                    .as_ref(),
                "envcheck".as_ref(),
            ],
        ))
        .expect("git env check runs");
        let mut parts = env.split('|');
        assert_eq!(parts.next(), Some("/dev/null"));
        assert_eq!(parts.next(), Some("1"));
        let protocols = parts.next().expect("GIT_ALLOW_PROTOCOL is set");
        assert!(
            !protocols.split(':').any(|protocol| protocol == "file"),
            "default git allows file protocol: {protocols}"
        );

        let error = zbus::block_on(git(
            None,
            &["ls-remote".as_ref(), "--".as_ref(), origin.as_os_str()],
        ))
        .expect_err("default git must reject file transport");
        assert!(error.to_string().contains("not allowed"), "{error}");

        let remote_error = zbus::block_on(git_with(
            None,
            Transport::Remote,
            &["ls-remote".as_ref(), "--".as_ref(), origin.as_os_str()],
        ))
        .expect_err("remote transport must reject file protocol");
        assert!(
            remote_error.to_string().contains("not allowed"),
            "{remote_error}"
        );
    }

    #[test]
    fn local_repository_classification_matches_only_local_locations() {
        for location in [
            "/home/someone/a",
            "file:///home/someone/a",
            "FILE:///home/someone/a",
        ] {
            assert!(is_local_repository(location), "{location}");
        }
        for location in [
            "https://example.org/a",
            "http://example.org/a",
            "ssh://example.org/a",
            "git://example.org/a",
            "git@example.org:a",
            "ext::sh -c id",
            " file:///home/someone/a",
            "--upload-pack=false",
        ] {
            assert!(!is_local_repository(location), "{location}");
        }
    }
}
