//! The installed application a window belongs to, found by its app id,
//! which apps set to their desktop file's name or something close to it.

use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    ffi::OsStr,
    fs,
    os::unix::ffi::OsStrExt,
    path::Path,
    rc::Rc,
};

use gio::prelude::*;
use meridian_i18n::gettext;
use std::path::PathBuf;

use meridian_toolkit::{
    Align, Image, MenuItem, Spring, View, WidgetLayout, WidgetLook, WidgetMotion, empty, icon,
    image, overlay, paint, picture,
};

const NOTIFIED_DOT: f32 = 0.22;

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
        if let Some(app) = &found {
            meridian_apps::keep(app_id, app);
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

/// The Flatpak app a process of `cgroup` runs in, from the scope Flatpak
/// starts each app in: app-flatpak-ID-NUMBER.scope.
pub fn flatpak_of(cgroup: &str) -> Option<String> {
    let scope = cgroup
        .lines()
        .find_map(|line| line.rsplit('/').next()?.strip_prefix("app-flatpak-"))?
        .strip_suffix(".scope")?;
    let (app, number) = scope.rsplit_once('-')?;
    number
        .chars()
        .all(|digit| digit.is_ascii_digit())
        .then(|| app.to_owned())
}

const INTERPRETERS: [&str; 7] = ["python", "perl", "ruby", "node", "java", "bash", "sh"];

/// The app a process is: a Flatpak's id, from the scope it runs in, else
/// the name of its program, or of the script an interpreter runs.
pub fn app_of(pid: u32) -> Option<String> {
    let process = Path::new("/proc").join(pid.to_string());
    if let Some(app) = fs::read_to_string(process.join("cgroup"))
        .ok()
        .and_then(|cgroup| flatpak_of(&cgroup))
    {
        return Some(app);
    }
    let program = fs::read_link(process.join("exe")).ok()?;
    let name = program.file_name()?.to_str()?.to_owned();
    if !INTERPRETERS
        .iter()
        .any(|interpreter| name.starts_with(interpreter))
    {
        return Some(name);
    }
    let arguments = fs::read(process.join("cmdline")).ok()?;
    let script = arguments
        .split(|&byte| byte == 0)
        .skip(1)
        .find(|argument| !argument.is_empty() && !argument.starts_with(b"-"))?;
    Path::new(OsStr::from_bytes(script))
        .file_name()?
        .to_str()
        .map(str::to_owned)
}

/// Whether `app` runs sandboxed, as Flatpak marks the entries it exports.
pub fn sandboxed(app: &gio_unix::DesktopAppInfo) -> bool {
    app.has_key("X-Flatpak")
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

/// Opens Settings.
pub fn open_settings() {
    if let Some(settings) = gio_unix::DesktopAppInfo::new("org.meridian.Settings.desktop") {
        launch(&settings, false);
    } else {
        tracing::warn!("meridian-settings is not installed");
    }
}

/// Opens Settings at one of its pages, by the name its sidebar keeps it by.
pub fn open_settings_page(page: &str) {
    start_settings(&[page]);
}

/// Opens the settings of the applet `instance`, on the page of `place`,
/// "panel" or "dock", where its applets are set.
pub fn open_applet_settings(place: &str, instance: &str) {
    start_settings(&[place, instance]);
}

fn start_settings(arguments: &[&str]) {
    let command = gio_unix::DesktopAppInfo::new("org.meridian.Settings.desktop")
        .and_then(|settings| settings.commandline());
    let Some(command) = command else {
        tracing::warn!("meridian-settings is not installed");
        return;
    };
    // Field codes aside, as nothing is handed to it but the arguments.
    let command: Vec<String> = command
        .to_string_lossy()
        .split(' ')
        .filter(|word| !(word.len() == 2 && word.starts_with('%')))
        .map(str::to_owned)
        .chain(
            arguments
                .iter()
                .map(|argument| glib::shell_quote(argument).to_string_lossy().into_owned()),
        )
        .collect();
    let page = arguments.join(" ");
    let Some(context) = launch_context(&page) else {
        return;
    };
    let started = gio::AppInfo::create_from_commandline(
        command.join(" "),
        Some(&gettext("Settings")),
        gio::AppInfoCreateFlags::SUPPORTS_STARTUP_NOTIFICATION,
    )
    .and_then(|settings| settings.launch(&[], Some(&context)));
    if let Err(error) = started {
        tracing::warn!("could not open Settings at {page}: {error}");
    }
}

thread_local! {
    static DISPLAY: OnceCell<meridian_toolkit::Display> = const { OnceCell::new() };
}

/// Starts apps from `display` from now on.
pub fn start_from(display: &meridian_toolkit::Display) {
    DISPLAY.with(|kept| {
        let _ = kept.set(display.clone());
    });
}

/// How the shell starts apps: each in a systemd scope of its own under
/// app.slice, so what it uses is its own, apart from the shell's and every
/// other app's. None before there is a display to start `what` from.
pub fn launch_context(what: &str) -> Option<gio::AppLaunchContext> {
    let Some(context) =
        DISPLAY.with(|display| display.get().map(meridian_toolkit::Display::launch_context))
    else {
        tracing::warn!("no display to start {what} from");
        return None;
    };
    for name in meridian_watchdog::VARIABLES {
        context.unsetenv(name);
    }
    context.connect_launched(|context, app, platform_data| {
        let data = glib::VariantDict::new(Some(platform_data));
        let pid = data
            .lookup::<i32>("pid")
            .ok()
            .flatten()
            .and_then(|pid| u32::try_from(pid).ok());
        let token = ["activation-token", "startup-notification-id"]
            .into_iter()
            .find_map(|key| data.lookup::<String>(key).ok().flatten())
            .or_else(|| given_token(context));
        if let Some(pid) = pid {
            let id = app.id().unwrap_or_default();
            let id = id.trim_end_matches(".desktop").to_owned();
            glib::spawn_future_local(put_in_scope(id, pid));
            if let Some(token) = token {
                tell_when_ended(pid, token);
            }
        }
    });
    Some(context)
}

fn app_context(app: &gio_unix::DesktopAppInfo) -> Option<gio::AppLaunchContext> {
    let id = app.id().unwrap_or_default();
    let context = launch_context(&id)?;
    if !app.boolean("StartupNotify") {
        let app_id = id.trim_end_matches(".desktop");
        let token = DISPLAY.with(|display| display.get()?.activation_token(Some(app_id)));
        if let Some(token) = token {
            context.setenv(TOKEN, &token);
            context.setenv("DESKTOP_STARTUP_ID", &token);
        }
    }
    Some(context)
}

const TOKEN: &str = "XDG_ACTIVATION_TOKEN";

fn given_token(context: &gio::AppLaunchContext) -> Option<String> {
    context.environment().iter().find_map(|variable| {
        variable
            .to_str()?
            .strip_prefix(TOKEN)?
            .strip_prefix('=')
            .map(str::to_owned)
    })
}

/// Tells Meridian once the process an app was started as with `token`
/// ends, so that the launch, if it opened no window, shows no longer.
fn tell_when_ended(pid: u32, token: String) {
    let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return;
    };
    let pidfd = match rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()) {
        Ok(pidfd) => pidfd,
        Err(error) => {
            tracing::debug!("the end of {pid:?} cannot be waited for: {error}");
            return;
        }
    };
    let raw = std::os::fd::AsRawFd::as_raw_fd(&pidfd);
    glib_unix::unix_fd_add_local(raw, glib::IOCondition::IN, move |_, _| {
        let _ended = &pidfd;
        crate::session::tell_meridian(&format!("launch-ended {token}"));
        glib::ControlFlow::Break
    });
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

/// What an app's menu does but open it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppChoice {
    NewWindow,
    /// One of the actions its desktop entry offers, by name.
    Run(String),
    /// Pins it to the dock, or unpins it.
    Pin(bool),
}

/// The menu of `app` the dock, Show Apps and Search all give it: `lead`,
/// then New Window, where the app can have another, with what its desktop
/// entry offers, then Pin to Dock or Unpin from Dock as `pinned` says, or
/// neither with no dock to pin to, and `last`. Each of its own items tells
/// what `chose` makes of what it does.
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

/// What an icon shows.
#[derive(Clone)]
pub enum Face {
    Icon(gio::Icon),
    Named(String),
    /// What a window of no installed app set as its icon.
    Image(Image),
    /// The picture in a file, as a program applet shows.
    Picture(PathBuf),
}

impl Face {
    /// The icon a program names: the picture in a file at an absolute
    /// path, else the icon theme's.
    pub fn named(icon: String) -> Self {
        if icon.starts_with('/') {
            Self::Picture(PathBuf::from(icon))
        } else {
            Self::Named(icon)
        }
    }

    pub fn view<M: 'static>(&self, size: f32) -> View<M> {
        match self {
            Self::Icon(gicon) => icon_view(gicon, size),
            Self::Named(name) => icon(name.clone(), size).into(),
            Self::Image(held) => image(held).min_size(size, size),
            Self::Picture(path) => picture(path.clone()).min_size(size, size),
        }
    }
}

/// `icon`, `size` across, with a dot in the accent color over its top
/// right while `dotted`: its app has notifications listed.
pub fn with_dot<M: 'static>(icon: View<M>, size: f32, dotted: bool) -> View<M> {
    let across = size * NOTIFIED_DOT;
    let dot = empty()
        .min_size(across, across)
        .radius(across / 2.0)
        .background(paint::ACCENT_TEXT)
        .opacity(if dotted { 1.0 } else { 0.0 })
        .animate(Spring::QUICK)
        .align(Align::End, Align::Start);
    overlay![icon, dot].min_size(size, size)
}

/// The face of the app of `windows`, installed as `app` or not: its
/// installed icon first, then the icon a window set for itself.
pub fn face_of(app: Option<&gio_unix::DesktopAppInfo>, windows: &[crate::wayland::Window]) -> Face {
    let own = windows
        .iter()
        .find(|window| window.icon_image.is_some() || window.icon_name.is_some());
    if let Some(icon) = app.and_then(gio::prelude::AppInfoExt::icon) {
        Face::Icon(icon)
    } else if let Some(image) = own.and_then(|window| window.icon_image.clone()) {
        Face::Image(image)
    } else if let Some(name) = own.and_then(|window| window.icon_name.clone()) {
        Face::Named(name)
    } else {
        Face::Named("application-x-executable".to_owned())
    }
}

pub use meridian_toolkit::gio_icon as icon_view;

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
pub fn open_with(app: &gio_unix::DesktopAppInfo, files: &[gio::File]) {
    let id = app.id().unwrap_or_default();
    let Some(context) = app_context(app) else {
        return;
    };
    if let Err(error) = app.launch(files, Some(&context)) {
        tracing::warn!("could not open files with {id}: {error}");
    }
}

/// Opens `uri` with what opens it.
pub fn open_uri(uri: &str) {
    let Some(context) = launch_context(uri) else {
        return;
    };
    if let Err(error) = gio::AppInfo::launch_default_for_uri(uri, Some(&context)) {
        tracing::warn!("nothing opens {uri}: {error}");
    }
}

/// Runs the action of `app`'s desktop entry named `action`.
pub fn run_action(app: &gio_unix::DesktopAppInfo, action: &str) {
    if let Some(context) = app_context(app) {
        app.launch_action(action, Some(&context));
    }
}

/// Starts `app`, or asks it for a new window when `new_window` is set and
/// it offers one.
pub fn launch(app: &gio_unix::DesktopAppInfo, new_window: bool) {
    if new_window && offers_new_window(app) {
        run_action(app, "new-window");
        return;
    }
    let id = app.id().unwrap_or_default();
    let Some(context) = app_context(app) else {
        return;
    };
    if let Err(error) = app.launch(&[], Some(&context)) {
        tracing::warn!("could not start {id}: {error}");
    }
}

/// The software manager that can show `app`'s page, where one is
/// installed: the one opening appstream links, which a sandboxed one does
/// only for an app as sandboxed as it, the system's own apps being out of
/// its sight.
pub fn page_shown_by(app: &gio_unix::DesktopAppInfo) -> Option<gio_unix::DesktopAppInfo> {
    let manager = gio::AppInfo::default_for_uri_scheme("appstream")?
        .downcast::<gio_unix::DesktopAppInfo>()
        .ok()?;
    (sandboxed(app) || !sandboxed(&manager)).then_some(manager)
}

/// Opens `app`'s page in the software manager that can show it.
pub fn show_page(app: &gio_unix::DesktopAppInfo) {
    let (Some(manager), Some(id)) = (page_shown_by(app), app.id()) else {
        return;
    };
    let uri = format!("appstream://{}", id.trim_end_matches(".desktop"));
    let Some(context) = app_context(&manager) else {
        return;
    };
    if let Err(error) = manager.launch_uris(&[&uri], Some(&context)) {
        tracing::warn!("could not open {uri}: {error}");
    }
}

/// Brings back the window of `app` used last, dialogs aside, or starts it
/// while it has none.
pub fn bring_up(shell: &crate::Shell, app: &gio_unix::DesktopAppInfo) {
    let id = app.id();
    let window = shell
        .wayland
        .windows()
        .into_iter()
        .filter(|window| window.parent.is_none())
        .filter(|window| {
            id.is_some()
                && shell
                    .apps
                    .for_app_id(&window.app_id)
                    .and_then(|found| found.id())
                    == id
        })
        .max_by_key(|window| (window.last_active, window.id));
    match window {
        Some(window) => shell.wayland.activate(window.id),
        None => launch(app, false),
    }
}

#[cfg(test)]
mod tests {
    use super::flatpak_of;

    #[test]
    fn a_flatpak_is_known_by_the_scope_it_runs_in() {
        let cgroup = "0::/user.slice/user-1000.slice/user@1000.service/app.slice/\
                      app-flatpak-org.localsend.localsend_app-3625.scope\n";
        assert_eq!(
            flatpak_of(cgroup).as_deref(),
            Some("org.localsend.localsend_app")
        );
        assert_eq!(
            flatpak_of("0::/user.slice/user-1000.slice/session-2.scope\n"),
            None
        );
    }
}
