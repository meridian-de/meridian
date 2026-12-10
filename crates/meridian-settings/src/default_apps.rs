//! Which app opens links, mail, events, music, videos, pictures, folders
//! and text, as the mimeapps.list files say: a kind's default among the
//! apps that open it, set for every type of the kind the chosen app
//! opens. The terminal, while xdg-terminal-exec is what starts one, heads
//! its list.

use meridian_locale::{tr, tr_noop};
use meridian_toolkit::Widget;
use std::rc::Rc;

use meridian_desktop::{
    DesktopEntry, Icon,
    defaults::{self, Associations},
    entry::find_program,
    mime::Database,
    terminal,
};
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
        title: tr_noop!("web"),
        content_type: "x-scheme-handler/http",
        also: &["x-scheme-handler/https", "text/html"],
    },
    Kind {
        title: tr_noop!("mail"),
        content_type: "x-scheme-handler/mailto",
        also: &[],
    },
    Kind {
        title: tr_noop!("calendar"),
        content_type: "text/calendar",
        also: &[],
    },
    Kind {
        title: tr_noop!("music"),
        content_type: "audio/x-vorbis+ogg",
        also: &["audio/"],
    },
    Kind {
        title: tr_noop!("video"),
        content_type: "video/x-ogm+ogg",
        also: &["video/"],
    },
    Kind {
        title: tr_noop!("photos"),
        content_type: "image/jpeg",
        also: &["image/"],
    },
    Kind {
        title: tr_noop!("files"),
        content_type: "inode/directory",
        also: &[],
    },
    Kind {
        title: tr_noop!("text-editor"),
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
    Read(u64, Rc<Loaded>),
    Chosen(List, DesktopEntry),
}

#[derive(Clone)]
struct Apps {
    apps: Vec<DesktopEntry>,
    chosen: Option<usize>,
}

#[derive(Clone, Default)]
pub struct Loaded {
    kinds: Vec<Option<Apps>>,
    terminals: Option<Apps>,
}

struct DefaultApps {
    sender: Sender<Shown>,
    generation: u64,
    kinds: Vec<Option<Apps>>,
    terminals: Option<Apps>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let generation = 1;
    let reply = sender.clone();
    meridian_loop::spawn(async move {
        if let Ok(loaded) = meridian_loop::off_thread(read_all).await {
            reply.send(Shown::DefaultApps(Message::Read(
                generation,
                Rc::new(loaded),
            )));
        }
    });
    Box::new(DefaultApps {
        sender: sender.clone(),
        generation,
        kinds: Vec::new(),
        terminals: None,
    })
}

fn read_all() -> Loaded {
    let installed = meridian_desktop::apps::all();
    let types = Database::load();
    let associations = Associations::load();
    let kinds = KINDS
        .iter()
        .map(|kind| {
            let current = associations.default_for(kind.content_type, &installed, &types);
            apps(
                associations.all_for(kind.content_type, &installed, &types),
                current,
            )
        })
        .collect();
    let terminals = find_program("xdg-terminal-exec")
        .is_some()
        .then(|| {
            let terminals: Vec<&DesktopEntry> = installed
                .iter()
                .filter(|app| app.shows() && terminal::is_terminal(app))
                .collect();
            apps(terminals, terminal::preferred(&installed, &[]))
        })
        .flatten();
    Loaded { kinds, terminals }
}

impl Page for DefaultApps {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let Shown::DefaultApps(message) = message else {
            return;
        };
        match message {
            Message::Read(generation, loaded) => {
                if *generation == self.generation {
                    self.kinds.clone_from(&loaded.kinds);
                    self.terminals.clone_from(&loaded.terminals);
                }
            }
            Message::Chosen(list, app) => {
                self.generation += 1;
                let generation = self.generation;
                let list = *list;
                let app = app.clone();
                let reply = self.sender.clone();
                meridian_loop::spawn(async move {
                    if let Ok(loaded) = meridian_loop::off_thread(move || {
                        match list {
                            List::Kind(at) => set_default(&KINDS[at], &app),
                            List::Terminal => {
                                if let Err(error) = terminal::set_preferred(app.id()) {
                                    tracing::warn!(
                                        "cannot put {} first among the terminals: {error}",
                                        app.id()
                                    );
                                }
                            }
                        }
                        read_all()
                    })
                    .await
                    {
                        reply.send(Shown::DefaultApps(Message::Read(
                            generation,
                            Rc::new(loaded),
                        )));
                    }
                });
            }
        }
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
                add(List::Kind(at), tr!(KINDS[at].title), apps);
            }
            if at == 0
                && let Some(terminals) = &self.terminals
            {
                add(List::Terminal, tr!("terminal"), terminals);
            }
        }
        sections([group(
            tr!("default-apps"),
            tr!("the-apps-links-files-and-media"),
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
    let types: Vec<&str> = std::iter::once(kind.content_type)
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
        })
        .collect();
    if let Err(error) = defaults::set_default(&types, app.id()) {
        tracing::warn!(
            "cannot open {} with {}: {error}",
            kind.content_type,
            app.id()
        );
    }
}
