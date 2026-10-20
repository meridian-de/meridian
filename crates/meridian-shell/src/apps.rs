//! The installed application a window belongs to, found by its app id,
//! which apps set to their desktop file's name or something close to it.

use gtk::gdk;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use gtk::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{MenuItem, View, picture};

type Listener = (u64, Rc<dyn Fn()>);

pub struct Apps {
    monitor: gio::AppInfoMonitor,
    found: RefCell<HashMap<String, Option<gio_unix::DesktopAppInfo>>>,
    listeners: RefCell<Vec<Listener>>,
    next_listener: Cell<u64>,
}

impl Apps {
    pub fn new() -> Rc<Self> {
        let apps = Rc::new(Self {
            monitor: gio::AppInfoMonitor::get(),
            found: RefCell::default(),
            listeners: RefCell::default(),
            next_listener: Cell::new(0),
        });
        // The monitor stays quiet until the list has been read once.
        let _ = gio::AppInfo::all();
        let weak = Rc::downgrade(&apps);
        apps.monitor.connect_changed(move |_| {
            if let Some(apps) = weak.upgrade() {
                apps.found.borrow_mut().clear();
                let listeners: Vec<_> = apps
                    .listeners
                    .borrow()
                    .iter()
                    .map(|(_, listener)| Rc::clone(listener))
                    .collect();
                for listener in listeners {
                    listener();
                }
            }
        });
        apps
    }

    /// Runs `listener` when apps are installed or removed.
    pub fn connect_changed(&self, listener: impl Fn() + 'static) -> u64 {
        let id = self.next_listener.get();
        self.next_listener.set(id + 1);
        self.listeners.borrow_mut().push((id, Rc::new(listener)));
        id
    }

    pub fn disconnect(&self, id: u64) {
        self.listeners.borrow_mut().retain(|(kept, _)| *kept != id);
    }

    pub fn for_app_id(&self, app_id: &str) -> Option<gio_unix::DesktopAppInfo> {
        if let Some(found) = self.found.borrow().get(app_id) {
            return found.clone();
        }
        let found = search(app_id);
        // Settings shows apps by the ids their windows give, after they are
        // removed too.
        if let (Some(app), Some(display)) = (&found, gdk::Display::default()) {
            meridian_apps::keep(app_id, app, &display);
        }
        self.found
            .borrow_mut()
            .insert(app_id.to_owned(), found.clone());
        found
    }
}

fn search(app_id: &str) -> Option<gio_unix::DesktopAppInfo> {
    if app_id.is_empty() {
        return None;
    }
    let lower = app_id.to_lowercase();
    if let Some(app) = [app_id, lower.as_str()]
        .into_iter()
        .find_map(|name| gio_unix::DesktopAppInfo::new(&format!("{name}.desktop")))
    {
        return Some(app);
    }
    let all: Vec<gio_unix::DesktopAppInfo> = gio::AppInfo::all()
        .into_iter()
        .filter_map(|app| app.downcast().ok())
        .collect();
    all.iter()
        .find(|app| {
            app.startup_wm_class()
                .is_some_and(|class| class.eq_ignore_ascii_case(app_id))
        })
        .or_else(|| all.iter().find(|app| named_like(app, app_id)))
        .cloned()
}

fn named_like(app: &gio_unix::DesktopAppInfo, app_id: &str) -> bool {
    let Some(id) = app.id() else {
        return false;
    };
    let id = id.strip_suffix(".desktop").unwrap_or(&id);
    let last = id.rsplit('.').next().unwrap_or(id);
    id.eq_ignore_ascii_case(app_id) || last.eq_ignore_ascii_case(app_id)
}

/// Whether `app` runs sandboxed, as Flatpak marks the entries it exports.
pub fn sandboxed(app: &gio_unix::DesktopAppInfo) -> bool {
    app.has_key("X-Flatpak")
}

/// `icon` as it shows `app`: with a mark at its lower end corner when the
/// app runs sandboxed.
pub fn marked(app: &gio_unix::DesktopAppInfo, icon: &impl IsA<gtk::Widget>) -> gtk::Widget {
    if !sandboxed(app) {
        return icon.as_ref().clone();
    }
    let overlay = gtk::Overlay::builder()
        .child(icon)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    let mark = sandbox_mark();
    mark.set_halign(gtk::Align::End);
    mark.set_valign(gtk::Align::End);
    overlay.add_overlay(&mark);
    overlay.upcast()
}

/// The symbol marking an app that runs sandboxed.
pub fn sandbox_mark() -> gtk::Image {
    gtk::Image::builder()
        .icon_name("package-x-generic-symbolic")
        .css_classes(["sandboxed"])
        .build()
}

/// Whether the app's desktop file has a New Window action.
pub fn offers_new_window(app: &gio_unix::DesktopAppInfo) -> bool {
    app.list_actions()
        .iter()
        .any(|action| action == "new-window")
}

/// Whether the app can have another window: as its entry says it has one
/// main window or not, else as a New Window action says it can; an app
/// started over D-Bus is taken to keep to its one, any other gets another by
/// starting again.
pub fn opens_more_windows(app: &gio_unix::DesktopAppInfo) -> bool {
    for key in ["SingleMainWindow", "X-GNOME-SingleWindow"] {
        if app.has_key(key) {
            return !app.boolean(key);
        }
    }
    offers_new_window(app) || !app.boolean("DBusActivatable")
}

/// Opens Settings at one of its pages, by the name its sidebar keeps it by.
pub fn open_settings_page(page: &str, display: &gdk::Display) {
    let command = gio_unix::DesktopAppInfo::new("org.meridian.Settings.desktop")
        .and_then(|settings| settings.commandline());
    let Some(command) = command else {
        tracing::warn!("meridian-settings is not installed");
        return;
    };
    // Field codes aside, as nothing is handed to it but the page.
    let command: Vec<String> = command
        .to_string_lossy()
        .split(' ')
        .filter(|word| !(word.len() == 2 && word.starts_with('%')))
        .map(str::to_owned)
        .chain([page.to_owned()])
        .collect();
    let started = gio::AppInfo::create_from_commandline(
        command.join(" "),
        Some(&gettext("Settings")),
        gio::AppInfoCreateFlags::SUPPORTS_STARTUP_NOTIFICATION,
    )
    .and_then(|settings| settings.launch(&[], Some(&launch_context(display))));
    if let Err(error) = started {
        tracing::warn!("could not open Settings at {page}: {error}");
    }
}

/// Opens `uri`, a file, a folder or a web page, with what opens it.
pub fn open_uri(widget: &impl IsA<gtk::Widget>, uri: &str) {
    let context = launch_context(&widget.display());
    if let Err(error) = gio::AppInfo::launch_default_for_uri(uri, Some(&context)) {
        tracing::warn!("nothing opens {uri}: {error}");
    }
}

/// How the shell starts apps on `display`: each in a systemd scope of its
/// own under app.slice, so what it uses is its own, apart from the shell's
/// and every other app's.
pub fn launch_context(display: &gdk::Display) -> gdk::AppLaunchContext {
    let context = display.app_launch_context();
    for name in meridian_watchdog::VARIABLES {
        context.unsetenv(name);
    }
    context.connect_launched(|_, app, platform_data| {
        let pid = glib::VariantDict::new(Some(platform_data))
            .lookup::<i32>("pid")
            .ok()
            .flatten()
            .and_then(|pid| u32::try_from(pid).ok());
        if let Some(pid) = pid {
            let id = app.id().unwrap_or_default();
            let id = id.trim_end_matches(".desktop").to_owned();
            glib::spawn_future_local(put_in_scope(id, pid));
        }
    });
    context
}

/// Moves the process an app started as into a scope named as systemd's
/// conventions for desktops have it: app-LAUNCHER-APPID-RANDOM.scope.
pub async fn put_in_scope(id: String, pid: u32) {
    let name = format!("app-meridian-{}-{pid}.scope", unit_escape(&id));
    let properties = vec![
        ("PIDs", vec![pid].to_variant()),
        ("Slice", "app.slice".to_variant()),
        ("CollectMode", "inactive-or-failed".to_variant()),
    ];
    let aux: Vec<(String, Vec<(String, glib::Variant)>)> = Vec::new();
    let arguments = (name.as_str(), "fail", properties, aux).to_variant();
    let started = match gio::bus_get_future(gio::BusType::Session).await {
        Ok(bus) => bus
            .call_future(
                Some("org.freedesktop.systemd1"),
                "/org/freedesktop/systemd1",
                "org.freedesktop.systemd1.Manager",
                "StartTransientUnit",
                Some(&arguments),
                None,
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
            .map(drop),
        Err(error) => Err(error),
    };
    if let Err(error) = started {
        tracing::warn!("{id} stays out of a scope: {error}");
    }
}

fn unit_escape(name: &str) -> String {
    name.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b':' | b'_' | b'.' => {
                char::from(byte).to_string()
            }
            _ => format!("\\x{byte:02x}"),
        })
        .collect()
}

/// The menu of `app` the dock, Show Apps and Search all give it: `lead`,
/// then New Window, where the app can have another, with what its desktop
/// entry offers, then Pin to Dock or Unpin from Dock as `pinned` says, or
/// neither with no dock to pin to, and `last`. Its own items run the
/// actions of `group` on `key`: `new-window`, `pin`, `unpin`, and `run`
/// with the name of the entry's action too.
pub fn app_menu(
    app: &gio_unix::DesktopAppInfo,
    key: &str,
    group: &str,
    lead: &[gio::MenuItem],
    pinned: Option<bool>,
    last: &[gio::MenuItem],
) -> gio::Menu {
    let item = |label: &str, action: &str, target: glib::Variant| {
        let item = gio::MenuItem::new(Some(label), None);
        item.set_action_and_target_value(Some(&format!("{group}.{action}")), Some(&target));
        item
    };
    let mut doing = Vec::new();
    if opens_more_windows(app) {
        doing.push(item(&gettext("New Window"), "new-window", key.to_variant()));
    }
    for action in app.list_actions() {
        if action != "new-window" {
            let target = (key, action.as_str()).to_variant();
            doing.push(item(&app.action_name(&action), "run", target));
        }
    }
    let mut keeping = Vec::new();
    match pinned {
        Some(true) => keeping.push(item(&gettext("Unpin from Dock"), "unpin", key.to_variant())),
        Some(false) => keeping.push(item(&gettext("Pin to Dock"), "pin", key.to_variant())),
        None => {}
    }
    keeping.extend_from_slice(last);
    crate::menu::sections(&[lead, &doing, &keeping])
}

/// What an app's menu does but open it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppChoice {
    NewWindow,
    /// One of the actions its desktop entry offers, by name.
    Run(String),
    /// Pins it to the dock, or unpins it.
    Pin(bool),
}

/// The menu of `app` as [`app_menu`] has it, drawn by Meridian's toolkit:
/// each of its own items tells what `chose` makes of what it does.
pub fn app_menu_items<M>(
    app: &gio_unix::DesktopAppInfo,
    lead: Vec<MenuItem<M>>,
    pinned: Option<bool>,
    last: Vec<MenuItem<M>>,
    chose: impl Fn(AppChoice) -> M,
) -> Vec<Vec<MenuItem<M>>> {
    let mut doing = Vec::new();
    if opens_more_windows(app) {
        doing.push(MenuItem::new(
            gettext("New Window"),
            chose(AppChoice::NewWindow),
        ));
    }
    for action in app.list_actions() {
        if action != "new-window" {
            doing.push(MenuItem::new(
                app.action_name(&action),
                chose(AppChoice::Run(action.to_string())),
            ));
        }
    }
    let mut keeping = Vec::new();
    match pinned {
        Some(true) => keeping.push(MenuItem::new(
            gettext("Unpin from Dock"),
            chose(AppChoice::Pin(false)),
        )),
        Some(false) => keeping.push(MenuItem::new(
            gettext("Pin to Dock"),
            chose(AppChoice::Pin(true)),
        )),
        None => {}
    }
    keeping.extend(last);
    vec![lead, doing, keeping]
}

/// `icon` as a view `size` pixels square: the icon theme's by its first
/// name, or the picture in its file.
pub fn icon_view<M>(icon: &gio::Icon, size: f32) -> View<M> {
    if let Some(path) = icon
        .downcast_ref::<gio::FileIcon>()
        .and_then(|icon| icon.file().path())
    {
        return picture(path).least(size, size);
    }
    let name = icon
        .downcast_ref::<gio::ThemedIcon>()
        .and_then(|themed| themed.names().first().map(ToString::to_string))
        .unwrap_or_else(|| "application-x-executable".to_owned());
    meridian_toolkit::icon(name, size)
}

const DEFAULT_BROWSER: &str = "default:browser";
const DEFAULT_TERMINAL: &str = "default:terminal";

const TERMINALS: [&str; 7] = [
    "org.gnome.Ptyxis.desktop",
    "org.gnome.Console.desktop",
    "foot.desktop",
    "Alacritty.desktop",
    "kitty.desktop",
    "org.kde.konsole.desktop",
    "xterm.desktop",
];

/// The desktop file ids of the apps pinned to the dock, in order, the
/// default browser and terminal as the apps they are now.
pub fn pinned(settings: &gio::Settings) -> Vec<String> {
    settings
        .strv("favorite-apps")
        .iter()
        .filter_map(|id| match id.as_str() {
            DEFAULT_BROWSER | DEFAULT_TERMINAL => default_app(id),
            id => Some(id.to_owned()),
        })
        .collect()
}

/// Pins `ids`, in order. The default browser or terminal stays pinned as
/// whichever is the default while it was pinned as such.
pub fn set_pinned(settings: &gio::Settings, ids: &[String]) {
    let mut kept: Vec<String> = ids.to_vec();
    for default in [DEFAULT_BROWSER, DEFAULT_TERMINAL] {
        if settings
            .strv("favorite-apps")
            .iter()
            .any(|id| id == default)
            && let Some(app) = default_app(default)
            && let Some(place) = kept.iter().position(|id| *id == app)
        {
            default.clone_into(&mut kept[place]);
        }
    }
    let kept: Vec<&str> = kept.iter().map(String::as_str).collect();
    if let Err(error) = settings.set_strv("favorite-apps", kept) {
        tracing::warn!("cannot pin {ids:?}: {error}");
    }
}

fn default_app(default: &str) -> Option<String> {
    if default == DEFAULT_BROWSER {
        gio::AppInfo::default_for_uri_scheme("https")
            .and_then(|app| app.id())
            .map(Into::into)
    } else {
        default_terminal()
    }
}

fn default_terminal() -> Option<String> {
    let installed = |id: &str| gio_unix::DesktopAppInfo::new(id).is_some();
    let desktops: Vec<String> = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|desktop| !desktop.is_empty())
        .map(|desktop| format!("{}-xdg-terminals.list", desktop.to_lowercase()))
        .chain(["xdg-terminals.list".to_owned()])
        .collect();
    let listed = std::iter::once(glib::user_config_dir())
        .chain(glib::system_config_dirs())
        .flat_map(|folder| desktops.iter().map(move |list| folder.join(list)))
        .filter_map(|list| std::fs::read_to_string(list).ok())
        .find_map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with(['#', '-']))
                .map(|line| line.trim_start_matches('+'))
                .map(|line| line.split_once(':').map_or(line, |(id, _)| id))
                .find(|id| installed(id))
                .map(str::to_owned)
        });
    listed
        .or_else(|| {
            TERMINALS
                .into_iter()
                .find(|id| installed(id))
                .map(str::to_owned)
        })
        .or_else(|| {
            gio::AppInfo::all()
                .into_iter()
                .filter_map(|app| app.downcast::<gio_unix::DesktopAppInfo>().ok())
                .filter(gio::prelude::AppInfoExt::should_show)
                .find(|app| {
                    app.categories().is_some_and(|categories| {
                        categories
                            .split(';')
                            .any(|category| category == "TerminalEmulator")
                    })
                })
                .and_then(|app| app.id())
                .map(Into::into)
        })
}

/// Pins the app whose desktop file is `id` to the dock, at its end, or
/// unpins it, in `org.meridian.dock`.
pub fn pin_to_dock(settings: &gio::Settings, id: &str, pinned: bool) {
    let mut ids = self::pinned(settings);
    ids.retain(|kept| kept != id);
    if pinned {
        ids.push(id.to_owned());
    }
    set_pinned(settings, &ids);
}

/// Starts `app` on `files`.
pub fn open_with(app: &gio_unix::DesktopAppInfo, files: &[gio::File], display: &gdk::Display) {
    if let Err(error) = app.launch(files, Some(&launch_context(display))) {
        tracing::warn!(
            "could not open files with {}: {error}",
            app.id().unwrap_or_default()
        );
    }
}

/// Starts `app`, or asks it for a new window when `new_window` is set and
/// it offers one, the way `display` launches apps.
pub fn launch(app: &gio_unix::DesktopAppInfo, new_window: bool, display: &gdk::Display) {
    let context = launch_context(display);
    if new_window && offers_new_window(app) {
        app.launch_action("new-window", Some(&context));
    } else if let Err(error) = app.launch(&[], Some(&context)) {
        tracing::warn!("could not start {}: {error}", app.id().unwrap_or_default());
    }
}
