//! What starts at login, as the session reads the autostart directories:
//! the user's own entries, which can be added from the installed apps and
//! removed, and the system's, turned off for the user alone by a copy of
//! the entry in the user's directory that is hidden.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    rc::Rc,
};

use adw::prelude::*;

use crate::{
    LOG_DOMAIN,
    rows::{builder, object},
};

const GROUP: &str = "Desktop Entry";

struct Entry {
    name: OsString,
    info: gio_unix::DesktopAppInfo,
    system: bool,
}

struct Autostart {
    added: gtk::ListBox,
    system: gtk::ListBox,
    added_group: adw::PreferencesGroup,
    system_group: adw::PreferencesGroup,
}

pub fn page() -> gtk::Widget {
    let builder = builder("autostart");
    let autostart = Rc::new(Autostart {
        added: object(&builder, "added"),
        system: object(&builder, "system"),
        added_group: object(&builder, "added_group"),
        system_group: object(&builder, "system_group"),
    });
    autostart.show();
    // The page's button keeps its state, which keeps only the lists.
    object::<gtk::Button>(&builder, "add")
        .connect_clicked(move |button| autostart.add_dialog(button));
    object(&builder, "page")
}

fn user_directory() -> PathBuf {
    glib::user_config_dir().join("autostart")
}

fn system_directories() -> Vec<PathBuf> {
    glib::system_config_dirs()
        .into_iter()
        .map(|directory| directory.join("autostart"))
        .collect()
}

fn desktops() -> Vec<String> {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|desktop| !desktop.is_empty())
        .map(str::to_owned)
        .collect()
}

fn shown_in(info: &gio_unix::DesktopAppInfo, desktops: &[String]) -> bool {
    let list = |key: &str| -> Vec<String> {
        info.string(key)
            .map(|value| {
                value
                    .split(';')
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    let (only, not) = (list("OnlyShowIn"), list("NotShowIn"));
    for desktop in desktops {
        if only.contains(desktop) {
            return true;
        }
        if not.contains(desktop) {
            return false;
        }
    }
    only.is_empty()
}

fn listed(directory: &Path) -> Vec<OsString> {
    std::fs::read_dir(directory)
        .map(|listing| {
            listing
                .filter_map(|entry| entry.ok().map(|entry| entry.file_name()))
                .filter(|name| {
                    Path::new(name)
                        .extension()
                        .is_some_and(|ext| ext == "desktop")
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Every entry the session would start here, or starts no more because
/// the user hid it; not those that show on no menu, the system's helpers.
fn entries() -> Vec<Entry> {
    let user = user_directory();
    let systems = system_directories();
    let mut names: Vec<OsString> = std::iter::once(&user)
        .chain(&systems)
        .flat_map(|directory| listed(directory))
        .collect();
    names.sort();
    names.dedup();
    let desktops = desktops();
    let mut entries: Vec<Entry> = names
        .into_iter()
        .filter_map(|name| {
            let system = systems
                .iter()
                .any(|directory| directory.join(&name).exists());
            let path = std::iter::once(&user)
                .chain(&systems)
                .map(|directory| directory.join(&name))
                .find(|path| path.exists())?;
            let info = gio_unix::DesktopAppInfo::from_filename(path)?;
            (!info.is_nodisplay() && shown_in(&info, &desktops)).then_some(Entry {
                name,
                info,
                system,
            })
        })
        .collect();
    entries.sort_by_cached_key(|entry| entry.info.display_name().to_lowercase());
    entries
}

impl Autostart {
    fn show(self: &Rc<Self>) {
        self.added.remove_all();
        self.system.remove_all();
        let (mut added, mut system) = (0, 0);
        for entry in entries() {
            let row = self.row(&entry);
            if entry.system {
                system += 1;
                self.system.append(&row);
            } else {
                added += 1;
                self.added.append(&row);
            }
        }
        self.added.set_visible(added > 0);
        self.added_group.set_description(Some(if added > 0 {
            "Apps started each time you log in"
        } else {
            "Nothing of yours starts at login"
        }));
        self.system_group.set_visible(system > 0);
    }

    fn row(self: &Rc<Self>, entry: &Entry) -> adw::ActionRow {
        let info = &entry.info;
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&info.display_name()))
            .build();
        if let Some(comment) = info.description() {
            row.set_subtitle(&glib::markup_escape_text(&comment));
        }
        let icon = gtk::Image::builder().pixel_size(32).build();
        match info.icon() {
            Some(named) => icon.set_from_gicon(&named),
            None => icon.set_icon_name(Some("application-x-executable")),
        }
        row.add_prefix(&icon);
        if !entry.system {
            let remove = gtk::Button::builder()
                .icon_name("user-trash-symbolic")
                .tooltip_text("Remove")
                .valign(gtk::Align::Center)
                .css_classes(["flat"])
                .build();
            let (weak, name) = (Rc::downgrade(self), entry.name.clone());
            remove.connect_clicked(move |_| {
                let path = user_directory().join(&name);
                if let Err(error) = std::fs::remove_file(&path) {
                    glib::g_warning!(LOG_DOMAIN, "cannot remove {}: {error}", path.display());
                }
                if let Some(autostart) = weak.upgrade() {
                    autostart.show();
                }
            });
            row.add_suffix(&remove);
        }
        let switch = gtk::Switch::builder()
            .active(!info.is_hidden())
            .valign(gtk::Align::Center)
            .build();
        let (name, source) = (entry.name.clone(), info.filename());
        switch.connect_active_notify(move |switch| {
            set_hidden(&name, source.as_deref(), !switch.is_active());
        });
        row.add_suffix(&switch);
        row.set_activatable_widget(Some(&switch));
        row
    }

    fn add_dialog(self: &Rc<Self>, parent: &gtk::Button) {
        let mut apps: Vec<gio::AppInfo> = gio::AppInfo::all()
            .into_iter()
            .filter(gio::prelude::AppInfoExt::should_show)
            .collect();
        apps.sort_by_cached_key(|app| app.display_name().to_lowercase());
        let store = gio::ListStore::new::<gio::AppInfo>();
        store.extend_from_slice(&apps);
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search apps")
            .search_delay(0)
            .build();
        let filter = gtk::StringFilter::builder()
            .expression(gtk::ClosureExpression::new::<String>(
                &[] as &[gtk::Expression],
                glib::closure!(|app: gio::AppInfo| app.display_name().to_string()),
            ))
            .ignore_case(true)
            .match_mode(gtk::StringFilterMatchMode::Substring)
            .build();
        search.bind_property("text", &filter, "search").build();
        let found = gtk::FilterListModel::new(Some(store), Some(filter));
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let shown = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            shown.append(&gtk::Image::builder().pixel_size(32).build());
            shown.append(&gtk::Label::builder().xalign(0.0).build());
            item.downcast_ref::<gtk::ListItem>()
                .expect("a list item")
                .set_child(Some(&shown));
        });
        factory.connect_bind(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().expect("a list item");
            let (Some(shown), Some(app)) =
                (item.child(), item.item().and_downcast::<gio::AppInfo>())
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
        let view = gtk::ListView::builder()
            .model(&gtk::NoSelection::new(Some(found.clone())))
            .factory(&factory)
            .single_click_activate(true)
            .css_classes(["navigation-sidebar"])
            .build();
        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        for margin in [
            gtk::Box::set_margin_top,
            gtk::Box::set_margin_bottom,
            gtk::Box::set_margin_start,
            gtk::Box::set_margin_end,
        ] {
            margin(&content, 6);
        }
        content.append(&search);
        content.append(
            &gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .vexpand(true)
                .child(&view)
                .build(),
        );
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&content));
        let dialog = adw::Dialog::builder()
            .title("Add an App")
            .content_width(420)
            .content_height(480)
            .child(&toolbar)
            .build();
        let add = {
            let (weak, dialog) = (Rc::downgrade(self), dialog.downgrade());
            move |position: u32| {
                if let Some(app) = found.item(position).and_downcast::<gio::AppInfo>() {
                    start_at_login(&app);
                }
                if let Some(dialog) = dialog.upgrade() {
                    dialog.close();
                }
                if let Some(autostart) = weak.upgrade() {
                    autostart.show();
                }
            }
        };
        let first = add.clone();
        view.connect_activate(move |_, position| add(position));
        search.connect_activate(move |_| first(0));
        dialog.set_focus(Some(&search));
        dialog.present(Some(parent));
    }
}

fn set_hidden(name: &OsString, source: Option<&Path>, hidden: bool) {
    let path = user_directory().join(name);
    let keyfile = glib::KeyFile::new();
    let flags = glib::KeyFileFlags::KEEP_COMMENTS | glib::KeyFileFlags::KEEP_TRANSLATIONS;
    let loaded = keyfile
        .load_from_file(&path, flags)
        .or_else(|_| match source {
            Some(source) => keyfile.load_from_file(source, flags),
            None => Err(glib::Error::new(glib::FileError::Noent, "no entry to copy")),
        });
    if let Err(error) = loaded {
        glib::g_warning!(LOG_DOMAIN, "cannot read {}: {error}", path.display());
        return;
    }
    keyfile.set_boolean(GROUP, "Hidden", hidden);
    save(&keyfile, &path);
}

fn start_at_login(app: &gio::AppInfo) {
    let (Some(id), Some(source)) = (
        app.id(),
        app.downcast_ref::<gio_unix::DesktopAppInfo>()
            .and_then(gio_unix::DesktopAppInfo::filename),
    ) else {
        return;
    };
    let keyfile = glib::KeyFile::new();
    if let Err(error) = keyfile.load_from_file(
        &source,
        glib::KeyFileFlags::KEEP_COMMENTS | glib::KeyFileFlags::KEEP_TRANSLATIONS,
    ) {
        glib::g_warning!(LOG_DOMAIN, "cannot read {}: {error}", source.display());
        return;
    }
    let _ = keyfile.remove_key(GROUP, "Hidden");
    save(&keyfile, &user_directory().join(id.as_str()));
}

fn save(keyfile: &glib::KeyFile, path: &Path) {
    let saved = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .map_err(|error| error.to_string())
        .and_then(|()| {
            keyfile
                .save_to_file(path)
                .map_err(|error| error.to_string())
        });
    if let Err(error) = saved {
        glib::g_warning!(LOG_DOMAIN, "cannot write {}: {error}", path.display());
    }
}
