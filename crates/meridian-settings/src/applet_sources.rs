//! Where applets are found besides the user's own folder: repositories and
//! folders added, a repository updated only when asked and the commits it
//! brings approved.

use std::{path::Path, rc::Rc};

use meridian_applets::{
    program,
    sources::{self, Commit, Kind, Source, SourceError},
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
const MENU: &str = "add-source";

#[derive(Clone)]
pub enum Message {
    AddRepository,
    Added(String),
    AddUnencrypted(String),
    AddFolder,
    Fetching(String, bool),
    Update(String),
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

    pub fn update(&mut self, message: &Shown) {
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
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let folder = sources::clone_folder(&source.name);
            sender.send(Shown::Sources(Message::Fetching(source.name.clone(), true)));
            let fetched = if sources::head(&folder).is_some() {
                sources::fetch(&folder).await
            } else {
                sources::delete(folder.clone()).await;
                let cloned = sources::clone(&source.location, &folder).await;
                looked_again(&sender);
                cloned.map(|_| Vec::new())
            };
            sender.send(Shown::Sources(Message::Fetching(
                source.name.clone(),
                false,
            )));
            let failed = || gettext_f("Could Not Update “{source}”", &[("source", &source.name)]);
            let asked = match fetched {
                Err(error) => Asked::failure(failed(), error.to_string()),
                Ok(commits) => match commits.first() {
                    None => Asked::new(
                        gettext_f("“{source}” Is Up to Date", &[("source", &source.name)]),
                        "",
                        vec![Reply::close(gettext("Close"))],
                    ),
                    Some(newest) => update_question(&source.name, &newest.id, &commits),
                },
            };
            sender.send(Shown::Ask(Rc::new(asked)));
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
    let enabled: Vec<String> = program::enabled(panel)
        .into_iter()
        .filter(|(_, (source, _))| source == name)
        .map(|(id, _)| id)
        .collect();
    if !enabled.is_empty() {
        sources::check_out(folder, commit, &sources::checkout_folder(name, commit)).await?;
    }
    for id in enabled {
        program::set_enabled(panel, &id, Some((name, commit)));
    }
    sources::remove_checkouts_but(name, commit).await;
    Ok(())
}

fn update_question(name: &str, newest: &str, commits: &[Commit]) -> Asked {
    let mut lines: Vec<String> = commits
        .iter()
        .take(LISTED)
        .map(|commit| format!("{}  {}", Commit::short(&commit.id), commit.subject))
        .collect();
    if commits.len() > LISTED {
        let more = commits.len() - LISTED;
        lines.push(ngettext_f(
            "And {count} more",
            "And {count} more",
            u32::try_from(more).unwrap_or(u32::MAX),
            &[("count", &more.to_string())],
        ));
    }
    let mut asked = Asked::new(
        gettext_f("Update “{source}”?", &[("source", name)]),
        gettext(
            "These commits are new. Its applets run as you: update only if you trust what they \
             bring.",
        ),
        vec![
            Reply::close(gettext("Cancel")),
            Reply::new(
                gettext("Update"),
                Answer::Suggested,
                Shown::Sources(Message::MoveTo(name.to_owned(), newest.to_owned())),
            ),
        ],
    );
    asked.listing = Some(lines.join("\n"));
    asked
}
