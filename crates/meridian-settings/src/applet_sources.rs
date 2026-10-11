//! Where applets are found besides the user's own folder: repositories and
//! folders added, a repository updated only when asked and the commits it
//! brings approved.

use std::{cell::RefCell, path::Path, rc::Rc};

use adw::prelude::*;
use meridian_applets::{
    program,
    sources::{self, Commit, Kind, Source},
};
use meridian_i18n::{gettext, gettext_f, ngettext_f};

use crate::{
    applets::look_for_programs,
    rows::{object, row_button},
};

const LISTED: usize = 20;

pub struct Sources {
    panel: gio::Settings,
    group: adw::PreferencesGroup,
    rows: RefCell<Vec<adw::ActionRow>>,
    fetching: RefCell<Vec<String>>,
}

impl Sources {
    pub fn new(builder: &gtk::Builder, panel: &gio::Settings) -> Rc<Self> {
        let sources = Rc::new(Self {
            panel: panel.clone(),
            group: object(builder, "applet_sources"),
            rows: RefCell::default(),
            fetching: RefCell::default(),
        });
        let menu = gio::Menu::new();
        menu.append(
            Some(&gettext("Add Git Repository…")),
            Some("sources.add-git"),
        );
        menu.append(Some(&gettext("Add Folder…")), Some("sources.add-folder"));
        object::<gtk::MenuButton>(builder, "add_source").set_menu_model(Some(&menu));
        let actions = gio::SimpleActionGroup::new();
        for (name, add) in [
            ("add-git", Self::add_repository as fn(&Rc<Self>)),
            ("add-folder", Self::add_folder),
        ] {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(&sources);
            action.connect_activate(move |_, _| {
                if let Some(sources) = weak.upgrade() {
                    add(&sources);
                }
            });
            actions.add_action(&action);
        }
        sources.group.insert_action_group("sources", Some(&actions));
        let weak = Rc::downgrade(&sources);
        panel.connect_changed(Some(sources::SOURCES), move |_, _| {
            if let Some(sources) = weak.upgrade() {
                sources.list();
            }
            glib::spawn_future_local(look_for_programs());
        });
        sources.list();
        sources
    }

    fn list(self: &Rc<Self>) {
        for row in self.rows.take() {
            self.group.remove(&row);
        }
        let fetching = self.fetching.borrow().clone();
        let mut rows = Vec::new();
        for source in sources::sources(&self.panel) {
            let row = adw::ActionRow::builder()
                .use_markup(false)
                .title(&source.name)
                .subtitle(&source.location)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(match source.kind {
                Kind::Git => "folder-remote-symbolic",
                Kind::Folder => "folder-symbolic",
            }));
            if fetching.contains(&source.name) {
                row.set_subtitle(&gettext("Fetching…"));
                row.add_suffix(&adw::Spinner::new());
            } else if source.kind == Kind::Git {
                let update = row_button("view-refresh-symbolic", &gettext("Update"));
                let (weak, source) = (Rc::downgrade(self), source.clone());
                update.connect_clicked(move |_| {
                    if let Some(sources) = weak.upgrade() {
                        let source = source.clone();
                        glib::spawn_future_local(async move { sources.update(&source).await });
                    }
                });
                row.add_suffix(&update);
            }
            let remove = row_button("user-trash-symbolic", &gettext("Remove"));
            let (weak, name) = (Rc::downgrade(self), source.name.clone());
            remove.connect_clicked(move |_| {
                if let Some(sources) = weak.upgrade() {
                    let name = name.clone();
                    glib::spawn_future_local(async move { sources.remove(&name).await });
                }
            });
            row.add_suffix(&remove);
            self.group.add(&row);
            rows.push(row);
        }
        self.rows.replace(rows);
    }

    fn set_fetching(self: &Rc<Self>, name: &str, fetching: bool) {
        {
            let mut names = self.fetching.borrow_mut();
            names.retain(|kept| kept != name);
            if fetching {
                names.push(name.to_owned());
            }
        }
        self.list();
    }

    fn add_repository(self: &Rc<Self>) {
        let entry = gtk::Entry::builder()
            .placeholder_text("https://…")
            .activates_default(true)
            .build();
        let alert = adw::AlertDialog::new(
            Some(&gettext("Add Git Repository")),
            Some(&gettext(
                "The applets in it are offered with the others; none runs until you enable it.",
            )),
        );
        alert.set_extra_child(Some(&entry));
        alert.add_response("cancel", &gettext("_Cancel"));
        alert.add_response("add", &gettext("_Add"));
        alert.set_response_appearance("add", adw::ResponseAppearance::Suggested);
        alert.set_response_enabled("add", false);
        alert.set_default_response(Some("add"));
        alert.set_close_response("cancel");
        {
            let alert = alert.downgrade();
            entry.connect_changed(move |entry| {
                if let Some(alert) = alert.upgrade() {
                    alert.set_response_enabled("add", !entry.text().trim().is_empty());
                }
            });
        }
        let sources = Rc::clone(self);
        glib::spawn_future_local(async move {
            if alert.choose_future(Some(&sources.group)).await != "add" {
                return;
            }
            let url = entry.text().trim().to_owned();
            let source = sources::add(&sources.panel, Kind::Git, &url);
            let folder = sources::clone_folder(&source.name);
            sources.set_fetching(&source.name, true);
            // Left from a source of the name removed while it was fetched.
            sources::delete(folder.clone()).await;
            let cloned = sources::clone(&url, &folder).await;
            sources.set_fetching(&source.name, false);
            glib::spawn_future_local(look_for_programs());
            if let Err(error) = cloned {
                sources::remove(&sources.panel, &source.name).await;
                show_error(
                    sources.group.upcast_ref(),
                    &gettext("Could Not Add the Repository"),
                    &error,
                )
                .await;
            }
        });
    }

    fn add_folder(self: &Rc<Self>) {
        let sources = Rc::clone(self);
        glib::spawn_future_local(async move {
            let window = sources.group.root().and_downcast::<gtk::Window>();
            let Ok(folder) = gtk::FileDialog::new()
                .select_folder_future(window.as_ref())
                .await
            else {
                return;
            };
            if let Some(path) = folder.path() {
                sources::add(&sources.panel, Kind::Folder, &path.display().to_string());
            }
        });
    }

    async fn update(self: &Rc<Self>, source: &Source) {
        let parent = self.group.upcast_ref::<gtk::Widget>();
        let folder = sources::clone_folder(&source.name);
        self.set_fetching(&source.name, true);
        let fetched = if sources::head(&folder).is_some() {
            sources::fetch(&folder).await
        } else {
            sources::delete(folder.clone()).await;
            let cloned = sources::clone(&source.location, &folder).await;
            glib::spawn_future_local(look_for_programs());
            cloned.map(|_| Vec::new())
        };
        self.set_fetching(&source.name, false);
        let commits = match fetched {
            Ok(commits) => commits,
            Err(error) => {
                let title = gettext_f("Could Not Update “{source}”", &[("source", &source.name)]);
                return show_error(parent, &title, &error).await;
            }
        };
        let Some(newest) = commits.first() else {
            let alert = adw::AlertDialog::new(
                Some(&gettext_f(
                    "“{source}” Is Up to Date",
                    &[("source", &source.name)],
                )),
                None,
            );
            alert.add_response("close", &gettext("_Close"));
            alert.choose_future(Some(parent)).await;
            return;
        };
        if !ask_to_update(&source.name, &commits, parent).await {
            return;
        }
        if let Err(error) = self.move_to(&source.name, &folder, &newest.id).await {
            let title = gettext_f("Could Not Update “{source}”", &[("source", &source.name)]);
            show_error(parent, &title, &error).await;
        }
    }

    async fn move_to(&self, name: &str, folder: &Path, commit: &str) -> Result<(), String> {
        sources::move_to(folder, commit).await?;
        let enabled: Vec<String> = program::enabled(&self.panel)
            .into_iter()
            .filter(|(_, (source, _))| source == name)
            .map(|(id, _)| id)
            .collect();
        if !enabled.is_empty() {
            sources::check_out(folder, commit, &sources::checkout_folder(name, commit)).await?;
        }
        for id in enabled {
            program::set_enabled(&self.panel, &id, Some((name, commit)));
        }
        glib::spawn_future_local(look_for_programs());
        sources::remove_checkouts_but(name, commit).await;
        Ok(())
    }

    async fn remove(self: &Rc<Self>, name: &str) {
        let alert = adw::AlertDialog::new(
            Some(&gettext_f("Remove “{source}”?", &[("source", name)])),
            Some(&gettext(
                "Its applets stop running, and what was fetched for it is deleted.",
            )),
        );
        alert.add_response("cancel", &gettext("_Cancel"));
        alert.add_response("remove", &gettext("_Remove"));
        alert.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        alert.set_close_response("cancel");
        if alert.choose_future(Some(&self.group)).await == "remove" {
            sources::remove(&self.panel, name).await;
        }
    }
}

async fn ask_to_update(name: &str, commits: &[Commit], parent: &gtk::Widget) -> bool {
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
    let list = gtk::Label::builder()
        .label(lines.join("\n"))
        .xalign(0.0)
        .wrap(true)
        .css_classes(["monospace", "caption"])
        .build();
    let alert = adw::AlertDialog::new(
        Some(&gettext_f("Update “{source}”?", &[("source", name)])),
        Some(&gettext(
            "These commits are new. Its applets run as you: update only if you trust what they \
             bring.",
        )),
    );
    alert.set_extra_child(Some(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(240)
            .child(&list)
            .build(),
    ));
    alert.add_response("cancel", &gettext("_Cancel"));
    alert.add_response("update", &gettext("_Update"));
    alert.set_response_appearance("update", adw::ResponseAppearance::Suggested);
    alert.set_close_response("cancel");
    alert.choose_future(Some(parent)).await == "update"
}

/// Tells that what `title` names failed, and why.
pub async fn show_error(parent: &gtk::Widget, title: &str, error: &str) {
    let alert = adw::AlertDialog::new(Some(title), Some(error));
    alert.add_response("close", &gettext("_Close"));
    alert.choose_future(Some(parent)).await;
}
