//! Which app opens links, mail, events, music, videos, pictures, folders
//! and text, as apps ask GIO for it: a kind's default among the apps that
//! open it, set for every type of the kind the chosen app opens. The
//! terminal, while xdg-terminal-exec is what starts one, heads its list.

use std::{io, path::PathBuf, rc::Rc};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_noop};
use meridian_toolkit::{Choice, Sender, View, preferences_page, search_combo_row, style::Style};

use crate::{
    rows::group,
    window::{Message as Shown, Page, Ui},
};

struct Kind {
    title: &'static str,
    content_type: &'static str,
    also: &'static [&'static str],
}

const KINDS: [Kind; 8] = [
    Kind {
        title: gettext_noop("Web"),
        content_type: "x-scheme-handler/http",
        also: &["x-scheme-handler/https", "text/html"],
    },
    Kind {
        title: gettext_noop("Mail"),
        content_type: "x-scheme-handler/mailto",
        also: &[],
    },
    Kind {
        title: gettext_noop("Calendar"),
        content_type: "text/calendar",
        also: &[],
    },
    Kind {
        title: gettext_noop("Music"),
        content_type: "audio/x-vorbis+ogg",
        also: &["audio/"],
    },
    Kind {
        title: gettext_noop("Video"),
        content_type: "video/x-ogm+ogg",
        also: &["video/"],
    },
    Kind {
        title: gettext_noop("Photos"),
        content_type: "image/jpeg",
        also: &["image/"],
    },
    Kind {
        title: gettext_noop("Files"),
        content_type: "inode/directory",
        also: &[],
    },
    Kind {
        title: gettext_noop("Text Editor"),
        content_type: "text/plain",
        also: &[],
    },
];
const TERMINALS_LIST: &str = "xdg-terminals.list";

/// Which list an app was chosen from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    Kind(usize),
    Terminal,
}

#[derive(Clone)]
pub enum Message {
    Chosen(List, gio::AppInfo),
}

struct Apps {
    apps: Vec<gio::AppInfo>,
    chosen: Option<usize>,
}

struct DefaultApps {
    kinds: Vec<Option<Apps>>,
    terminals: Option<Apps>,
}

pub fn page(_: &Sender<Shown>) -> Box<dyn Page> {
    let mut page = DefaultApps {
        kinds: Vec::new(),
        terminals: None,
    };
    page.read();
    Box::new(page)
}

impl DefaultApps {
    fn read(&mut self) {
        self.kinds = KINDS
            .iter()
            .map(|kind| {
                let current = gio::AppInfo::default_for_type(kind.content_type, false);
                apps(
                    gio::AppInfo::all_for_type(kind.content_type),
                    current.as_ref(),
                )
            })
            .collect();
        self.terminals = glib::find_program_in_path("xdg-terminal-exec")
            .is_some()
            .then(|| {
                let terminals = terminals();
                let current = listed_terminals()
                    .iter()
                    .find_map(|id| terminals.iter().find(|app| app.id().as_deref() == Some(id)))
                    .cloned();
                apps(terminals, current.as_ref())
            })
            .flatten();
    }
}

impl Page for DefaultApps {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let Shown::DefaultApps(Message::Chosen(list, app)) = message else {
            return;
        };
        match *list {
            List::Kind(at) => set_default(&KINDS[at], app),
            List::Terminal => put_terminal_first(app),
        }
        self.read();
    }

    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let mut rows = Vec::new();
        let mut add = |list: List, title: String, apps: &Apps| {
            let id = match list {
                List::Kind(at) => format!("default:{}", KINDS[at].content_type),
                List::Terminal => "default:terminal".to_owned(),
            };
            let search_id = format!("{id}:search");
            let choices: Vec<_> = apps
                .apps
                .iter()
                .map(|app| Choice {
                    icon: Some(app.icon().unwrap_or_else(|| {
                        gio::ThemedIcon::new("application-x-executable").upcast()
                    })),
                    name: app.display_name().to_string(),
                })
                .collect();
            let listed = Rc::new(apps.apps.clone());
            let searched = search_id.clone();
            rows.push(
                search_combo_row(
                    style,
                    title,
                    &choices,
                    apps.chosen,
                    ui.is_open(&id),
                    ui.draft(&search_id).unwrap_or_default(),
                    Shown::Both(Rc::from([
                        Shown::Undraft(search_id.clone()),
                        Shown::Open(id.clone()),
                    ])),
                    move |text| Shown::Draft(searched.clone(), text),
                    move |at| {
                        Shown::Both(Rc::from([
                            Shown::Dismiss,
                            Shown::DefaultApps(Message::Chosen(list, listed[at].clone())),
                        ]))
                    },
                    Shown::Dismiss,
                )
                .key(id),
            );
        };
        for (at, apps) in self.kinds.iter().enumerate() {
            if let Some(apps) = apps {
                add(List::Kind(at), gettext(KINDS[at].title), apps);
            }
            if at == 0
                && let Some(terminals) = &self.terminals
            {
                add(List::Terminal, gettext("Terminal"), terminals);
            }
        }
        preferences_page([group(
            style,
            gettext("Default Apps"),
            gettext("The apps links, files and media open in"),
            rows,
        )])
    }
}

fn apps(mut apps: Vec<gio::AppInfo>, current: Option<&gio::AppInfo>) -> Option<Apps> {
    apps.sort_by_cached_key(|app| app.display_name().to_lowercase());
    apps.dedup_by(|a, b| a.id() == b.id());
    if apps.is_empty() {
        return None;
    }
    let chosen = current.and_then(|current| apps.iter().position(|app| app.id() == current.id()));
    Some(Apps { apps, chosen })
}

fn terminals() -> Vec<gio::AppInfo> {
    gio::AppInfo::all()
        .into_iter()
        .filter(|app| {
            app.should_show()
                && app
                    .downcast_ref::<gio_unix::DesktopAppInfo>()
                    .and_then(gio_unix::DesktopAppInfo::categories)
                    .is_some_and(|categories| {
                        categories
                            .split(';')
                            .any(|category| category == "TerminalEmulator")
                    })
        })
        .collect()
}

fn set_default(kind: &Kind, app: &gio::AppInfo) {
    let opened = app.supported_types();
    let types = std::iter::once(kind.content_type)
        .chain(kind.also.iter().copied())
        .flat_map(|content_type| {
            if content_type.ends_with('/') {
                opened
                    .iter()
                    .map(glib::GString::as_str)
                    .filter(|opened| opened.starts_with(content_type))
                    .collect()
            } else {
                vec![content_type]
            }
        });
    for content_type in types {
        if let Err(error) = app.set_as_default_for_type(content_type) {
            tracing::warn!(
                "cannot open {content_type} with {}: {error}",
                app.display_name()
            );
        }
    }
}

fn terminals_list() -> PathBuf {
    glib::user_config_dir().join(TERMINALS_LIST)
}

fn listed_terminals() -> Vec<String> {
    std::fs::read_to_string(terminals_list())
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

fn put_terminal_first(app: &gio::AppInfo) {
    let Some(id) = app.id() else {
        return;
    };
    let mut listed = listed_terminals();
    listed.retain(|listed| *listed != id);
    listed.insert(0, id.to_string());
    let path = terminals_list();
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, listed.join("\n") + "\n"));
    if let Err(error) = written as io::Result<()> {
        tracing::warn!("cannot write {}: {error}", path.display());
    }
}
