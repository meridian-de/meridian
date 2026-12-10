//! Where applets are found besides the user's own folder: repositories and
//! folders added, a repository updated only when asked and the commits it
//! brings approved.

use meridian_locale::tr;
use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

use meridian_applets::{
    program,
    sources::{self, Commit, FileKind, Kind, Source, SourceError, Update},
};
use meridian_config::groups;
use meridian_toolkit::{
    Answer, Sender, Side, View, Widget, WidgetLayout, card_list, icon, list_row, popover_menu,
    section, spinner,
};

use crate::{
    applets::{self, flat_button},
    config,
    rows::row_button,
    window::{Asked, Message as Shown, Reply, Ui},
};
use meridian_toolkit::files;

const LISTED: usize = 20;
const LISTED_FILES: usize = 50;
const MENU: &str = "add-source";

#[derive(Clone)]
pub enum Message {
    AddRepository,
    Added(String),
    AddUnencrypted(String),
    AddFolder,
    Fetching(String, bool),
    Update(String),
    ShowChanges(String, String),
    MoveTo(String, String),
    Remove(String),
    RemoveNow(String),
}

pub struct Sources {
    sender: Sender<Shown>,
    fetching: Vec<String>,
}

impl Sources {
    pub fn new(sender: &Sender<Shown>) -> Self {
        Self {
            sender: sender.clone(),
            fetching: Vec::new(),
        }
    }

    pub fn update(&mut self, ui: &Ui, message: &Shown) {
        let Shown::Sources(message) = message else {
            return;
        };
        match message {
            Message::AddRepository => {
                let add = Reply::with_text(tr!("add"), Answer::Suggested, |url| {
                    Shown::Sources(Message::Added(url.to_owned()))
                });
                let mut asked = Asked::new(
                    tr!("add-git-repository"),
                    tr!("the-applets-in-it-are-offered"),
                    vec![Reply::close(tr!("cancel")), add],
                );
                asked.field = Some("https://…".to_owned());
                self.sender.send(Shown::Ask(Rc::new(asked)));
            }
            Message::Added(url) if sources::is_unencrypted(url) => {
                self.sender.send(Shown::Ask(Rc::new(Asked::new(
                    tr!("add-an-unencrypted-repository"),
                    tr!("applets-from-address-come-over-a", address = url),
                    vec![
                        Reply::close(tr!("cancel")),
                        Reply::new(
                            tr!("add-anyway"),
                            Answer::Destructive,
                            Shown::Sources(Message::AddUnencrypted(url.clone())),
                        ),
                    ],
                ))));
            }
            Message::Added(url) | Message::AddUnencrypted(url) => self.add_repository(url),
            Message::AddFolder => self.add_folder(),
            Message::Fetching(name, fetching) => {
                self.fetching.retain(|kept| kept != name);
                if *fetching {
                    self.fetching.push(name.clone());
                }
            }
            Message::Update(name) => {
                if let Some(source) = sources::sources(&config::get())
                    .into_iter()
                    .find(|source| source.name == *name)
                {
                    self.update_source(source);
                }
            }
            Message::ShowChanges(name, commit) => self.show_changes(ui, name, commit),
            Message::MoveTo(name, commit) => self.move_to(name, commit),
            Message::Remove(name) => self.sender.send(Shown::Ask(Rc::new(Asked::new(
                tr!("remove-source", source = name),
                tr!("its-applets-stop-running-and-what"),
                vec![
                    Reply::close(tr!("cancel")),
                    Reply::new(
                        tr!("remove"),
                        Answer::Destructive,
                        Shown::Sources(Message::RemoveNow(name.clone())),
                    ),
                ],
            )))),
            Message::RemoveNow(name) => {
                let (sender, name) = (self.sender.clone(), name.clone());
                meridian_loop::spawn(async move {
                    remove_source(&name).await;
                    looked_again(&sender);
                });
            }
        }
    }

    fn add_folder(&self) {
        let sender = self.sender.clone();
        meridian_loop::spawn(async move {
            let chosen = files::open(files::Asked {
                title: &tr!("add-folder"),
                folder: true,
                multiple: false,
                filters: &[],
            })
            .await;
            match chosen {
                Ok(paths) => {
                    if let Some(path) = paths.first() {
                        let location = path.display().to_string();
                        config::change::<groups::Panel>(move |panel| {
                            sources::add(panel, Kind::Folder, &location);
                        });
                        sender.send(Shown::Refresh);
                    }
                }
                Err(error) => tracing::warn!("no folder chosen: {error}"),
            }
        });
    }

    fn add_repository(&self, url: &str) {
        let mut panel = config::get::<groups::Panel>();
        let source = sources::add(&mut panel, Kind::Git, url);
        let Some(kept) = panel.applet_sources.remove(&source.name) else {
            return;
        };
        let name = source.name.clone();
        config::change::<groups::Panel>(move |panel| {
            panel.applet_sources.insert(name, kept);
        });
        let (sender, url) = (self.sender.clone(), url.to_owned());
        meridian_loop::spawn(async move {
            let folder = sources::clone_folder(&source.name);
            sender.send(Shown::Sources(Message::Fetching(source.name.clone(), true)));
            // Left from a source of the name removed while it was fetched.
            sources::delete(folder.clone()).await;
            let cloned = sources::clone(&url, &folder).await;
            sender.send(Shown::Sources(Message::Fetching(
                source.name.clone(),
                false,
            )));
            looked_again(&sender);
            if let Err(error) = cloned {
                remove_source(&source.name).await;
                sender.send(Shown::Ask(Rc::new(Asked::failure(
                    tr!("could-not-add-the-repository"),
                    error.to_string(),
                ))));
            }
        });
    }

    fn update_source(&self, source: Source) {
        let sender = self.sender.clone();
        meridian_loop::spawn(async move {
            let folder = sources::clone_folder(&source.name);
            sender.send(Shown::Sources(Message::Fetching(source.name.clone(), true)));
            let fetched = if sources::head(&folder).is_some() {
                match sources::fetch(&folder).await {
                    Ok(update) => match update.commits.first() {
                        Some(newest) => left_out(&source.name, &folder, &newest.id)
                            .await
                            .map(|left| (update, left)),
                        None => Ok((update, Vec::new())),
                    },
                    Err(error) => Err(error),
                }
            } else {
                sources::delete(folder.clone()).await;
                let cloned = sources::clone(&source.location, &folder).await;
                looked_again(&sender);
                cloned.map(|_| (Update::default(), Vec::new()))
            };
            sender.send(Shown::Sources(Message::Fetching(
                source.name.clone(),
                false,
            )));
            let failed = || tr!("could-not-update-source", source = &source.name);
            let asked = match fetched {
                Err(error) => Asked::failure(failed(), error.to_string()),
                Ok((update, left)) => match update.commits.first() {
                    None => Asked::new(
                        tr!("source-is-up-to-date", source = &source.name),
                        "",
                        vec![Reply::close(tr!("close"))],
                    ),
                    Some(newest) => update_question(&source.name, &newest.id, &update, &left),
                },
            };
            sender.send(Shown::Ask(Rc::new(asked)));
        });
    }

    fn show_changes(&self, ui: &Ui, name: &str, commit: &str) {
        let sender = self.sender.clone();
        let (name, commit) = (name.to_owned(), commit.to_owned());
        let into = meridian_dirs::runtime_dir()
            .unwrap_or_else(meridian_dirs::cache_home)
            .join("meridian-settings");
        let path = into.join(format!("{name}-{}.diff", Commit::short(&commit)));
        let Some(opened) = ui
            .display()
            .map(|display| display.open_uri(&meridian_desktop::exec::uri_of_path(&path)))
        else {
            return;
        };
        meridian_loop::spawn(async move {
            let shown = async {
                let changes = sources::changes(&sources::clone_folder(&name), &commit).await?;
                write_diff_file(path, changes).await?;
                opened.await.map_err(ShowError::Open)
            };
            if let Err(error) = shown.await {
                let message = match error {
                    ShowError::Folder(io_error) => {
                        tr!("could-not-save-changes", error = &io_error.to_string())
                    }
                    other => other.to_string(),
                };
                sender.send(Shown::Ask(Rc::new(Asked::failure(
                    tr!("could-not-show-the-changes"),
                    message,
                ))));
            }
        });
    }

    fn move_to(&self, name: &str, commit: &str) {
        let sender = self.sender.clone();
        let (name, commit) = (name.to_owned(), commit.to_owned());
        meridian_loop::spawn(async move {
            let folder = sources::clone_folder(&name);
            if let Err(error) = move_source(&name, &folder, &commit).await {
                sender.send(Shown::Ask(Rc::new(Asked::failure(
                    tr!("could-not-update-source", source = &name),
                    error.to_string(),
                ))));
            }
            looked_again(&sender);
        });
    }

    pub fn group(&self, ui: &Ui) -> View<Shown> {
        let rows: Vec<View<Shown>> = sources::sources(&config::get())
            .into_iter()
            .map(|source| {
                let fetching = self.fetching.contains(&source.name);
                let mut suffixes = Vec::new();
                if fetching {
                    suffixes.push(spinner().min_size(16.0, 16.0));
                } else if source.kind == Kind::Git {
                    suffixes.push(row_button(
                        "view-refresh-symbolic",
                        &tr!("update"),
                        Shown::Sources(Message::Update(source.name.clone())),
                    ));
                }
                suffixes.push(row_button(
                    "user-trash-symbolic",
                    &tr!("remove"),
                    Shown::Sources(Message::Remove(source.name.clone())),
                ));
                let kind = match source.kind {
                    Kind::Git => "folder-remote-symbolic",
                    Kind::Folder => "folder-symbolic",
                };
                let subtitle = if fetching {
                    tr!("fetching")
                } else {
                    source.location.clone()
                };
                list_row(source.name.clone())
                    .subtitle(subtitle)
                    .prefix(icon(kind, 16.0))
                    .suffixes(suffixes)
                    .key(source.name)
            })
            .map(Into::into)
            .collect();
        let mut add = flat_button(
            Some("list-add-symbolic"),
            None,
            &tr!("add-source"),
            Shown::Open(MENU.to_owned()),
        );
        if ui.is_open(MENU) {
            add = add
                .popover(
                    Side::Bottom,
                    popover_menu([
                        (
                            tr!("add-git-repository-2"),
                            Shown::Both(Rc::from([
                                Shown::Dismiss,
                                Shown::Sources(Message::AddRepository),
                            ])),
                        ),
                        (
                            tr!("add-folder-2"),
                            Shown::Both(Rc::from([
                                Shown::Dismiss,
                                Shown::Sources(Message::AddFolder),
                            ])),
                        ),
                    ]),
                )
                .on_popover_dismissed(Shown::Dismiss);
        }
        section(tr!("sources"))
            .description(tr!("where-applets-are-found-besides-the"))
            .suffix(add.key("add-source"))
            .contents((!rows.is_empty()).then(|| card_list(rows)))
            .key("sources")
            .into()
    }
}

fn looked_again(sender: &Sender<Shown>) {
    for owner in [applets::Owner::Panel, applets::Owner::Dock] {
        sender.send(Shown::Applets(owner, applets::Message::Changed));
    }
}

async fn remove_source(name: &str) {
    let taken = name.to_owned();
    config::change::<groups::Panel>(move |panel| sources::take_away(panel, &taken));
    sources::delete_fetched(name).await;
}

async fn move_source(name: &str, folder: &Path, commit: &str) -> Result<(), SourceError> {
    sources::move_to(folder, commit).await?;
    let enabled = (program::enabled(&config::get()).values()).any(|(source, _)| source == name);
    if enabled {
        sources::check_out(folder, commit, &sources::checkout_folder(name, commit)).await?;
    }
    let (moved, commit) = (name.to_owned(), commit.to_owned());
    config::change::<groups::Panel>(move |panel| program::move_enabled(panel, &moved, &commit));
    Ok(())
}

async fn left_out(name: &str, folder: &Path, commit: &str) -> Result<Vec<String>, SourceError> {
    let enabled: Vec<(String, String)> = program::enabled(&config::get())
        .into_iter()
        .filter(|(_, (source, _))| source == name)
        .map(|(id, (_, at))| (id, at))
        .collect();
    if enabled.is_empty() {
        return Ok(Vec::new());
    }
    let newest = sources::checkout_folder(name, commit);
    sources::check_out(folder, commit, &newest).await?;
    let (name, clone) = (name.to_owned(), folder.to_owned());
    let read = meridian_loop::off_thread(move || {
        let offered: Vec<String> = (program::scan(&newest).into_iter())
            .map(|manifest| manifest.id)
            .collect();
        // Named as where it runs from, or as the clone offers it still.
        let named = |id: String, at: &str| {
            [sources::checkout_folder(&name, at), clone.clone()]
                .iter()
                .find_map(|folder| {
                    (program::scan(folder).into_iter())
                        .find(|manifest| manifest.id == id)
                        .map(|manifest| manifest.name)
                })
                .unwrap_or(id)
        };
        let mut left: Vec<String> = enabled
            .into_iter()
            .filter(|(id, _)| !offered.contains(id))
            .map(|(id, at)| named(id, &at))
            .collect();
        left.sort();
        left
    })
    .await
    .unwrap_or_default();
    Ok(read)
}

async fn write_diff_file(path: PathBuf, diff: String) -> Result<(), ShowError> {
    meridian_loop::off_thread(move || {
        meridian_files::write_whole(
            &path,
            diff.as_bytes(),
            meridian_files::WriteOptions::PRIVATE,
        )
    })
    .await
    .map_err(|_| ShowError::Folder(std::io::Error::other("diff write worker panicked")))?
    .map_err(ShowError::Folder)
}

#[derive(Debug, thiserror::Error)]
enum ShowError {
    #[error(transparent)]
    Source(#[from] SourceError),
    #[error("could not save changes: {0}")]
    Folder(#[source] std::io::Error),
    #[error(transparent)]
    Open(meridian_desktop::launch::Error),
}

fn update_question(source: &str, newest: &str, update: &Update, left: &[String]) -> Asked {
    let more = |more: usize| tr!("and-count-more", count = more);
    let mut lines: Vec<String> = update
        .commits
        .iter()
        .take(LISTED)
        .map(|commit| format!("{}  {}", Commit::short(&commit.id), commit.subject))
        .collect();
    if update.commits.len() > LISTED {
        lines.push(more(update.commits.len() - LISTED));
    }
    let count = update.files.len();
    lines.push(String::new());
    lines.push(tr!("count-file-changed", count = count));
    lines.extend(update.files.iter().take(LISTED_FILES).map(|file| {
        let (added, removed) = file.lines.map_or_else(
            || (String::new(), String::new()),
            |(added, removed)| (format!("+{added}"), format!("−{removed}")),
        );
        let kind = match file.kind {
            FileKind::Manifest => format!("  ({})", tr!("manifest")),
            FileKind::Program => format!("  ({})", tr!("program")),
            FileKind::Other => String::new(),
        };
        format!("{added:>6} {removed:>6}  {}{kind}", file.path)
    }));
    if count > LISTED_FILES {
        lines.push(more(count - LISTED_FILES));
    }
    let mut body = tr!("these-commits-are-new-its-applets");
    if !left.is_empty() {
        let applets = left
            .iter()
            .map(|name| format!("“{name}”"))
            .collect::<Vec<_>>()
            .join(", ");
        body = format!(
            "{}\n\n{body}",
            tr!(
                "the-newest-commit-has-no-applets",
                applets = &applets,
                count = left.len()
            )
        );
    }
    if update.rewritten {
        body = format!(
            "{}\n\n{body}",
            tr!("the-repository-rewrote-its-history-the")
        );
    }
    let mut asked = Asked::new(
        tr!("update-source", source = source),
        body,
        vec![
            Reply::close(tr!("cancel")),
            Reply::new(
                tr!("update"),
                Answer::Suggested,
                Shown::Sources(Message::MoveTo(source.to_owned(), newest.to_owned())),
            ),
        ],
    );
    asked.listing = Some(lines.join("\n"));
    asked.aside = Some((
        tr!("show-changes"),
        Shown::Sources(Message::ShowChanges(source.to_owned(), newest.to_owned())),
    ));
    asked
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::{ShowError, write_diff_file};

    #[test]
    fn write_diff_file_saves_privately_off_thread_and_reports_io_errors() {
        let mut event_loop = meridian_loop::Loop::new().expect("event loop");
        let dir = tempfile::tempdir().expect("tempdir");
        let nested = dir.path().join("meridian-settings");
        let path = nested.join("source-abc1234.diff");
        let written = std::rc::Rc::new(std::cell::RefCell::new(None));
        let slot = std::rc::Rc::clone(&written);
        let target = path.clone();
        meridian_loop::spawn(async move {
            *slot.borrow_mut() = Some(write_diff_file(target, "diff --git\n".to_owned()).await);
        });
        event_loop.turn_until(|| written.borrow().is_some());
        assert!(written.borrow().as_ref().expect("write result").is_ok());
        assert_eq!(
            std::fs::read_to_string(&path).expect("diff content"),
            "diff --git\n"
        );
        let dir_mode = std::fs::metadata(&nested)
            .expect("nested dir metadata")
            .permissions()
            .mode()
            & 0o777;
        let file_mode = std::fs::metadata(&path)
            .expect("diff file metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);

        let blocked = path.join("child.diff");
        let failed = std::rc::Rc::new(std::cell::RefCell::new(None));
        let slot = std::rc::Rc::clone(&failed);
        meridian_loop::spawn(async move {
            *slot.borrow_mut() = Some(write_diff_file(blocked, "x".to_owned()).await);
        });
        event_loop.turn_until(|| failed.borrow().is_some());
        assert!(matches!(
            failed.borrow().as_ref().expect("error result"),
            Err(ShowError::Folder(_))
        ));
    }
}
