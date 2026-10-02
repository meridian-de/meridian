//! Which app opens links, mail, events, music, videos, pictures, folders
//! and text, as apps ask GIO for it: a kind's default among the apps that
//! open it, set for every type of the kind the chosen app opens. The
//! terminal, while xdg-terminal-exec is what starts one, heads its list.

use std::{io, path::PathBuf};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_noop};

use crate::rows::{builder, object};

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

pub fn page() -> gtk::Widget {
    let builder = builder("default-apps");
    let group: adw::PreferencesGroup = object(&builder, "apps_group");
    let (web, rest) = KINDS.split_first().expect("kinds of apps");
    add_kind(&group, web);
    if glib::find_program_in_path("xdg-terminal-exec").is_some() {
        add_terminal(&group);
    }
    for kind in rest {
        add_kind(&group, kind);
    }
    object(&builder, "page")
}

fn add_kind(group: &adw::PreferencesGroup, kind: &'static Kind) {
    let current = gio::AppInfo::default_for_type(kind.content_type, false);
    let apps = gio::AppInfo::all_for_type(kind.content_type);
    if let Some(row) = chooser(&gettext(kind.title), apps, current.as_ref(), |app| {
        set_default(kind, app);
    }) {
        group.add(&row);
    }
}

fn add_terminal(group: &adw::PreferencesGroup) {
    let terminals: Vec<gio::AppInfo> = gio::AppInfo::all()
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
        .collect();
    let current = listed_terminals()
        .iter()
        .find_map(|id| terminals.iter().find(|app| app.id().as_deref() == Some(id)))
        .cloned();
    if let Some(row) = chooser(
        &gettext("Terminal"),
        terminals,
        current.as_ref(),
        put_terminal_first,
    ) {
        group.add(&row);
    }
}

fn chooser(
    title: &str,
    mut apps: Vec<gio::AppInfo>,
    current: Option<&gio::AppInfo>,
    chosen: impl Fn(&gio::AppInfo) + 'static,
) -> Option<adw::ComboRow> {
    apps.sort_by_cached_key(|app| app.display_name().to_lowercase());
    apps.dedup_by(|a, b| a.id() == b.id());
    if apps.is_empty() {
        return None;
    }
    let store = gio::ListStore::new::<gio::AppInfo>();
    store.extend_from_slice(&apps);
    let name = gtk::ClosureExpression::new::<String>(
        &[] as &[gtk::Expression],
        glib::closure!(|app: gio::AppInfo| app.display_name().to_string()),
    );
    let row = adw::ComboRow::builder()
        .title(title)
        .model(&store)
        .factory(&app_factory())
        .expression(&name)
        .enable_search(true)
        .build();
    let index = current
        .and_then(|current| apps.iter().position(|app| app.id() == current.id()))
        .and_then(|index| u32::try_from(index).ok());
    row.set_selected(index.unwrap_or(gtk::INVALID_LIST_POSITION));
    row.connect_selected_notify(move |row| {
        if let Some(app) = row.selected_item().and_downcast::<gio::AppInfo>() {
            chosen(&app);
        }
    });
    Some(row)
}

fn app_factory() -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let shown = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        shown.append(&gtk::Image::builder().pixel_size(24).build());
        shown.append(
            &gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .build(),
        );
        item.downcast_ref::<gtk::ListItem>()
            .expect("a list item")
            .set_child(Some(&shown));
    });
    factory.connect_bind(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
        let (Some(shown), Some(app)) = (item.child(), item.item().and_downcast::<gio::AppInfo>())
        else {
            return;
        };
        if let Some(icon) = shown.first_child().and_downcast::<gtk::Image>() {
            match app.icon() {
                Some(named) => icon.set_from_gicon(&named),
                None => icon.set_icon_name(Some("application-x-executable")),
            }
        }
        if let Some(label) = shown.last_child().and_downcast::<gtk::Label>() {
            label.set_text(&app.display_name());
        }
    });
    factory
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
