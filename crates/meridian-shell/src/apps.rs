//! The installed application a window belongs to, found by its app id,
//! which apps set to their desktop file's name or something close to it.

use meridian_locale::tr;
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::HashMap,
    ffi::OsStr,
    fs,
    os::{fd::AsFd, unix::ffi::OsStrExt},
    path::Path,
    rc::Rc,
};

use meridian_config::groups;
use meridian_desktop::{
    Action, DesktopEntry, Target,
    apps::Watcher,
    defaults::Associations,
    launch::{self, Launch},
    mime::Database,
    terminal,
};
use std::path::PathBuf;

use meridian_toolkit::{
    Align, Image, MenuItem, Spring, View, WidgetLayout, WidgetLook, WidgetMotion,
    canvas::{DropShadow, Point},
    empty, icon, image, overlay, paint, picture, themed_icon,
};

use zbus::zvariant::Value;

use crate::config;

const NOTIFIED_DOT: f32 = 0.22;
const SANDBOX_MARK: &str = "package-x-generic-symbolic";
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];

type Listener = (u64, Rc<dyn Fn()>);

thread_local! {
    static INSTALLED: RefCell<Option<Rc<[DesktopEntry]>>> = RefCell::default();
}

/// Every app installed, read again once one is installed or removed.
pub fn installed() -> Rc<[DesktopEntry]> {
    INSTALLED.with_borrow_mut(|kept| {
        kept.get_or_insert_with(|| meridian_desktop::apps::all().into())
            .clone()
    })
}

/// The apps listed: those whose entries let them show here.
pub fn shown() -> Vec<DesktopEntry> {
    installed()
        .iter()
        .filter(|app| app.shows())
        .cloned()
        .collect()
}

/// The app installed as the desktop file `id`, `.desktop` at its end or
/// not.
pub fn find(id: &str) -> Option<DesktopEntry> {
    let id = id.strip_suffix(".desktop").unwrap_or(id);
    installed().iter().find(|app| app.app_id() == id).cloned()
}

pub struct Apps {
    watcher: Option<RefCell<Watcher>>,
    found: RefCell<HashMap<String, Option<DesktopEntry>>>,
    listeners: RefCell<Vec<Listener>>,
    next_listener: Cell<u64>,
    reading: Cell<bool>,
    again: Cell<bool>,
}

impl Apps {
    pub fn new() -> Rc<Self> {
        let watcher = Watcher::new()
            .inspect_err(|error| tracing::warn!("apps installed later are not heard of: {error}"))
            .ok();
        let fd = watcher
            .as_ref()
            .and_then(|watcher| watcher.as_fd().try_clone_to_owned().ok());
        let apps = Rc::new(Self {
            watcher: watcher.map(RefCell::new),
            found: RefCell::default(),
            listeners: RefCell::default(),
            next_listener: Cell::new(0),
            reading: Cell::new(false),
            again: Cell::new(false),
        });
        if let Some(fd) = fd {
            let weak = Rc::downgrade(&apps);
            let following = meridian_loop::readable(fd, move || {
                let Some(apps) = weak.upgrade() else {
                    return false;
                };
                if apps
                    .watcher
                    .as_ref()
                    .is_some_and(|watcher| watcher.borrow_mut().changed())
                {
                    apps.changed();
                }
                true
            });
            match following {
                Ok(following) => following.keep(),
                Err(error) => tracing::warn!("apps installed later are not heard of: {error}"),
            }
        }
        apps
    }

    fn changed(self: &Rc<Self>) {
        if self.reading.get() {
            self.again.set(true);
            return;
        }
        self.reading.set(true);
        let weak = Rc::downgrade(self);
        meridian_loop::spawn(async move {
            loop {
                let Ok(entries) = meridian_loop::off_thread(meridian_desktop::apps::all).await
                else {
                    if let Some(apps) = weak.upgrade() {
                        apps.reading.set(false);
                        apps.again.set(false);
                    }
                    return;
                };
                let Some(apps) = weak.upgrade() else {
                    return;
                };
                INSTALLED.set(Some(entries.into()));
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
                if !apps.again.replace(false) {
                    apps.reading.set(false);
                    return;
                }
            }
        });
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

    pub fn for_app_id(&self, app_id: &str) -> Option<DesktopEntry> {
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

fn search(app_id: &str) -> Option<DesktopEntry> {
    if app_id.is_empty() {
        return None;
    }
    let all = installed();
    let lower = app_id.to_lowercase();
    if let Some(app) = [app_id, lower.as_str()].into_iter().find_map(|name| {
        let id = format!("{name}.desktop");
        all.iter().find(|app| app.id() == id)
    }) {
        return Some(app.clone());
    }
    all.iter()
        .find(|app| {
            app.startup_wm_class()
                .is_some_and(|class| class.eq_ignore_ascii_case(app_id))
        })
        .or_else(|| all.iter().find(|app| named_like(app, app_id)))
        .cloned()
}

impl Drop for Apps {
    fn drop(&mut self) {
        INSTALLED.take();
    }
}

fn named_like(app: &DesktopEntry, app_id: &str) -> bool {
    let id = app.app_id();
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
pub fn sandboxed(app: &DesktopEntry) -> bool {
    app.string("X-Flatpak").is_some()
}

/// The New Window action of the app's desktop file, if it has one.
pub fn new_window_action(app: &DesktopEntry) -> Option<Action> {
    app.actions()
        .into_iter()
        .find(|action| action.id == "new-window")
}

/// Whether the app can have another window: as its entry says it has one
/// main window or not, else as a New Window action says it can; an app
/// started over D-Bus is taken to keep to its one, any other gets another by
/// starting again.
pub fn opens_more_windows(app: &DesktopEntry) -> bool {
    for key in ["SingleMainWindow", "X-GNOME-SingleWindow"] {
        if app.string(key).is_some() {
            return !app.boolean(key);
        }
    }
    new_window_action(app).is_some() || !app.dbus_activatable()
}

const SETTINGS: &str = "org.meridian.Settings.desktop";

/// Opens Settings.
pub fn open_settings() {
    if let Some(settings) = find(SETTINGS) {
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
    let settings = find(SETTINGS);
    let command = settings
        .as_ref()
        .and_then(|settings| settings.commands(&[]))
        .and_then(|commands| commands.into_iter().next());
    let (Some(settings), Some(mut command)) = (settings, command) else {
        tracing::warn!("meridian-settings is not installed");
        return;
    };
    command.extend(arguments.iter().map(|argument| (*argument).to_owned()));
    start(settings, Start::Command(command));
}

thread_local! {
    static DISPLAY: OnceCell<meridian_toolkit::Display> = const { OnceCell::new() };
    static TYPES: OnceCell<Rc<Database>> = const { OnceCell::new() };
}

/// Starts apps from `display` from now on.
pub fn start_from(display: &meridian_toolkit::Display) {
    DISPLAY.with(|kept| {
        let _ = kept.set(display.clone());
    });
}

/// The file types, read once.
pub fn types() -> Rc<Database> {
    TYPES.with(|types| Rc::clone(types.get_or_init(|| Rc::new(Database::load()))))
}

enum Start {
    Open(Vec<Target>),
    Action(Action),
    Command(Vec<String>),
}

const TERMINALS: [&str; 7] = [
    "org.gnome.Ptyxis.desktop",
    "org.gnome.Console.desktop",
    "foot.desktop",
    "Alacritty.desktop",
    "kitty.desktop",
    "org.kde.konsole.desktop",
    "xterm.desktop",
];

/// Starts `app` as `how` says, with an activation token for it even when
/// its entry does not say it takes one, so that an app that does use the
/// token comes forward. Each process it starts as goes into a scope of its own, and
/// Meridian is told when it ends.
fn start(app: DesktopEntry, how: Start) {
    let token = DISPLAY.with(|display| display.get()?.activation_token(Some(app.app_id())));
    let terminal = app
        .terminal()
        .then(|| {
            let all = installed();
            terminal::preferred(&all, &TERMINALS).cloned()
        })
        .flatten();
    meridian_loop::spawn(async move {
        let bus = meridian_loop::bus::session()
            .await
            .inspect_err(|error| tracing::warn!("no session bus to start apps on: {error}"))
            .ok();
        let launching = Launch {
            token: token.clone(),
            environment: meridian_watchdog::VARIABLES
                .iter()
                .map(|name| ((*name).to_owned(), None))
                .collect(),
            terminal: terminal.as_ref(),
            bus: bus.as_ref(),
            scope: true,
        };
        let started = match how {
            Start::Open(targets) => launch::launch(&app, &targets, &launching).await,
            Start::Action(action) => launch::launch_action(&app, &action, &launching).await,
            Start::Command(command) => {
                launch::run(&app, command, &launching).map(|launched| vec![launched])
            }
        };
        match started {
            Ok(started) => {
                for launched in started {
                    if !launched.scoped {
                        meridian_loop::spawn(put_in_scope(app.app_id().to_owned(), launched.pid));
                    }
                }
            }
            Err(error) => tracing::warn!("{error}"),
        }
    });
}

/// Builds an `async_process::Command` wrapped in `systemd-run --user --scope`
/// under `slice` when user systemd is available, returning `(command, scoped)`.
pub fn scoped_command(
    program: &str,
    unit_prefix: &str,
    slice: &str,
    description: Option<&str>,
) -> (async_process::Command, bool) {
    if let Some((systemd_run, prefix)) =
        meridian_desktop::system::scope_prefix(unit_prefix, slice, description)
    {
        let mut command = async_process::Command::new(systemd_run);
        command.args(prefix).arg(program);
        (command, true)
    } else {
        (async_process::Command::new(program), false)
    }
}

/// Moves the process an app started as into a scope named as systemd's
/// conventions for desktops have it: app-LAUNCHER-APPID-RANDOM.scope.
pub async fn put_in_scope(id: String, pid: u32) {
    let name = format!(
        "app-meridian-{}-{pid}.scope",
        meridian_desktop::system::unit_escape(&id)
    );
    let properties = vec![
        ("PIDs", Value::from(vec![pid])),
        ("Slice", Value::from("app.slice")),
        ("CollectMode", Value::from("inactive-or-failed")),
    ];
    let aux: Vec<(&str, Vec<(&str, Value<'_>)>)> = Vec::new();
    let started = async {
        meridian_loop::bus::session()
            .await?
            .call_method(
                Some("org.freedesktop.systemd1"),
                "/org/freedesktop/systemd1",
                Some("org.freedesktop.systemd1.Manager"),
                "StartTransientUnit",
                &(name.as_str(), "fail", properties, aux),
            )
            .await
    };
    if let Err(error) = started.await {
        tracing::warn!("{id} stays out of a scope: {error}");
    }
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
    app: &DesktopEntry,
    lead: Vec<MenuItem<M>>,
    pinned: Option<bool>,
    last: Vec<MenuItem<M>>,
    chose: impl Fn(AppChoice) -> M,
) -> Vec<Vec<MenuItem<M>>> {
    let mut doing = Vec::new();
    if opens_more_windows(app) {
        doing.push(MenuItem::new(
            tr!("new-window"),
            chose(AppChoice::NewWindow),
        ));
    }
    for action in app.actions() {
        if action.id != "new-window" {
            doing.push(MenuItem::new(action.name, chose(AppChoice::Run(action.id))));
        }
    }
    let mut keeping = Vec::new();
    match pinned {
        Some(true) => keeping.push(MenuItem::new(
            tr!("unpin-from-dock"),
            chose(AppChoice::Pin(false)),
        )),
        Some(false) => keeping.push(MenuItem::new(
            tr!("pin-to-dock"),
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
    /// The icon theme's by the first of these names it has.
    Themed(Vec<String>),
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

    /// The face of an app's icon.
    pub fn of_app(app: &DesktopEntry) -> Option<Self> {
        app.icon().map(|icon| match icon {
            meridian_desktop::Icon::Named(name) => Self::Named(name),
            meridian_desktop::Icon::File(path) => Self::Picture(path),
        })
    }

    pub fn view<M: 'static>(&self, size: f32) -> View<M> {
        match self {
            Self::Themed(names) => themed_icon(names.clone(), size).into(),
            Self::Named(name) => icon(name.clone(), size).into(),
            Self::Image(held) => image(held).min_size(size, size),
            Self::Picture(path) => picture(path.clone()).min_size(size, size),
        }
    }
}

/// The face of `app`'s icon, or of a program with none.
pub fn app_face(app: Option<&DesktopEntry>) -> Face {
    app.and_then(Face::of_app)
        .unwrap_or_else(|| Face::Named("application-x-executable".to_owned()))
}

/// The icon of `app`, `size` across.
pub fn app_icon<M: 'static>(app: &DesktopEntry, size: f32) -> View<M> {
    app_face(Some(app)).view(size)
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
    overlay![icon, dot].min_size(size, size).into()
}

/// `icon` with the mark of an app that runs sandboxed, `mark` across, when
/// `app` does.
pub fn marked<M: 'static>(app: &DesktopEntry, icon: View<M>, mark: f32) -> View<M> {
    if !sandboxed(app) {
        return icon;
    }
    let shadow = |y: f32, blur: f32, alpha: f32| DropShadow {
        offset: Point { x: 0.0, y },
        blur,
        color: [0.0, 0.0, 0.0, alpha],
    };
    let mark = meridian_toolkit::icon(SANDBOX_MARK, mark)
        .color(WHITE)
        .drop_shadow(shadow(1.0, 2.0, 0.7))
        .drop_shadow(shadow(0.0, 1.0, 0.5))
        .align(Align::End, Align::End);
    overlay![icon, mark].into()
}

/// The face of the app of `windows`, installed as `app` or not: its
/// installed icon first, then the icon a window set for itself.
pub fn face_of(app: Option<&DesktopEntry>, windows: &[crate::wayland::Window]) -> Face {
    let own = windows
        .iter()
        .find(|window| window.icon_image.is_some() || window.icon_name.is_some());
    if let Some(face) = app.and_then(Face::of_app) {
        face
    } else if let Some(image) = own.and_then(|window| window.icon_image.clone()) {
        Face::Image(image)
    } else if let Some(name) = own.and_then(|window| window.icon_name.clone()) {
        Face::Named(name)
    } else {
        Face::Named("application-x-executable".to_owned())
    }
}

const DEFAULT_BROWSER: &str = "default:browser";
const DEFAULT_TERMINAL: &str = "default:terminal";

/// The desktop file ids of the apps pinned to the dock, in order, the
/// default browser and terminal as the apps they are now.
pub fn pinned() -> Vec<String> {
    config::get::<groups::Dock>()
        .favorite_apps
        .iter()
        .filter_map(|id| match id.as_str() {
            DEFAULT_BROWSER | DEFAULT_TERMINAL => default_app(id),
            id => Some(id.to_owned()),
        })
        .collect()
}

/// Pins `ids`, in order. The default browser or terminal stays pinned as
/// whichever is the default while it was pinned as such.
pub fn set_pinned(ids: &[String]) {
    let mut kept: Vec<String> = ids.to_vec();
    let was = config::get::<groups::Dock>().favorite_apps;
    for default in [DEFAULT_BROWSER, DEFAULT_TERMINAL] {
        if was.iter().any(|id| id == default)
            && let Some(app) = default_app(default)
            && let Some(place) = kept.iter().position(|id| *id == app)
        {
            default.clone_into(&mut kept[place]);
        }
    }
    config::change::<groups::Dock>(|dock| dock.favorite_apps = kept);
}

fn default_app(default: &str) -> Option<String> {
    let all = installed();
    if default == DEFAULT_BROWSER {
        default_for("x-scheme-handler/https", &all).map(|app| app.id().to_owned())
    } else {
        terminal::preferred(&all, &TERMINALS).map(|app| app.id().to_owned())
    }
}

fn default_for<'a>(kind: &str, all: &'a [DesktopEntry]) -> Option<&'a DesktopEntry> {
    Associations::load().default_for(kind, all, &types())
}

/// Pins the app whose desktop file is `id` to the dock, at its end, or
/// unpins it.
pub fn pin_to_dock(id: &str, pinned: bool) {
    let mut ids = self::pinned();
    ids.retain(|kept| kept != id);
    if pinned {
        ids.push(id.to_owned());
    }
    set_pinned(&ids);
}

/// Starts `app` on `targets`.
pub fn open_with(app: &DesktopEntry, targets: Vec<Target>) {
    start(app.clone(), Start::Open(targets));
}

/// Opens `uri` with what opens it: what opens its scheme, or for a file
/// what opens its type.
pub fn open_uri(uri: &str) {
    let target = Target::of_uri(uri);
    let mut kind = launch::kind_of(&target, &types());
    let all = installed();
    // The trash is a folder, as what shows folders shows it.
    if default_for(&kind, &all).is_none() && uri.starts_with("trash:") {
        "inode/directory".clone_into(&mut kind);
    }
    if let Some(app) = default_for(&kind, &all) {
        open_with(app, vec![target]);
    } else {
        tracing::warn!("nothing opens {uri}, a {kind}");
    }
}

/// Runs the action of `app`'s desktop entry named `action`.
pub fn run_action(app: &DesktopEntry, action: &str) {
    let offered = app
        .actions()
        .into_iter()
        .find(|offered| offered.id == action);
    if let Some(action) = offered {
        start(app.clone(), Start::Action(action));
    } else {
        tracing::warn!("{} has no action {action}", app.id());
    }
}

/// Starts `app`, or asks it for a new window when `new_window` is set and
/// it offers one.
pub fn launch(app: &DesktopEntry, new_window: bool) {
    if new_window && let Some(action) = new_window_action(app) {
        start(app.clone(), Start::Action(action));
        return;
    }
    start(app.clone(), Start::Open(Vec::new()));
}

/// The software manager that can show `app`'s page, where one is
/// installed: the one opening appstream links, which a sandboxed one does
/// only for an app as sandboxed as it, the system's own apps being out of
/// its sight.
pub fn page_shown_by(app: &DesktopEntry) -> Option<DesktopEntry> {
    let all = installed();
    let manager = default_for("x-scheme-handler/appstream", &all)?;
    (sandboxed(app) || !sandboxed(manager)).then(|| manager.clone())
}

/// Opens `app`'s page in the software manager that can show it.
pub fn show_page(app: &DesktopEntry) {
    if let Some(manager) = page_shown_by(app) {
        let uri = format!("appstream://{}", app.app_id());
        open_with(&manager, vec![Target::Uri(uri)]);
    }
}

/// Brings back the window of `app` used last, dialogs aside, or starts it
/// while it has none.
pub fn bring_up(shell: &crate::Shell, app: &DesktopEntry) {
    let window = shell
        .wayland
        .windows()
        .into_iter()
        .filter(|window| window.parent.is_none())
        .filter(|window| {
            shell
                .apps
                .for_app_id(&window.app_id)
                .is_some_and(|found| found.id() == app.id())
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
