//! Where applets are found besides the user's own folder: repositories and
//! folders added, a repository updated only when asked and the commits it
//! brings approved.

use std::{path::Path, rc::Rc};

use gio::prelude::*;

use meridian_applets::{
    program,
    sources::{self, Commit, FileKind, Kind, Source, SourceError, Update},
};
use meridian_i18n::{gettext, gettext_f, ngettext_f};
use meridian_toolkit::{
    Answer, Sender, Side, View, action_row, boxed_list, icon, popover_menu, preferences_group,
    spinner, style::Style,
};

use crate::{
    applets::{self, flat_button},
    chooser,
    rows::row_button,
    window::{Asked, Message as Shown, Reply, Ui},
};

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
    panel: gio::Settings,
    fetching: Vec<String>,
}

impl Sources {
    pub fn new(sender: &Sender<Shown>, panel: &gio::Settings) -> Self {
        Self {
            sender: sender.clone(),
            panel: panel.clone(),
            fetching: Vec::new(),
        }
    }

    pub fn update(&mut self, ui: &Ui, message: &Shown) {
        let Shown::Sources(message) = message else {
            return;
        };
        match message {
            Message::AddRepository => {
                let add = Reply::with_text(gettext("Add"), Answer::Suggested, |url| {
                    Shown::Sources(Message::Added(url.to_owned()))
                });
                let mut asked = Asked::new(
                    gettext("Add Git Repository"),
                    gettext(
                        "The applets in it are offered with the others; none runs until you \
                         enable it.",
                    ),
                    vec![Reply::close(gettext("Cancel")), add],
                );
                asked.field = Some("https://…".to_owned());
                self.sender.send(Shown::Ask(Rc::new(asked)));
            }
            Message::Added(url) if sources::is_unencrypted(url) => {
                self.sender.send(Shown::Ask(Rc::new(Asked::new(
                    gettext("Add an Unencrypted Repository?"),
                    gettext_f(
                        "Applets from “{address}” come over a connection anyone on the way \
                         can change, and an applet changed so runs as you.",
                        &[("address", url)],
                    ),
                    vec![
                        Reply::close(gettext("Cancel")),
                        Reply::new(
                            gettext("Add Anyway"),
                            Answer::Destructive,
                            Shown::Sources(Message::AddUnencrypted(url.clone())),
                        ),
                    ],
                ))));
            }
            Message::Added(url) | Message::AddUnencrypted(url) => self.add_repository(url),
            Message::AddFolder => {
                let (sender, panel) = (self.sender.clone(), self.panel.clone());
                glib::spawn_future_local(async move {
                    let chosen = chooser::choose(chooser::Asked {
                        title: &gettext("Add Folder"),
                        folder: true,
                        multiple: false,
                        filters: &[],
                    })
                    .await;
                    match chosen {
                        Ok(paths) => {
                            if let Some(path) = paths.first() {
                                sources::add(&panel, Kind::Folder, &path.display().to_string());
                                sender.send(Shown::Refresh);
                            }
                        }
                        Err(error) => tracing::warn!("no folder chosen: {error}"),
                    }
                });
            }
            Message::Fetching(name, fetching) => {
                self.fetching.retain(|kept| kept != name);
                if *fetching {
                    self.fetching.push(name.clone());
                }
            }
            Message::Update(name) => {
                if let Some(source) = sources::sources(&self.panel)
                    .into_iter()
                    .find(|source| source.name == *name)
                {
                    self.update_source(source);
                }
            }
            Message::ShowChanges(name, commit) => {
                let launching = ui.display().map(meridian_toolkit::Display::launch_context);
                self.show_changes(name, commit, launching);
            }
            Message::MoveTo(name, commit) => self.move_to(name, commit),
            Message::Remove(name) => self.sender.send(Shown::Ask(Rc::new(Asked::new(
                gettext_f("Remove “{source}”?", &[("source", name)]),
                gettext("Its applets stop running, and what was fetched for it is deleted."),
                vec![
                    Reply::close(gettext("Cancel")),
                    Reply::new(
                        gettext("Remove"),
                        Answer::Destructive,
                        Shown::Sources(Message::RemoveNow(name.clone())),
                    ),
                ],
            )))),
            Message::RemoveNow(name) => {
                let (sender, panel, name) = (self.sender.clone(), self.panel.clone(), name.clone());
                glib::spawn_future_local(async move {
                    sources::remove(&panel, &name).await;
                    looked_again(&sender);
                });
            }
        }
    }

    fn add_repository(&self, url: &str) {
        let source = sources::add(&self.panel, Kind::Git, url);
        let (sender, panel, url) = (self.sender.clone(), self.panel.clone(), url.to_owned());
        glib::spawn_future_local(async move {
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
                sources::remove(&panel, &source.name).await;
                sender.send(Shown::Ask(Rc::new(Asked::failure(
                    gettext("Could Not Add the Repository"),
                    error.to_string(),
                ))));
            }
        });
    }

    fn update_source(&self, source: Source) {
        let (sender, panel) = (self.sender.clone(), self.panel.clone());
        glib::spawn_future_local(async move {
            let folder = sources::clone_folder(&source.name);
            sender.send(Shown::Sources(Message::Fetching(source.name.clone(), true)));
            let fetched = if sources::head(&folder).is_some() {
                match sources::fetch(&folder).await {
                    Ok(update) => match update.commits.first() {
                        Some(newest) => left_out(&panel, &source.name, &folder, &newest.id)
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
            let failed = || gettext_f("Could Not Update “{source}”", &[("source", &source.name)]);
            let asked = match fetched {
                Err(error) => Asked::failure(failed(), error.to_string()),
                Ok((update, left)) => match update.commits.first() {
                    None => Asked::new(
                        gettext_f("“{source}” Is Up to Date", &[("source", &source.name)]),
                        "",
                        vec![Reply::close(gettext("Close"))],
                    ),
                    Some(newest) => update_question(&source.name, &newest.id, &update, &left),
                },
            };
            sender.send(Shown::Ask(Rc::new(asked)));
        });
    }

    fn show_changes(&self, name: &str, commit: &str, launching: Option<gio::AppLaunchContext>) {
        let sender = self.sender.clone();
        let (name, commit) = (name.to_owned(), commit.to_owned());
        glib::spawn_future_local(async move {
            let shown = async {
                let changes = sources::changes(&sources::clone_folder(&name), &commit).await?;
                let into = glib::user_runtime_dir().join("meridian-settings");
                std::fs::create_dir_all(&into).map_err(ShowError::Folder)?;
                let path = into.join(format!("{name}-{}.diff", Commit::short(&commit)));
                std::fs::write(&path, changes).map_err(ShowError::Folder)?;
                let uri = gio::File::for_path(&path).uri();
                gio::AppInfo::launch_default_for_uri_future(&uri, launching.as_ref())
                    .await
                    .map_err(ShowError::Open)
            };
            if let Err(error) = shown.await {
                sender.send(Shown::Ask(Rc::new(Asked::failure(
                    gettext("Could Not Show the Changes"),
                    error.to_string(),
                ))));
            }
        });
    }

    fn move_to(&self, name: &str, commit: &str) {
        let (sender, panel) = (self.sender.clone(), self.panel.clone());
        let (name, commit) = (name.to_owned(), commit.to_owned());
        glib::spawn_future_local(async move {
            let folder = sources::clone_folder(&name);
            if let Err(error) = move_source(&panel, &name, &folder, &commit).await {
                sender.send(Shown::Ask(Rc::new(Asked::failure(
                    gettext_f("Could Not Update “{source}”", &[("source", &name)]),
                    error.to_string(),
                ))));
            }
            looked_again(&sender);
        });
    }

    pub fn group(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let rows: Vec<View<Shown>> = sources::sources(&self.panel)
            .into_iter()
            .map(|source| {
                let fetching = self.fetching.contains(&source.name);
                let mut suffixes = Vec::new();
                if fetching {
                    suffixes.push(spinner().least(16.0, 16.0));
                } else if source.kind == Kind::Git {
                    suffixes.push(row_button(
                        "view-refresh-symbolic",
                        &gettext("Update"),
                        Shown::Sources(Message::Update(source.name.clone())),
                    ));
                }
                suffixes.push(row_button(
                    "user-trash-symbolic",
                    &gettext("Remove"),
                    Shown::Sources(Message::Remove(source.name.clone())),
                ));
                let kind = match source.kind {
                    Kind::Git => "folder-remote-symbolic",
                    Kind::Folder => "folder-symbolic",
                };
                let subtitle = if fetching {
                    gettext("Fetching…")
                } else {
                    source.location.clone()
                };
                action_row(
                    style,
                    source.name.clone(),
                    subtitle,
                    [icon(kind, 16.0)],
                    suffixes,
                    None,
                )
                .key(source.name)
            })
            .collect();
        let mut add = flat_button(
            Some("list-add-symbolic"),
            None,
            &gettext("Add Source"),
            Shown::Open(MENU.to_owned()),
        );
        if ui.is_open(MENU) {
            add = add
                .popover(
                    Side::Bottom,
                    popover_menu(
                        style,
                        [
                            (
                                gettext("Add Git Repository…"),
                                Shown::Both(Rc::from([
                                    Shown::Dismiss,
                                    Shown::Sources(Message::AddRepository),
                                ])),
                            ),
                            (
                                gettext("Add Folder…"),
                                Shown::Both(Rc::from([
                                    Shown::Dismiss,
                                    Shown::Sources(Message::AddFolder),
                                ])),
                            ),
                        ],
                    ),
                )
                .on_popover_dismissed(Shown::Dismiss);
        }
        preferences_group(
            gettext("Sources"),
            gettext("Where applets are found besides the applets folder in your data folder"),
            Some(add.key("add-source")),
            (!rows.is_empty()).then(|| boxed_list(style, false, None, rows)),
        )
        .key("sources")
    }
}

fn looked_again(sender: &Sender<Shown>) {
    for owner in [applets::Owner::Panel, applets::Owner::Dock] {
        sender.send(Shown::Applets(owner, applets::Message::Changed));
    }
}

async fn move_source(
    panel: &gio::Settings,
    name: &str,
    folder: &Path,
    commit: &str,
) -> Result<(), SourceError> {
    sources::move_to(folder, commit).await?;
    let enabled = (program::enabled(panel).values()).any(|(source, _)| source == name);
    if enabled {
        sources::check_out(folder, commit, &sources::checkout_folder(name, commit)).await?;
    }
    program::move_enabled(panel, name, commit);
    Ok(())
}

async fn left_out(
    panel: &gio::Settings,
    name: &str,
    folder: &Path,
    commit: &str,
) -> Result<Vec<String>, SourceError> {
    let enabled: Vec<(String, String)> = program::enabled(panel)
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
    let read = gio::spawn_blocking(move || {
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
    .await;
    Ok(read.unwrap_or_default())
}

#[derive(Debug, thiserror::Error)]
enum ShowError {
    #[error(transparent)]
    Source(#[from] SourceError),
    #[error("keeping the changes: {0}")]
    Folder(#[source] std::io::Error),
    #[error(transparent)]
    Open(glib::Error),
}

fn update_question(source: &str, newest: &str, update: &Update, left: &[String]) -> Asked {
    let more = |more: usize| {
        ngettext_f(
            "And {count} more",
            "And {count} more",
            u32::try_from(more).unwrap_or(u32::MAX),
            &[("count", &more.to_string())],
        )
    };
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
    lines.push(ngettext_f(
        "{count} file changed",
        "{count} files changed",
        u32::try_from(count).unwrap_or(u32::MAX),
        &[("count", &count.to_string())],
    ));
    lines.extend(update.files.iter().take(LISTED_FILES).map(|file| {
        let (added, removed) = file.lines.map_or_else(
            || (String::new(), String::new()),
            |(added, removed)| (format!("+{added}"), format!("−{removed}")),
        );
        let kind = match file.kind {
            FileKind::Manifest => format!("  ({})", gettext("manifest")),
            FileKind::Program => format!("  ({})", gettext("program")),
            FileKind::Other => String::new(),
        };
        format!("{added:>6} {removed:>6}  {}{kind}", file.path)
    }));
    if count > LISTED_FILES {
        lines.push(more(count - LISTED_FILES));
    }
    let mut body = gettext(
        "These commits are new. Its applets run as you: update only if you trust what they bring.",
    );
    if !left.is_empty() {
        let applets = left
            .iter()
            .map(|name| format!("“{name}”"))
            .collect::<Vec<_>>()
            .join(", ");
        body = format!(
            "{}\n\n{body}",
            ngettext_f(
                "The newest commit has no {applets}, which stops running in every place it is.",
                "The newest commit has none of {applets}, which stop running in every place they \
                 are.",
                u32::try_from(left.len()).unwrap_or(u32::MAX),
                &[("applets", &applets)],
            )
        );
    }
    if update.rewritten {
        body = format!(
            "{}\n\n{body}",
            gettext(
                "The repository rewrote its history: the commit approved is gone from it, and \
                 what is new may change what was approved before."
            )
        );
    }
    let mut asked = Asked::new(
        gettext_f("Update “{source}”?", &[("source", source)]),
        body,
        vec![
            Reply::close(gettext("Cancel")),
            Reply::new(
                gettext("Update"),
                Answer::Suggested,
                Shown::Sources(Message::MoveTo(source.to_owned(), newest.to_owned())),
            ),
        ],
    );
    asked.listing = Some(lines.join("\n"));
    asked.aside = Some((
        gettext("Show Changes"),
        Shown::Sources(Message::ShowChanges(source.to_owned(), newest.to_owned())),
    ));
    asked
}
