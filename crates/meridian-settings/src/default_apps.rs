//! Which app opens links, mail, events, music, videos, pictures, folders
//! and text, as the mimeapps.list files say: a kind's default among the
//! apps that open it, set for every type of the kind the chosen app
//! opens. The terminal, while xdg-terminal-exec is what starts one, heads
//! its list.

use meridian_toolkit::Widget;
use std::rc::Rc;

use meridian_desktop::{
    DesktopEntry, Icon,
    defaults::{self, Associations},
    entry::find_program,
    mime::Database,
    terminal,
};
use meridian_i18n::{gettext, gettext_noop};
use meridian_toolkit::{Choice, Sender, View, search_combo_row, sections};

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

/// Which list an app was chosen from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    Kind(usize),
    Terminal,
}

#[derive(Clone)]
pub enum Message {
    Chosen(List, DesktopEntry),
}

struct Apps {
    apps: Vec<DesktopEntry>,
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
        let installed = meridian_desktop::apps::all();
        let types = Database::load();
        let associations = Associations::load();
        self.kinds = KINDS
            .iter()
            .map(|kind| {
                let current = associations.default_for(kind.content_type, &installed, &types);
                apps(
                    associations.all_for(kind.content_type, &installed, &types),
                    current,
                )
            })
            .collect();
        self.terminals = find_program("xdg-terminal-exec")
            .is_some()
            .then(|| {
                let terminals: Vec<&DesktopEntry> = installed
                    .iter()
                    .filter(|app| app.shows() && terminal::is_terminal(app))
                    .collect();
                apps(terminals, terminal::preferred(&installed, &[]))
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
            List::Terminal => {
                if let Err(error) = terminal::set_preferred(app.id()) {
                    tracing::warn!("cannot put {} first among the terminals: {error}", app.id());
                }
            }
        }
        self.read();
    }

    fn view(&self, ui: &Ui) -> View<Shown> {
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
                    icon: Some(
                        app.icon()
                            .unwrap_or_else(|| Icon::Named("application-x-executable".to_owned())),
                    ),
                    name: app.name(),
                })
                .collect();
            let listed = Rc::new(apps.apps.clone());
            let searched = search_id.clone();
            rows.push(
                search_combo_row(
                    title,
                    &choices,
                    apps.chosen,
                    ui.draft(&search_id).unwrap_or_default(),
                    move |text| Shown::Draft(searched.clone(), text),
                    move |at| Shown::DefaultApps(Message::Chosen(list, listed[at].clone())),
                )
                .on_open(Shown::Undraft(search_id.clone()))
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
        sections([group(
            gettext("Default Apps"),
            gettext("The apps links, files and media open in"),
            rows,
        )])
        .into()
    }
}

fn apps(apps: Vec<&DesktopEntry>, current: Option<&DesktopEntry>) -> Option<Apps> {
    let mut apps: Vec<DesktopEntry> = apps.into_iter().cloned().collect();
    apps.sort_by_cached_key(|app| app.name().to_lowercase());
    apps.dedup_by(|a, b| a.id() == b.id());
    if apps.is_empty() {
        return None;
    }
    let chosen = current.and_then(|current| apps.iter().position(|app| app.id() == current.id()));
    Some(Apps { apps, chosen })
}

fn set_default(kind: &Kind, app: &DesktopEntry) {
    let opened = app.mime_types();
    let types = std::iter::once(kind.content_type)
        .chain(kind.also.iter().copied())
        .flat_map(|content_type| {
            if content_type.ends_with('/') {
                opened
                    .iter()
                    .map(String::as_str)
                    .filter(|opened| opened.starts_with(content_type))
                    .collect()
            } else {
                vec![content_type]
            }
        });
    for content_type in types {
        if let Err(error) = defaults::set_default(content_type, app.id()) {
            tracing::warn!("cannot open {content_type} with {}: {error}", app.id());
        }
    }
}
