//! The desktop's notification server, org.freedesktop.Notifications: each
//! notification shows as a banner at the top right, under the bar, for a
//! few seconds, or until it is clicked when it is critical, and stays in
//! the list at the bottom of the Control Center until it is dismissed
//! there, kept for when the shell starts again. Do Not Disturb keeps all
//! but critical ones out of the banners and quiet, and can be on a
//! schedule. Each app's
//! own settings can keep its notifications out, or out of the banners, or
//! quiet. The lock screen is told how many wait from each app, of those it
//! may show, over org.meridian.Notifications. An app with notifications
//! listed has a dot on its icon, unless they are all of low urgency or
//! the notification settings turn its dots off.

use meridian_locale::tr;
use std::{
    cell::{Cell, RefCell, RefMut},
    collections::{HashMap, HashSet},
    fs,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use futures_util::StreamExt;
use meridian_desktop::access::Lookups;
use meridian_loop::bus::{self, Outbox, Properties, Return, get};
use serde::Serialize;
use zbus::{
    Message, MessageStream,
    fdo::{DBusProxy, RequestNameReply},
    zvariant::{self, DynamicType, Endian, serialized::Context},
};

use crate::control_center::alerts;
use crate::{
    config,
    schedule::{Hours, Schedule},
};
use meridian_config::groups;
use meridian_toolkit::Haptic;

const PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.freedesktop.Notifications";
const LOCK_SCREEN: &str = "org.meridian.Notifications";
const INTROSPECTION: &str = r#"<node>
  <interface name="org.freedesktop.Notifications">
    <method name="GetCapabilities"><arg type="as" direction="out"/></method>
    <method name="Notify">
      <arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
      <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
      <arg type="a{sv}" direction="in"/><arg type="i" direction="in"/>
      <arg type="u" direction="out"/>
    </method>
    <method name="CloseNotification"><arg type="u" direction="in"/></method>
    <method name="GetServerInformation">
      <arg type="s" direction="out"/><arg type="s" direction="out"/><arg type="s" direction="out"/>
      <arg type="s" direction="out"/>
    </method>
    <signal name="NotificationClosed"><arg type="u"/><arg type="u"/></signal>
    <signal name="NotificationReplied"><arg type="u"/><arg type="s"/></signal>
    <signal name="ActionInvoked"><arg type="u"/><arg type="s"/></signal>
    <signal name="ActivationToken"><arg type="u"/><arg type="s"/></signal>
  </interface>
  <interface name="org.meridian.Notifications">
    <method name="LockScreen"><arg type="a(ssu)" direction="out"/></method>
    <signal name="Changed"/>
  </interface>
</node>"#;
const INLINE_REPLY: &str = "inline-reply";

const MAX_LINKS: usize = 2;
const MAX_ACTIONS: usize = 16;
/// The longest key an action is kept with: one cut short would never
/// match when sent back.
const MAX_ACTION_KEY_BYTES: usize = 1024;
const RING_BUZZ_EVERY: std::time::Duration = std::time::Duration::from_secs(3);
/// The most notifications listed: past them the oldest go, as each is
/// kept on disk and drawn in the list.
const MAX_KEPT: usize = 100;
/// The most of a summary and of a body kept, past which they are cut, so
/// reading, shaping and laying them out stays bounded whatever an app
/// sends.
const MAX_SUMMARY_BYTES: usize = 1024;
const MAX_BODY_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy)]
enum Reason {
    Expired = 1,
    Dismissed = 2,
    Closed = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Poster {
    Session,
    App(Option<String>),
}

impl Poster {
    fn of(pid: &zbus::fdo::Result<u32>) -> Option<Self> {
        match *pid {
            Err(zbus::fdo::Error::NameHasNoOwner(_)) => None,
            Ok(pid) if !meridian_desktop::access::sandboxed(pid) => Some(Self::Session),
            Ok(pid) => Some(Self::App(meridian_desktop::access::app_id(pid))),
            Err(_) => Some(Self::App(None)),
        }
    }

    fn may_change(&self, owner: &Self) -> bool {
        match (self, owner) {
            (Self::Session, Self::Session) => true,
            (Self::App(Some(app)), Self::App(Some(owner))) => app == owner,
            _ => false,
        }
    }

    fn settings(&self, entry: &str, app: &str) -> String {
        match self {
            Self::App(None) => String::new(),
            _ => alerts::settings_name(entry, app),
        }
    }

    fn entry(&self, named: String, app: &str) -> String {
        match self {
            Self::Session if named.is_empty() => alerts::entry_named(app).unwrap_or_default(),
            Self::Session => named,
            Self::App(None) => String::new(),
            Self::App(Some(id)) => {
                let bare = named.trim_end_matches(".desktop");
                let under = bare
                    .strip_prefix(id.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
                if under { named } else { id.clone() }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum IconChoice {
    Direct(String),
    /// A file path from a sandboxed sender that must be opened off-thread
    /// beneath the app's shared folders and staged into our private directory.
    Shared {
        app: String,
        path: PathBuf,
    },
    Dropped,
}

impl Poster {
    fn allows_sound_file(&self) -> bool {
        matches!(self, Self::Session)
    }

    fn icon(&self, value: String) -> IconChoice {
        let Self::App(app_id) = self else {
            return IconChoice::Direct(value);
        };
        if value.is_empty() {
            return IconChoice::Direct(value);
        }
        let path = if value.starts_with('/') {
            Some(PathBuf::from(&value))
        } else if value
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file:"))
        {
            meridian_desktop::exec::path_of_uri(&value)
        } else {
            return IconChoice::Direct(value);
        };
        if let (Some(app), Some(path)) = (app_id.as_ref(), path) {
            IconChoice::Shared {
                app: app.clone(),
                path,
            }
        } else {
            tracing::debug!("dropped notification icon path from sandboxed sender: {value}");
            IconChoice::Dropped
        }
    }
}

#[derive(Clone)]
struct Notification {
    id: u32,
    owner: Option<Poster>,
    poster: Option<String>,
    app: String,
    entry: String,
    settings: String,
    summary: String,
    body: String,
    icon: String,
    png: Option<Vec<u8>>,
    picture: Option<PathBuf>,
    actions: Vec<(String, String)>,
    critical: bool,
    low: bool,
    transient: bool,
    resident: bool,
    timeout: i32,
    reply_placeholder: String,
    /// When it came, in microseconds since the epoch.
    time: i64,
}

impl Notification {
    fn offers(&self, action: &str) -> bool {
        self.actions.iter().any(|(key, _)| key == action)
    }

    fn fill_from_entry(&mut self, entry: &str) {
        let Some(info) = (!entry.is_empty())
            .then(|| crate::apps::find(entry))
            .flatten()
        else {
            return;
        };
        if self.app.is_empty() {
            self.app = info.name();
        }
        if self.icon.is_empty()
            && let Some(meridian_desktop::Icon::Named(name)) = info.icon()
        {
            self.icon = name;
        }
    }
}

/// A notification as a list shows it: its body as plain text with where
/// its links are in it and what each goes to, the first links to places
/// of their own with the place, what it offers besides a click on it,
/// whether it offers that, and a code it carries to copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub id: u32,
    pub app: String,
    pub summary: String,
    pub body: String,
    pub body_links: Vec<(Range<usize>, String)>,
    pub links: Vec<(String, String)>,
    pub icon: String,
    /// Where its image is written, as PNG.
    pub image: Option<PathBuf>,
    pub actions: Vec<(String, String)>,
    pub code: Option<String>,
    pub time: i64,
    pub stays: Stay,
    /// What answers it in place, by the button's label and what the field
    /// shows while empty, when it can be.
    pub reply: Option<(String, String)>,
}

/// Notices by app, as a list shows them.
pub type Listed = Rc<[(String, Rc<[Notice]>)]>;

/// How long a notification's banner stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stay {
    /// As long as banners saying nothing of it do.
    Usual,
    For(Duration),
    UntilDismissed,
}

/// A banner to show or let go, or all of them kept out of sight or shown
/// again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Banner {
    Came(u32),
    Updated(u32),
    Went(u32),
    Hidden(bool),
}

impl Notice {
    fn of(notification: &Notification) -> Self {
        let (markup, links) = markup_of(&notification.body);
        let (body, body_links) = plain(&markup);
        Self {
            id: notification.id,
            app: notification.app.clone(),
            summary: notification.summary.clone(),
            body,
            body_links,
            links: places_of(&links),
            icon: notification.icon.clone(),
            image: notification.picture.clone(),
            // Answered in place only in a banner: in a list it brings the
            // app up, as a click on it does.
            actions: (notification.actions.iter())
                .filter(|(key, _)| key != "default" && key != INLINE_REPLY)
                .cloned()
                .collect(),
            code: code_of(&notification.summary, &notification.body),
            time: notification.time,
            stays: if notification.critical {
                Stay::UntilDismissed
            } else {
                u64::try_from(notification.timeout)
                    .ok()
                    .filter(|&msec| msec > 0)
                    .map_or(Stay::Usual, |msec| Stay::For(Duration::from_millis(msec)))
            },
            reply: notification
                .actions
                .iter()
                .find(|(key, _)| key == INLINE_REPLY)
                .map(|(_, label)| {
                    let placeholder = if notification.reply_placeholder.is_empty() {
                        tr!("reply")
                    } else {
                        notification.reply_placeholder.clone()
                    };
                    (label.clone(), placeholder)
                }),
        }
    }
}

type Kept = (
    u32,
    String,
    String,
    String,
    String,
    String,
    Vec<u8>,
    i64,
    bool,
);

fn picture_dir() -> PathBuf {
    meridian_dirs::runtime_dir()
        .unwrap_or_else(meridian_dirs::cache_home)
        .join("meridian")
        .join("notifications")
}

fn write_picture_in(dir: &Path, id: u32, time: i64, png: &[u8]) -> Option<PathBuf> {
    let path = dir.join(format!("{id}-{time}.png"));
    match meridian_files::write_whole(&path, png, meridian_files::WriteOptions::PRIVATE) {
        Ok(()) => Some(path),
        Err(error) => {
            tracing::warn!("cannot write {}: {error}", path.display());
            None
        }
    }
}

fn write_picture(id: u32, time: i64, png: &[u8]) -> Option<PathBuf> {
    write_picture_in(&picture_dir(), id, time, png)
}

fn safe_image_extension(path: &Path) -> &'static str {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return "img";
    };
    match ext.to_ascii_lowercase().as_str() {
        "png" => "png",
        "jpg" | "jpeg" => "jpg",
        "webp" => "webp",
        "svg" => "svg",
        "gif" => "gif",
        "bmp" => "bmp",
        "ico" => "ico",
        "avif" => "avif",
        "jxl" => "jxl",
        _ => "img",
    }
}

/// Safely opens and reads a sandboxed sender's icon file beneath its shared
/// folders off the UI main loop and stages a private copy in the runtime
/// directory so the UI never opens the untrusted path directly.
fn stage_shared_icon(app: &str, path: &Path, id: u32, time: i64) -> Option<PathBuf> {
    let bytes = match meridian_media::cover::read_shared_file(app, path) {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::debug!(
                "dropped notification icon path from sandboxed sender {app}: {} ({error})",
                path.display()
            );
            return None;
        }
    };
    let ext = safe_image_extension(path);
    let staged = picture_dir().join(format!("{id}-{time}-icon.{ext}"));
    if let Err(error) =
        meridian_files::write_whole(&staged, &bytes, meridian_files::WriteOptions::PRIVATE)
    {
        tracing::warn!("cannot write {}: {error}", staged.display());
        return None;
    }
    Some(staged)
}

fn forget_picture(notification: &Notification) {
    if let Some(path) = notification.picture.clone() {
        meridian_loop::spawn_off_thread(move || {
            let _ = fs::remove_file(path);
        });
    }
}

fn kept_path() -> PathBuf {
    meridian_dirs::state_home()
        .join("meridian")
        .join("notifications")
}

type BannerFollowers = RefCell<Vec<Box<dyn Fn(Banner)>>>;

pub struct Notifications {
    display: meridian_toolkit::Display,
    urgent: Cell<Option<(u32, u64)>>,
    urgent_generation: Cell<u64>,
    _quiet_hours: (Rc<Schedule>, config::Following),
    following: RefCell<Option<config::Following>>,
    outbox: RefCell<Option<Outbox>>,
    serving: RefCell<Vec<meridian_loop::Task>>,
    last_id: Cell<u32>,
    writing: Cell<bool>,
    stale: Cell<bool>,
    notifications: RefCell<Vec<Notification>>,
    listed: RefCell<Option<Listed>>,
    dotted: RefCell<Option<HashSet<String>>>,
    followers: RefCell<Vec<Box<dyn Fn()>>>,
    banner_followers: BannerFollowers,
    posters: RefCell<HashMap<String, Poster>>,
    held: RefCell<HashMap<String, Vec<Message>>>,
    looking_up: RefCell<Lookups>,
    lookup: RefCell<Option<DBusProxy<'static>>>,
}

impl Notifications {
    pub fn new(display: &meridian_toolkit::Display) -> Rc<Self> {
        let notifications = Rc::new(Self {
            _quiet_hours: quiet_hours(),
            display: display.clone(),
            urgent: Cell::new(None),
            urgent_generation: Cell::new(0),
            following: RefCell::default(),
            outbox: RefCell::default(),
            serving: RefCell::default(),
            last_id: Cell::new(0),
            writing: Cell::new(false),
            stale: Cell::new(false),
            notifications: RefCell::default(),
            listed: RefCell::default(),
            dotted: RefCell::default(),
            followers: RefCell::default(),
            banner_followers: RefCell::default(),
            posters: RefCell::default(),
            held: RefCell::default(),
            looking_up: RefCell::default(),
            lookup: RefCell::default(),
        });
        let weak = Rc::downgrade(&notifications);
        let following = config::follow::<groups::Notifications>(move |_| {
            if let Some(notifications) = weak.upgrade() {
                notifications.dotted.take();
                notifications.emit(LOCK_SCREEN, "Changed", &());
                notifications.changed();
            }
        });
        notifications.following.replace(Some(following));
        notifications.restore();
        notifications.serve();
        notifications
    }

    fn serve(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let serving = meridian_loop::Task::start(async move {
            if let Err(error) = serve(weak).await {
                tracing::warn!("notifications cannot be served: {error}");
            }
        });
        self.serving.borrow_mut().push(serving);
    }

    fn called(self: &Rc<Self>, call: Message) {
        let Some(sender) = call.header().sender().map(ToString::to_string) else {
            return;
        };
        if let Some(held) = self.held.borrow_mut().get_mut(&sender) {
            held.push(call);
            return;
        }
        let known = self.posters.borrow().get(&sender).cloned();
        match known {
            Some(poster) => self.answer(&call, Some(&sender), &poster),
            None => self.look_up(sender, call),
        }
    }

    fn look_up(self: &Rc<Self>, sender: String, call: Message) {
        let Some(lookup) = self.lookup.borrow().clone() else {
            return;
        };
        self.held.borrow_mut().insert(sender.clone(), vec![call]);
        self.looking_up.borrow_mut().start(&sender);
        let weak = Rc::downgrade(self);
        meridian_loop::spawn(async move {
            let pid = match zbus::names::BusName::try_from(sender.as_str()) {
                Ok(name) => lookup.get_connection_unix_process_id(name).await,
                Err(error) => Err(zbus::fdo::Error::InvalidArgs(error.to_string())),
            };
            let Some(notifications) = weak.upgrade() else {
                return;
            };
            let here = notifications.looking_up.borrow_mut().end(&sender);
            let held = (notifications.held.borrow_mut())
                .remove(&sender)
                .unwrap_or_default();
            // One gone before it was known still posts, as an app with no
            // id, with nobody to tell what becomes of it.
            let Some(poster) = Poster::of(&pid).filter(|_| here) else {
                for call in held {
                    notifications.answer(&call, None, &Poster::App(None));
                }
                return;
            };
            (notifications.posters.borrow_mut()).insert(sender.clone(), poster.clone());
            for call in held {
                notifications.answer(&call, Some(&sender), &poster);
            }
        });
    }

    fn left(&self, name: &str) {
        self.posters.borrow_mut().remove(name);
        self.looking_up.borrow_mut().left(name);
    }

    fn answer(self: &Rc<Self>, call: &Message, sender: Option<&str>, poster: &Poster) {
        let answer = bus::standard(call, PATH, INTROSPECTION).unwrap_or_else(|| {
            let header = call.header();
            match header.member().map_or("", |member| member.as_str()) {
                "GetCapabilities" => Ok(Return::with((vec![
                    "actions",
                    "body",
                    "body-markup",
                    "icon-static",
                    "inline-reply",
                    "persistence",
                ],))),
                "Notify" => bus::args::<Notify>(call)
                    .map(|notify| Return::with((self.notify(notify, sender, poster),))),
                "CloseNotification" => bus::args::<(u32,)>(call).map(|(id,)| {
                    let owned = self.find(id).and_then(|notification| notification.owner);
                    if owned.is_some_and(|owner| poster.may_change(&owner)) {
                        self.close(id, Reason::Closed);
                    }
                    Return::empty()
                }),
                "GetServerInformation" => Ok(Return::with((
                    "Meridian",
                    "Meridian",
                    env!("CARGO_PKG_VERSION"),
                    "1.2",
                ))),
                // Which apps have notifications waiting is the lock's to
                // know, never a sandboxed app's.
                "LockScreen" if *poster == Poster::Session => {
                    Ok(Return::with((self.lock_screen(),)))
                }
                "LockScreen" => Err((
                    bus::error::ACCESS_DENIED,
                    "only the lock screen asks".to_owned(),
                )),
                member => Err((bus::error::UNKNOWN_METHOD, format!("no method {member}"))),
            }
        });
        if let Some(outbox) = &*self.outbox.borrow() {
            outbox.reply(call, answer);
        }
    }

    fn lock_screen(&self) -> Vec<(String, String, u32)> {
        if !config::get::<groups::Notifications>().on_lock_screen {
            return Vec::new();
        }
        by_app(&self.notifications.borrow())
            .into_iter()
            .filter(|(_, group)| alerts::on_lock_screen(&group[0].settings))
            .map(|(app, group)| {
                let count = u32::try_from(group.len()).unwrap_or(u32::MAX);
                (app, group[0].icon.clone(), count)
            })
            .collect()
    }

    /// Has `changed` told each time the notifications change.
    pub fn follow(&self, changed: impl Fn() + 'static) {
        self.followers.borrow_mut().push(Box::new(changed));
    }

    fn changed(&self) {
        for changed in self.followers.borrow().iter() {
            changed();
        }
    }

    /// The notifications as a list shows them, by app, the app with the
    /// newest first, each app's newest first.
    pub fn notices(&self) -> Listed {
        let mut listed = self.listed.borrow_mut();
        let listed = listed.get_or_insert_with(|| {
            by_app(&self.notifications.borrow())
                .into_iter()
                .map(|(app, group)| (app, group.iter().map(Notice::of).collect()))
                .collect()
        });
        Rc::clone(listed)
    }

    /// Whether the icon of the app with desktop entry `entry` has a dot.
    pub fn has_dot(&self, entry: &str) -> bool {
        let mut cached = self.dotted.borrow_mut();
        let apps = cached.get_or_insert_with(|| {
            let settings = config::get::<groups::Notifications>();
            dotted(
                &self.notifications.borrow(),
                settings.dots,
                &settings.apps_without_dots,
            )
        });
        apps.contains(&alerts::settings_name(entry, ""))
    }

    /// The newest notification listed of the app with desktop entry
    /// `entry`, and how many more of it are.
    pub fn newest_of(&self, entry: &str) -> Option<(Notice, usize)> {
        let settings = alerts::settings_name(entry, "");
        let notifications = self.notifications.borrow();
        let mut of_app = notifications
            .iter()
            .rev()
            .filter(|notification| !notification.transient && notification.settings == settings);
        let newest = Notice::of(of_app.next()?);
        Some((newest, of_app.count()))
    }

    fn notifications_mut(&self) -> RefMut<'_, Vec<Notification>> {
        self.listed.take();
        self.dotted.take();
        self.notifications.borrow_mut()
    }

    /// Dismisses the notification `id` from the list.
    pub fn dismiss(self: &Rc<Self>, id: u32) {
        self.close(id, Reason::Dismissed);
    }

    /// Does what the notification `id` offers as `action`, its app handed
    /// `token` first to bring a window forward with. Pressed with nothing
    /// offered for a press, "default", it goes as after an action, and
    /// the desktop entry of the app it names is given, to bring that up.
    pub fn activate(
        self: &Rc<Self>,
        id: u32,
        action: &str,
        token: Option<String>,
    ) -> Option<String> {
        let notification = self.find(id)?;
        if action == "default" && !notification.offers(action) {
            self.acted_on(&notification);
            return if notification.entry.is_empty() {
                alerts::entry_named(&notification.app)
            } else {
                Some(notification.entry)
            };
        }
        if let Some(token) = token {
            self.tell_poster(&notification, "ActivationToken", &(id, token));
        }
        self.tell_poster(&notification, "ActionInvoked", &(id, action));
        self.acted_on(&notification);
        None
    }

    fn emit(&self, interface: &str, signal: &str, body: &(impl Serialize + DynamicType)) {
        if let Some(outbox) = &*self.outbox.borrow() {
            outbox.signal(PATH, interface, signal, body);
        }
    }

    fn tell_poster(
        &self,
        notification: &Notification,
        signal: &str,
        body: &(impl Serialize + DynamicType),
    ) {
        if let (Some(outbox), Some(poster)) = (&*self.outbox.borrow(), &notification.poster) {
            outbox.signal_to(Some(poster), PATH, INTERFACE, signal, body);
        }
    }

    fn take_in(self: &Rc<Self>, notification: &mut Notification, replaces: u32, poster: &Poster) {
        let replacing = replaces != 0
            && self.notifications.borrow().iter().any(|kept| {
                kept.id == replaces
                    && kept
                        .owner
                        .as_ref()
                        .is_some_and(|owner| poster.may_change(owner))
            });
        notification.id = if replacing {
            replaces
        } else {
            self.last_id.get() + 1
        };
        if replacing {
            self.calm(replaces);
            self.tell(Banner::Went(replaces));
            if let Some(kept) = self
                .notifications_mut()
                .iter_mut()
                .find(|kept| kept.id == replaces)
            {
                if notification.time <= kept.time {
                    notification.time = kept.time + 1;
                }
                forget_picture(kept);
                *kept = notification.clone();
            }
        } else {
            self.last_id.set(notification.id);
            self.notifications_mut().push(notification.clone());
            let over = self.notifications.borrow().len().saturating_sub(MAX_KEPT);
            let oldest: Vec<u32> = self.notifications.borrow()[..over]
                .iter()
                .map(|kept| kept.id)
                .collect();
            for id in oldest {
                self.close(id, Reason::Expired);
            }
        }
        if let Some(png) = notification.png.clone() {
            self.stage_png(notification.id, notification.time, png);
        }
    }

    fn notify(self: &Rc<Self>, notify: Notify, sender: Option<&str>, poster: &Poster) -> u32 {
        let (app, replaces, icon, summary, body, actions, hints, timeout) = notify;
        let app = cut(app, MAX_SUMMARY_BYTES);
        let text = |name: &str, alternative: &str| {
            get::<String>(&hints, name)
                .or_else(|| get::<String>(&hints, alternative))
                .unwrap_or_default()
        };
        let flag = |name: &str| get::<bool>(&hints, name).unwrap_or(false);
        let entry = poster.entry(text("desktop-entry", "desktop_entry"), &app);
        let (chosen_icon, shared_icon) = match poster.icon(text("image-path", "image_path")) {
            IconChoice::Direct(name) if !name.is_empty() => (name, None),
            IconChoice::Shared { app, path } => (String::new(), Some((app, path))),
            _ => match poster.icon(icon) {
                IconChoice::Direct(name) => (name, None),
                IconChoice::Shared { app, path } => (String::new(), Some((app, path))),
                IconChoice::Dropped => (String::new(), None),
            },
        };
        let mut notification = Notification {
            id: 0,
            owner: Some(poster.clone()),
            poster: sender.map(ToOwned::to_owned),
            settings: poster.settings(&entry, &app),
            entry: entry.trim_end_matches(".desktop").to_owned(),
            app,
            summary: cut(summary, MAX_SUMMARY_BYTES),
            body: cut(body, MAX_BODY_BYTES),
            icon: chosen_icon,
            png: None,
            actions: actions_of(actions),
            critical: get::<u8>(&hints, "urgency") == Some(2),
            low: get::<u8>(&hints, "urgency") == Some(0),
            reply_placeholder: cut(
                get(&hints, "x-kde-reply-placeholder-text").unwrap_or_default(),
                MAX_SUMMARY_BYTES,
            ),
            transient: flag("transient"),
            resident: flag("resident"),
            timeout,
            time: jiff::Timestamp::now().as_microsecond(),
            picture: None,
        };
        let allowed = if notification.settings.is_empty() {
            alerts::Allowed::default()
        } else {
            alerts::allowed(&entry, &notification.app)
        };
        if !allowed.shown {
            // Taken, with an id as any, but kept from sight.
            let id = self.last_id.get() + 1;
            self.last_id.set(id);
            return id;
        }
        notification.fill_from_entry(&entry);
        notification.png = get::<Image>(&hints, "image-data")
            .or_else(|| get::<Image>(&hints, "image_data"))
            .and_then(png_of);

        self.take_in(&mut notification, replaces, poster);
        if notification.png.is_none()
            && notification.picture.is_none()
            && let Some((app, path)) = shared_icon
        {
            self.load_shared_icon(notification.id, notification.time, app, path);
        }
        self.keep();
        let quiet = config::get::<groups::Toggles>().do_not_disturb && !notification.critical;
        if !quiet && (allowed.banners || notification.critical) {
            self.tell(Banner::Came(notification.id));
        }
        // A call's ring is its sound, played by whoever rings: it makes
        // none here, and buzzes all the same.
        let rings = notification.critical && text("category", "category") == "call.incoming";
        if !quiet && allowed.sound && (alerts::play(&hints, poster.allows_sound_file()) || rings) {
            self.buzz(&notification, rings);
        }
        self.changed();
        notification.id
    }

    fn stage_png(self: &Rc<Self>, id: u32, time: i64, png: Vec<u8>) {
        self.attach_picture(id, time, move || write_picture(id, time, &png));
    }

    fn load_shared_icon(self: &Rc<Self>, id: u32, time: i64, app: String, path: PathBuf) {
        self.attach_picture(id, time, move || stage_shared_icon(&app, &path, id, time));
    }

    fn attach_picture(
        self: &Rc<Self>,
        id: u32,
        time: i64,
        write: impl FnOnce() -> Option<PathBuf> + Send + 'static,
    ) {
        let weak = Rc::downgrade(self);
        meridian_loop::spawn(async move {
            let Some(staged) = meridian_loop::off_thread(write).await.ok().flatten() else {
                return;
            };
            let Some(notifications) = weak.upgrade() else {
                let _ = meridian_loop::off_thread(move || fs::remove_file(&staged)).await;
                return;
            };
            let attached = {
                let mut list = notifications.notifications_mut();
                list.iter_mut()
                    .find(|n| n.id == id && n.time == time && n.picture.is_none())
                    .map(|n| {
                        n.picture = Some(staged.clone());
                    })
                    .is_some()
            };
            if attached {
                notifications.tell(Banner::Updated(id));
                notifications.changed();
            } else {
                let _ = meridian_loop::off_thread(move || fs::remove_file(&staged)).await;
            }
        });
    }

    fn buzz(self: &Rc<Self>, notification: &Notification, rings: bool) {
        let off = config::get::<groups::Notifications>()
            .apps_without_vibration
            .contains(&notification.settings);
        if off {
            return;
        }
        if notification.critical {
            let id = notification.id;
            let generation = self.urgent_generation.get().wrapping_add(1);
            self.urgent_generation.set(generation);
            self.urgent.set(Some((id, generation)));
            self.display.feel(Haptic::Urgent);
            if rings {
                let weak = Rc::downgrade(self);
                meridian_loop::spawn(async move {
                    loop {
                        meridian_loop::sleep(RING_BUZZ_EVERY).await;
                        let Some(notifications) = weak.upgrade() else {
                            return;
                        };
                        if notifications.urgent.get() != Some((id, generation)) {
                            return;
                        }
                        notifications.display.feel(Haptic::Urgent);
                    }
                });
            }
        } else {
            self.display.feel(Haptic::Notification);
        }
    }

    fn calm(&self, id: u32) {
        if self.urgent.get().is_some_and(|(active, _)| active == id) {
            self.urgent.set(None);
            self.display.stop_feeling();
        }
    }

    fn keep(self: &Rc<Self>) {
        self.stale.set(true);
        if self.writing.replace(true) {
            return;
        }
        let weak = Rc::downgrade(self);
        meridian_loop::spawn(async move {
            loop {
                let Some(notifications) = weak.upgrade() else {
                    return;
                };
                if !notifications.stale.replace(false) {
                    notifications.writing.set(false);
                    return;
                }
                let kept = encode_kept(&notifications.kept());
                drop(notifications);
                let path = kept_path();
                let written = meridian_loop::off_thread(move || {
                    meridian_files::write_whole(
                        &path,
                        &kept,
                        meridian_files::WriteOptions::PRIVATE_SYNCED,
                    )
                    .map_err(|error| format!("{}: {error}", path.display()))
                })
                .await;
                if let Ok(Err(error)) = written {
                    tracing::warn!("the notifications were not kept in {error}");
                }
            }
        });
    }

    fn kept(&self) -> Vec<Kept> {
        self.notifications
            .borrow()
            .iter()
            .filter(|notification| !notification.transient)
            .map(|notification| {
                (
                    notification.id,
                    notification.app.clone(),
                    notification.settings.clone(),
                    notification.summary.clone(),
                    notification.body.clone(),
                    notification.icon.clone(),
                    notification.png.clone().unwrap_or_default(),
                    notification.time,
                    notification.low,
                )
            })
            .collect()
    }

    fn restore(self: &Rc<Self>) {
        let Ok(data) = fs::read(kept_path()) else {
            return;
        };
        let Some(kept) = decode_kept(&data) else {
            return;
        };
        let restored: Vec<Notification> = kept
            .into_iter()
            .map(
                |(id, app, settings, summary, body, icon, image, time, low)| {
                    let png = (!image.is_empty()).then_some(image);
                    Notification {
                        id,
                        owner: None,
                        poster: None,
                        app,
                        entry: String::new(),
                        settings,
                        summary,
                        body,
                        icon,
                        png,
                        actions: Vec::new(),
                        critical: false,
                        low,
                        transient: false,
                        resident: false,
                        timeout: 0,
                        reply_placeholder: String::new(),
                        time,
                        picture: None,
                    }
                },
            )
            .collect();
        self.last_id.set(
            restored
                .iter()
                .map(|notification| notification.id)
                .max()
                .unwrap_or(0),
        );
        let pictures: Vec<(u32, i64, Vec<u8>)> = restored
            .iter()
            .filter_map(|notification| {
                notification
                    .png
                    .as_ref()
                    .map(|png| (notification.id, notification.time, png.clone()))
            })
            .collect();
        *self.notifications_mut() = restored;
        for (id, time, png) in pictures {
            self.stage_png(id, time, png);
        }
        self.changed();
    }

    fn find(&self, id: u32) -> Option<Notification> {
        self.notifications
            .borrow()
            .iter()
            .find(|notification| notification.id == id)
            .cloned()
    }

    fn close(self: &Rc<Self>, id: u32, reason: Reason) {
        let removed = {
            let mut notifications = self.notifications_mut();
            let at = notifications
                .iter()
                .position(|notification| notification.id == id);
            at.map(|at| notifications.remove(at))
        };
        let Some(removed) = removed else {
            return;
        };
        forget_picture(&removed);
        self.calm(id);
        self.tell(Banner::Went(id));
        self.keep();
        self.changed();
        self.tell_poster(&removed, "NotificationClosed", &(id, reason as u32));
    }

    /// Closes every notification at once, the list going as one.
    pub fn clear(self: &Rc<Self>) {
        let gone = std::mem::take(&mut *self.notifications_mut());
        for notification in &gone {
            forget_picture(notification);
            self.calm(notification.id);
            self.tell(Banner::Went(notification.id));
        }
        self.keep();
        self.changed();
        for notification in &gone {
            let closed = (notification.id, Reason::Dismissed as u32);
            self.tell_poster(notification, "NotificationClosed", &closed);
        }
    }

    fn acted_on(self: &Rc<Self>, notification: &Notification) {
        if notification.resident {
            self.calm(notification.id);
            self.tell(Banner::Went(notification.id));
        } else {
            self.close(notification.id, Reason::Dismissed);
        }
    }

    /// Keeps the banners out of sight while the list is, which they would
    /// cover.
    pub fn hide_banners(&self, hidden: bool) {
        self.tell(Banner::Hidden(hidden));
    }

    /// Has `told` hear of each banner to show or let go.
    pub fn follow_banners(&self, told: impl Fn(Banner) + 'static) {
        self.banner_followers.borrow_mut().push(Box::new(told));
    }

    fn tell(&self, banner: Banner) {
        for told in self.banner_followers.borrow().iter() {
            told(banner);
        }
    }

    /// The notification `id`, while there is one.
    pub fn notice(&self, id: u32) -> Option<Notice> {
        self.find(id).as_ref().map(Notice::of)
    }

    /// Answers the notification `id` in place with `answer`, which closes
    /// it.
    pub fn reply(self: &Rc<Self>, id: u32, answer: &str) {
        if answer.trim().is_empty() {
            return;
        }
        let Some(notification) = self.find(id) else {
            return;
        };
        self.tell_poster(&notification, "NotificationReplied", &(id, answer));
        self.close(id, Reason::Dismissed);
    }

    /// The banner of the notification `id` stayed its while: one passing
    /// aside goes with it.
    pub fn expire(self: &Rc<Self>, id: u32) {
        if self
            .find(id)
            .is_some_and(|notification| notification.transient)
        {
            self.close(id, Reason::Expired);
        }
    }
}

fn quiet_hours() -> (Rc<Schedule>, config::Following) {
    let hours: Hours = Box::new(|| {
        let settings = config::get::<groups::Notifications>();
        settings
            .do_not_disturb_scheduled
            .then_some((settings.do_not_disturb_from, settings.do_not_disturb_until))
    });
    let schedule = Schedule::watch(hours, move |quiet| {
        config::change(move |toggles: &mut groups::Toggles| toggles.do_not_disturb = quiet);
    });
    let weak = Rc::downgrade(&schedule);
    let following = config::follow::<groups::Notifications>(move |_| {
        if let Some(schedule) = weak.upgrade() {
            schedule.look();
        }
    });
    (schedule, following)
}

fn dotted(notifications: &[Notification], on: bool, off: &[String]) -> HashSet<String> {
    notifications
        .iter()
        .filter(|notification| on && !notification.low && !notification.transient)
        .map(|notification| notification.settings.clone())
        .filter(|settings| !off.contains(settings))
        .collect()
}

fn by_app(notifications: &[Notification]) -> Vec<(String, Vec<Notification>)> {
    let mut groups: Vec<(String, Vec<Notification>)> = Vec::new();
    for notification in notifications
        .iter()
        .rev()
        .filter(|notification| !notification.transient)
    {
        match groups.iter_mut().find(|(app, _)| *app == notification.app) {
            Some((_, group)) => group.push(notification.clone()),
            None => groups.push((notification.app.clone(), vec![notification.clone()])),
        }
    }
    groups
}

type Notify = (
    String,
    u32,
    String,
    String,
    String,
    Vec<String>,
    Properties,
    i32,
);

async fn serve(notifications: std::rc::Weak<Notifications>) -> zbus::Result<()> {
    let connection = zbus::connection::Builder::session()?.build().await?;
    // Read from now on, so that no call made once the name is taken is
    // missed.
    let mut calls = MessageStream::from(&connection);
    let (outbox, sending) = Outbox::sending(&connection);
    let Some(kept) = notifications.upgrade() else {
        return Ok(());
    };
    kept.outbox.replace(Some(outbox));
    kept.serving
        .borrow_mut()
        .push(meridian_loop::Task::start(sending));
    drop(kept);
    // Asked of the bus itself: the connection's own asking expects an
    // object server, and the calls here are read without one.
    let names = DBusProxy::new(&connection).await?;
    // Callers leaving the bus are heard among the calls.
    let leaving = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.DBus")?
        .interface("org.freedesktop.DBus")?
        .member("NameOwnerChanged")?
        .build();
    names.add_match_rule(leaving).await?;
    let lookup = zbus::connection::Builder::session()?.build().await?;
    let lookup = DBusProxy::builder(&lookup)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await?;
    if let Some(kept) = notifications.upgrade() {
        kept.lookup.replace(Some(lookup));
    }
    #[expect(
        clippy::default_trait_access,
        reason = "zbus does not export the type of no flags"
    )]
    let reply = names
        .request_name(
            zbus::names::WellKnownName::try_from(INTERFACE)?,
            // Queued while another server has it, as it may leave.
            Default::default(),
        )
        .await?;
    if reply == RequestNameReply::InQueue {
        tracing::warn!("another notification server has {INTERFACE}; none are shown");
    }
    while let Some(call) = calls.next().await {
        let Some(notifications) = notifications.upgrade() else {
            return Ok(());
        };
        let Ok(call) = call else {
            continue;
        };
        match call.message_type() {
            zbus::message::Type::MethodCall => notifications.called(call),
            zbus::message::Type::Signal => {
                let header = call.header();
                let from_bus = header
                    .sender()
                    .is_some_and(|sender| sender == "org.freedesktop.DBus")
                    && header
                        .member()
                        .is_some_and(|member| member == "NameOwnerChanged");
                if let Some((name, _, owner)) = from_bus
                    .then(|| bus::body::<(String, String, String)>(&call))
                    .flatten()
                    && owner.is_empty()
                {
                    notifications.left(&name);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn markup_of(text: &str) -> (String, Vec<String>) {
    if readable(&unlinked(text)) {
        linked(text)
    } else {
        linked(&bus::markup_escaped(text))
    }
}

fn linked(markup: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(markup.len());
    let mut links = Vec::new();
    // Inside a link kept, and inside one whose tags are taken out.
    let (mut within, mut dropped) = (false, false);
    let mut rest = markup;
    while !rest.is_empty() {
        let (text, tail) = rest.split_at(rest.find('<').unwrap_or(rest.len()));
        if within || dropped {
            out.push_str(text);
        } else {
            link_addresses(text, &mut out, &mut links);
        }
        if tail.is_empty() {
            break;
        }
        let end = tail.find('>').map_or(tail.len(), |at| at + 1);
        let tag = &tail[..end];
        rest = &tail[end..];
        if let Some(href) = link_of(tag) {
            match text_read(href).filter(|target| openable(target)) {
                Some(target) => {
                    within = true;
                    out.push_str(tag);
                    links.push(target);
                }
                None => dropped = true,
            }
        } else if tag == "</a>" {
            if within {
                out.push_str(tag);
            }
            (within, dropped) = (false, false);
        } else {
            out.push_str(tag);
        }
    }
    let mut seen = HashSet::new();
    links.retain(|link| seen.insert(link.clone()));
    (out, links)
}

fn code_of(summary: &str, body: &str) -> Option<String> {
    const SPEAKING_OF_A_CODE: [&str; 10] = [
        "code",
        "codes",
        "otp",
        "passcode",
        "pin",
        "verification",
        "2fa",
        "token",
        "\u{43a}\u{43e}\u{434}",
        "c\u{f3}digo",
    ];
    let unlinked = unlinked(body);
    let body = if readable(&unlinked) {
        plain(&unlinked).0
    } else {
        body.to_owned()
    };
    let text: String = format!("{summary}\n{body}")
        .split_whitespace()
        .filter(|word| !word.contains("://"))
        .collect::<Vec<_>>()
        .join(" ");
    let speaks_of_a_code = text
        .split(|character: char| !character.is_alphanumeric())
        .any(|word| SPEAKING_OF_A_CODE.contains(&word.to_lowercase().as_str()));
    if !speaks_of_a_code {
        return None;
    }
    let characters: Vec<char> = text.chars().collect();
    let mut at = 0;
    while at < characters.len() {
        if !characters[at].is_ascii_digit() || (at > 0 && characters[at - 1].is_alphanumeric()) {
            at += 1;
            continue;
        }
        // The groups of digits from here split by a space or a dash each.
        let mut groups: Vec<&[char]> = Vec::new();
        let mut end = at;
        loop {
            let digits = characters[end..]
                .iter()
                .take_while(|character| character.is_ascii_digit())
                .count();
            groups.push(&characters[end..end + digits]);
            end += digits;
            let split = characters
                .get(end)
                .is_some_and(|&split| split == ' ' || split == '-');
            if !(split && characters.get(end + 1).is_some_and(char::is_ascii_digit)) {
                break;
            }
            end += 1;
        }
        let ends = end == characters.len() || !characters[end].is_alphanumeric();
        let code = match groups[..] {
            [one] if (4..=8).contains(&one.len()) => Some(one.iter().collect()),
            [first, second] if (3..=4).contains(&first.len()) && first.len() == second.len() => {
                Some(first.iter().chain(second).collect())
            }
            _ => None,
        };
        if let Some(code) = code.filter(|_| ends) {
            return Some(code);
        }
        at = end;
    }
    None
}

fn places_of(links: &[String]) -> Vec<(String, String)> {
    let mut places: Vec<(String, String)> = Vec::new();
    for link in links {
        let place = url::Url::parse(link)
            .ok()
            .and_then(|uri| {
                uri.host_str()
                    .map(|host| host.trim_start_matches("www.").to_owned())
                    .or_else(|| (uri.scheme() == "mailto").then(|| uri.path().to_owned()))
            })
            .unwrap_or_else(|| link.clone());
        if places.len() < MAX_LINKS && !places.iter().any(|(_, known)| *known == place) {
            places.push((link.clone(), place));
        }
    }
    places
}

fn plain(markup: &str) -> (String, Vec<(Range<usize>, String)>) {
    let mut text = String::with_capacity(markup.len());
    let mut links = Vec::new();
    let mut open = None;
    let mut rest = markup;
    while let Some(start) = rest.find('<') {
        unescape(&rest[..start], &mut text);
        let Some(end) = rest[start..].find('>') else {
            return (text, links);
        };
        let tag = &rest[start..=start + end];
        if let Some(target) = link_of(tag) {
            let mut unescaped = String::with_capacity(target.len());
            unescape(target, &mut unescaped);
            open = Some((text.len(), unescaped));
        } else if tag == "</a>"
            && let Some((from, target)) = open.take()
        {
            links.push((from..text.len(), target));
        }
        rest = &rest[start + end + 1..];
    }
    unescape(rest, &mut text);
    (text, links)
}

fn unescape(text: &str, out: &mut String) {
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let entity = &rest[at..];
        let read = entity
            .find(';')
            .and_then(|end| Some((character(&entity[1..end])?, end + 1)));
        let (character, length) = read.unwrap_or(('&', 1));
        out.push(character);
        rest = &entity[length..];
    }
    out.push_str(rest);
}

fn character(name: &str) -> Option<char> {
    let code = match name {
        "lt" => return Some('<'),
        "gt" => return Some('>'),
        "amp" => return Some('&'),
        "quot" => return Some('"'),
        "apos" => return Some('\''),
        _ => match name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => name.strip_prefix('#')?.parse().ok()?,
        },
    };
    char::from_u32(code)
}

const TAGS: [&str; 11] = [
    "markup", "span", "b", "big", "i", "s", "sub", "sup", "small", "tt", "u",
];

fn readable(markup: &str) -> bool {
    let mut open: Vec<&str> = Vec::new();
    let mut rest = markup;
    loop {
        let start = rest.find('<').unwrap_or(rest.len());
        if text_read(&rest[..start]).is_none() {
            return false;
        }
        if start == rest.len() {
            return open.is_empty();
        }
        let Some(end) = rest[start..].find('>') else {
            return false;
        };
        let tag = &rest[start + 1..start + end];
        rest = &rest[start + end + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            if open.pop() != Some(name.trim_end()) {
                return false;
            }
            continue;
        }
        let (tag, closed) = tag
            .strip_suffix('/')
            .map_or((tag, false), |tag| (tag, true));
        let name = tag.split(char::is_whitespace).next().unwrap_or_default();
        if !TAGS.contains(&name) || !attributes_read(&tag[name.len()..]) {
            return false;
        }
        if !closed {
            open.push(name);
        }
    }
}

fn attributes_read(attributes: &str) -> bool {
    let mut rest = attributes.trim_start();
    while !rest.is_empty() {
        let Some((name, value)) = rest.split_once('=') else {
            return false;
        };
        let value = value.trim_start();
        let Some(quote) = value
            .chars()
            .next()
            .filter(|&quote| quote == '"' || quote == '\'')
        else {
            return false;
        };
        let Some(end) = value[1..].find(quote) else {
            return false;
        };
        if name.trim_end().is_empty()
            || name.trim_end().contains(char::is_whitespace)
            || text_read(&value[1..=end]).is_none()
        {
            return false;
        }
        rest = value[end + 2..].trim_start();
    }
    true
}

fn text_read(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['&', '<']) {
        out.push_str(&rest[..at]);
        let entity = rest[at..].strip_prefix('&')?;
        let end = entity.find(';')?;
        out.push(character(&entity[..end])?);
        rest = &entity[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

fn unlinked(markup: &str) -> String {
    let mut out = String::with_capacity(markup.len());
    let mut rest = markup;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let end = rest[start..]
            .find('>')
            .map_or(rest.len(), |at| start + at + 1);
        let tag = &rest[start..end];
        if link_of(tag).is_none() && tag != "</a>" {
            out.push_str(tag);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn link_of(tag: &str) -> Option<&str> {
    let attributes = tag
        .strip_prefix("<a")
        .filter(|rest| rest.starts_with(char::is_whitespace) || rest.starts_with('>'))?;
    let Some(at) = attributes.find("href=") else {
        return Some("");
    };
    let value = &attributes[at + 5..];
    let quote = value
        .chars()
        .next()
        .filter(|&quote| quote == '"' || quote == '\'')?;
    let value = &value[1..];
    Some(value.find(quote).map_or("", |end| &value[..end]))
}

fn openable(target: &str) -> bool {
    let target = target.to_ascii_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| target.starts_with(scheme) && target.len() > scheme.len())
}

fn link_addresses(text: &str, out: &mut String, links: &mut Vec<String>) {
    let mut rest = text;
    while let Some(start) = next_address(rest) {
        out.push_str(&rest[..start]);
        let address = &rest[start..];
        // Up to a space, a quote, or a character escaped other than &.
        let mut end = address
            .char_indices()
            .find(|&(at, character)| {
                character.is_whitespace()
                    || character == '"'
                    || (character == '&' && !address[at..].starts_with("&amp;"))
            })
            .map_or(address.len(), |(at, _)| at);
        // Not the stop or bracket closing the sentence around it. The
        // brackets are counted once: only closing ones are stripped.
        let opened = address[..end].matches('(').count();
        let mut closed = address[..end].matches(')').count();
        while let Some(last) = address[..end].chars().next_back() {
            let unopened = last == ')' && opened < closed;
            if ".,;:!?'".contains(last) || unopened {
                end -= last.len_utf8();
                closed -= usize::from(last == ')');
            } else {
                break;
            }
        }
        let (address, after) = address.split_at(end);
        match text_read(address) {
            Some(target) if openable(&target) => {
                for part in ["<a href=\"", address, "\">", address, "</a>"] {
                    out.push_str(part);
                }
                links.push(target);
            }
            _ => out.push_str(address),
        }
        rest = after;
    }
    out.push_str(rest);
}

fn actions_of(actions: Vec<String>) -> Vec<(String, String)> {
    let mut kept: Vec<(String, String)> = Vec::new();
    let mut others = 0;
    let mut actions = actions.into_iter();
    while let (Some(key), Some(label)) = (actions.next(), actions.next()) {
        if key.len() > MAX_ACTION_KEY_BYTES {
            continue;
        }
        if key == "default" || key == INLINE_REPLY {
            if kept.iter().any(|(held, _)| *held == key) {
                continue;
            }
        } else if others == MAX_ACTIONS {
            continue;
        } else {
            others += 1;
        }
        kept.push((key, cut(label, MAX_SUMMARY_BYTES)));
    }
    kept
}

pub(crate) fn cut(mut text: String, most: usize) -> String {
    text.truncate(text.floor_char_boundary(most));
    text
}

/// Where the first web address in `text` starts. Each `http` is looked at
/// once, so text of many is read through once.
fn next_address(text: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(found) = text[from..].find("http") {
        let at = from + found;
        let after = &text[at + "http".len()..];
        if after.starts_with("://") || after.starts_with("s://") {
            return Some(at);
        }
        from = at + "http".len();
    }
    None
}

type Image = (i32, i32, i32, bool, i32, i32, Vec<u8>);

fn encode_kept(kept: &[Kept]) -> Vec<u8> {
    let context = Context::new_dbus(Endian::Little, 0);
    zvariant::to_bytes(context, &kept)
        .map(|bytes| bytes.to_vec())
        .unwrap_or_default()
}

fn decode_kept(bytes: &[u8]) -> Option<Vec<Kept>> {
    let context = Context::new_dbus(Endian::Little, 0);
    let data = zvariant::serialized::Data::new(bytes, context);
    data.deserialize::<Vec<Kept>>().ok().map(|(kept, _)| kept)
}

fn png_of((width, height, stride, alpha, bits, given, pixels): Image) -> Option<Vec<u8>> {
    let (width, height, stride) = (
        u32::try_from(width).ok().filter(|&width| width > 0)?,
        u32::try_from(height).ok().filter(|&height| height > 0)?,
        usize::try_from(stride).ok()?,
    );
    let channels: u8 = if alpha { 4 } else { 3 };
    let rows = usize::try_from(height).ok()?;
    let row = usize::try_from(width).ok()? * usize::from(channels);
    if bits != 8
        || given != i32::from(channels)
        || stride < row
        || pixels.len() < stride * (rows - 1) + row
    {
        return None;
    }
    let (width, height, packed) = shrunk(width, height, stride, usize::from(channels), &pixels);
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, width, height);
    encoder.set_color(if alpha {
        png::ColorType::Rgba
    } else {
        png::ColorType::Rgb
    });
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(&packed).ok()?;
    writer.finish().ok()?;
    Some(png)
}

/// The longest side a notification's picture is kept at. It is shown no
/// more than 32 pixels across, and this keeps it sharp at any display's
/// scale; larger images are scaled down before encoding.
const MAX_PICTURE_SIDE: u32 = 256;

fn shrunk(
    width: u32,
    height: u32,
    stride: usize,
    channels: usize,
    pixels: &[u8],
) -> (u32, u32, Vec<u8>) {
    let factor = width.max(height).div_ceil(MAX_PICTURE_SIDE).max(1);
    let (kept_width, kept_height) = (width.div_ceil(factor), height.div_ceil(factor));
    let pixel = |x: u32, y: u32| {
        let at = y as usize * stride + x as usize * channels;
        &pixels[at..at + channels]
    };
    let mut packed = Vec::with_capacity(kept_width as usize * kept_height as usize * channels);
    for y in 0..kept_height {
        for x in 0..kept_width {
            let (mut colour, mut weight, mut count) = ([0_u64; 3], 0_u64, 0_u64);
            for under_y in y * factor..((y + 1) * factor).min(height) {
                for under_x in x * factor..((x + 1) * factor).min(width) {
                    let under = pixel(under_x, under_y);
                    let alpha = under.get(3).map_or(1, |&alpha| u64::from(alpha));
                    for (sum, &value) in colour.iter_mut().zip(under) {
                        *sum += u64::from(value) * alpha;
                    }
                    weight += alpha;
                    count += 1;
                }
            }
            let mean = |sum: u64, of: u64| {
                u8::try_from((sum + of / 2) / of.max(1)).expect("a mean of bytes is a byte")
            };
            packed.extend(colour.map(|sum| mean(sum, weight)));
            if channels == 4 {
                packed.push(mean(weight, count));
            }
        }
    }
    (kept_width, kept_height, packed)
}

pub fn ago(time: i64) -> String {
    let minutes = (jiff::Timestamp::now().as_microsecond() - time) / 60_000_000;
    match minutes {
        ..1 => tr!("now"),
        1..60 => tr!("minutes-min", minutes = &minutes.to_string()),
        60..1440 => tr!("hours-h", hours = &(minutes / 60).to_string()),
        _ => jiff::Timestamp::from_microsecond(time)
            .map(|then| {
                let day = then.to_zoned_datetime(jiff::tz::TimeZone::system()).date();
                meridian_time::date(day, meridian_time::Written::ShortDayMonth)
            })
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(id: u32, app: &str) -> Notification {
        Notification {
            id,
            owner: None,
            poster: None,
            app: app.to_owned(),
            entry: String::new(),
            settings: String::new(),
            summary: String::new(),
            body: String::new(),
            icon: String::new(),
            png: None,
            actions: Vec::new(),
            critical: false,
            low: false,
            transient: false,
            resident: false,
            timeout: -1,
            reply_placeholder: String::new(),
            time: 0,
            picture: None,
        }
    }

    #[test]
    fn a_sandboxed_app_goes_by_its_own_entry_and_changes_only_its_own() {
        let app = Poster::App(Some("org.example.App".to_owned()));
        assert_eq!(
            app.entry("org.meridian.Settings".to_owned(), "Settings"),
            "org.example.App"
        );
        assert_eq!(
            app.entry("org.example.App.Tool.desktop".to_owned(), ""),
            "org.example.App.Tool.desktop"
        );
        assert_eq!(
            app.entry("org.example.Apple".to_owned(), ""),
            "org.example.App"
        );
        assert_eq!(app.entry(String::new(), "Settings"), "org.example.App");
        let unnamed = Poster::App(None);
        assert_eq!(
            unnamed.entry("org.meridian.Settings".to_owned(), "Settings"),
            ""
        );
        assert!(app.may_change(&app) && Poster::Session.may_change(&Poster::Session));
        assert!(!app.may_change(&Poster::Session) && !Poster::Session.may_change(&app));
        assert!(!unnamed.may_change(&unnamed));
        assert_eq!(unnamed.settings("", "org.meridian.Settings"), "");
        assert_eq!(
            app.settings("org.example.App", "Settings"),
            "org-example-app"
        );
    }

    #[test]
    fn an_image_sent_with_padded_rows_is_kept_as_its_pixels() {
        // Two pixels a row, red then blue, rows padded to eight bytes.
        let pixels: Vec<u8> = [[255, 0, 0, 0, 0, 255, 9, 9]; 2].concat();
        let image = (2_i32, 2_i32, 8_i32, false, 8_i32, 3_i32, pixels);
        let png = png_of(image).expect("an image");
        let mut reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .expect("a PNG");
        let mut decoded = vec![0; reader.output_buffer_size().expect("a size")];
        let info = reader.next_frame(&mut decoded).expect("a frame");
        assert_eq!((info.width, info.height), (2, 2));
        assert_eq!(
            &decoded[..info.buffer_size()],
            [[255, 0, 0, 0, 0, 255]; 2].concat()
        );
        let short = (2_i32, 2_i32, 8_i32, false, 8_i32, 3_i32, vec![0_u8; 10]);
        assert!(png_of(short).is_none(), "a short image is refused");
    }

    #[test]
    fn a_large_image_is_kept_shrunk_its_colour_weighed_by_alpha() {
        // Opaque red beside clear green, every pixel, 1000 by 600.
        let row: Vec<u8> = [[255, 0, 0, 255], [0, 255, 0, 0]].concat().repeat(500);
        let image = (
            1000_i32,
            600_i32,
            4000_i32,
            true,
            8_i32,
            4_i32,
            row.repeat(600),
        );
        let png = png_of(image).expect("an image");
        let mut reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .expect("a PNG");
        let mut decoded = vec![0; reader.output_buffer_size().expect("a size")];
        let info = reader.next_frame(&mut decoded).expect("a frame");
        assert_eq!((info.width, info.height), (250, 150));
        assert_eq!(&decoded[..4], [255, 0, 0, 128]);
    }

    #[test]
    fn an_app_s_notifications_go_together_newest_first() {
        let passing = Notification {
            transient: true,
            ..from(5, "Mail")
        };
        let groups = by_app(&[
            from(1, "Chat"),
            from(2, "Mail"),
            from(3, "Chat"),
            from(4, "Chat"),
            passing,
        ]);
        let ids: Vec<(&str, Vec<u32>)> = groups
            .iter()
            .map(|(app, group)| {
                (
                    app.as_str(),
                    group.iter().map(|notification| notification.id).collect(),
                )
            })
            .collect();
        assert_eq!(ids, [("Chat", vec![4, 3, 1]), ("Mail", vec![2])]);
    }

    #[test]
    fn an_app_has_a_dot_while_one_of_its_listed_notifications_is_not_of_low_urgency() {
        let of = |id, settings: &str, low| Notification {
            settings: settings.to_owned(),
            low,
            ..from(id, settings)
        };
        let listed = [
            of(1, "chat", false),
            of(2, "mail", true),
            of(3, "news", false),
            of(4, "chat", true),
            Notification {
                transient: true,
                ..of(5, "clock", false)
            },
        ];
        let names = |dotted: HashSet<String>| {
            let mut names: Vec<String> = dotted.into_iter().collect();
            names.sort();
            names
        };
        assert_eq!(names(dotted(&listed, true, &[])), ["chat", "news"]);
        assert_eq!(names(dotted(&listed, true, &["news".to_owned()])), ["chat"]);
        assert_eq!(dotted(&listed, false, &[]), HashSet::default());
    }

    #[test]
    fn the_plain_text_tells_where_its_links_are() {
        let (markup, _) =
            markup_of("<b>Tom &amp; Ann</b> read https://example.org/a?b=1&amp;c=2 &#x2014; ok");
        let (text, links) = plain(&markup);
        assert_eq!(
            text,
            "Tom & Ann read https://example.org/a?b=1&c=2 \u{2014} ok"
        );
        assert_eq!(
            links,
            [(15..44, "https://example.org/a?b=1&c=2".to_owned())]
        );
        assert_eq!(&text[links[0].0.clone()], links[0].1);
        assert_eq!(plain("a & b <i").0, "a & b ");
    }

    #[test]
    fn text_that_is_not_markup_shows_as_it_is() {
        assert_eq!(markup_of("a < b & c").0, "a &lt; b &amp; c");
        assert_eq!(markup_of("<foo>x</foo>").0, "&lt;foo&gt;x&lt;/foo&gt;");
        assert_eq!(markup_of("<b>x</i>").0, "&lt;b&gt;x&lt;/i&gt;");
        assert_eq!(
            markup_of("<span weight='bold'>x</span> &#169;").0,
            "<span weight='bold'>x</span> &#169;"
        );
    }

    #[test]
    fn web_addresses_in_the_text_are_links() {
        assert_eq!(
            markup_of("See https://example.com/a?b=1&c=2."),
            (
                "See <a href=\"https://example.com/a?b=1&amp;c=2\">https://example.com/a?b=1&amp;c=2</a>."
                    .to_owned(),
                vec!["https://example.com/a?b=1&c=2".to_owned()]
            )
        );
        assert_eq!(
            markup_of("(about https://en.wikipedia.org/wiki/Rust_(language))").1,
            ["https://en.wikipedia.org/wiki/Rust_(language)"]
        );
        assert_eq!(
            markup_of("<https://example.org> and https://example.org").1,
            ["https://example.org"]
        );
    }

    #[test]
    fn long_runs_of_brackets_or_schemes_are_read_through_once() {
        let brackets = format!("https://a{}", ")".repeat(200_000));
        let schemes = "http:// ".repeat(100_000);
        for text in [brackets, schemes] {
            let started = std::time::Instant::now();
            linked(&text);
            assert!(
                started.elapsed() < std::time::Duration::from_secs(1),
                "{:?} to link {} bytes",
                started.elapsed(),
                text.len()
            );
        }
        assert_eq!(linked("https://a)))").1, ["https://a"]);
    }

    #[test]
    fn a_notification_keeps_a_few_actions_besides_a_click_and_an_answer() {
        let mut actions = vec!["x".repeat(2048), "Too long a key".to_owned()];
        actions.extend(
            (0..100_000)
                .flat_map(|number| [format!("action-{number}"), format!("Action {number}")]),
        );
        actions[3] = "é".repeat(5 * 1024);
        for key in ["default", INLINE_REPLY, "default"] {
            actions.extend([key.to_owned(), "Open".to_owned()]);
        }
        let kept = actions_of(actions);
        let keys: Vec<&str> = kept.iter().map(|(key, _)| key.as_str()).collect();
        let others: Vec<String> = (0..MAX_ACTIONS)
            .map(|number| format!("action-{number}"))
            .collect();
        assert_eq!(keys[..MAX_ACTIONS], others);
        assert_eq!(keys[MAX_ACTIONS..], ["default", INLINE_REPLY]);
        assert_eq!(kept[0].1, "é".repeat(MAX_SUMMARY_BYTES / 2));
    }

    #[test]
    fn a_summary_or_body_too_long_is_cut_between_characters() {
        let long = format!("a{}", "é".repeat(600));
        let kept = cut(long.clone(), MAX_SUMMARY_BYTES);
        assert_eq!(kept.len(), MAX_SUMMARY_BYTES - 1);
        assert!(long.starts_with(&kept));
        assert_eq!(cut("short".to_owned(), MAX_SUMMARY_BYTES), "short");
    }

    #[test]
    fn links_in_markup_are_kept_only_to_the_web_and_mail() {
        assert_eq!(
            markup_of("<b>Hi</b> <a href=\"https://example.org\">there</a>"),
            (
                "<b>Hi</b> <a href=\"https://example.org\">there</a>".to_owned(),
                vec!["https://example.org".to_owned()]
            )
        );
        assert_eq!(
            markup_of("<a href=\"file:///etc/passwd\">this</a> or <a href='mailto:a@b.org'>me</a>"),
            (
                "this or <a href='mailto:a@b.org'>me</a>".to_owned(),
                vec!["mailto:a@b.org".to_owned()]
            )
        );
    }

    #[test]
    fn text_that_is_not_markup_is_shown_as_it_is() {
        assert_eq!(
            markup_of("1 < 2 at http://example.org").0,
            "1 &lt; 2 at <a href=\"http://example.org\">http://example.org</a>"
        );
    }

    #[test]
    fn links_to_one_place_have_one_button() {
        let links = [
            "https://www.example.org/a",
            "https://example.org/b",
            "mailto:me@example.org",
            "https://example.com",
        ]
        .map(str::to_owned);
        assert_eq!(
            places_of(&links),
            [
                (
                    "https://www.example.org/a".to_owned(),
                    "example.org".to_owned()
                ),
                (
                    "mailto:me@example.org".to_owned(),
                    "me@example.org".to_owned()
                ),
            ]
        );
    }

    #[test]
    fn a_code_is_found_where_one_is_spoken_of() {
        assert_eq!(
            code_of("Sign in", "Your verification code is 482913."),
            Some("482913".to_owned())
        );
        assert_eq!(
            code_of("G-482913 is your Google code", ""),
            Some("482913".to_owned())
        );
        assert_eq!(
            code_of("Code", "Enter 123 456 to log in"),
            Some("123456".to_owned())
        );
        assert_eq!(code_of("Code", "Enter 123 4567 to log in"), None);
        assert_eq!(
            code_of("PIN", "<b>1234</b> is your PIN"),
            Some("1234".to_owned())
        );
        assert_eq!(code_of("Meeting", "Room 4021 at 10:30"), None);
        assert_eq!(
            code_of("Your code", "See https://example.org/12345678 for 5531"),
            Some("5531".to_owned())
        );
    }

    #[test]
    fn kept_notifications_round_trip_through_zvariant() {
        let kept: Vec<Kept> = vec![(
            7,
            "Mail".to_owned(),
            "org.example.Mail".to_owned(),
            "New message".to_owned(),
            "Hello & <world>".to_owned(),
            "mail-unread".to_owned(),
            vec![1, 2, 3, 4],
            1_700_000_000_000_000,
            true,
        )];
        let encoded = encode_kept(&kept);
        assert_eq!(decode_kept(&encoded), Some(kept));
        assert_eq!(decode_kept(b""), None);
    }

    #[test]
    fn sandboxed_notification_icons_are_restricted_to_shared_folders() {
        let host = Poster::Session;
        assert_eq!(
            host.icon("/etc/hostname".to_owned()),
            IconChoice::Direct("/etc/hostname".to_owned())
        );

        let app_id = format!("org.example.NotifyTest{}", std::process::id());
        let boxed = Poster::App(Some(app_id.clone()));
        assert_eq!(
            boxed.icon("mail-unread-symbolic".to_owned()),
            IconChoice::Direct("mail-unread-symbolic".to_owned())
        );
        assert_eq!(
            boxed.icon("/etc/hostname".to_owned()),
            IconChoice::Shared {
                app: app_id.clone(),
                path: PathBuf::from("/etc/hostname"),
            }
        );
        assert_eq!(
            boxed.icon("file:///etc/hostname".to_owned()),
            IconChoice::Shared {
                app: app_id.clone(),
                path: PathBuf::from("/etc/hostname"),
            }
        );
        assert_eq!(
            Poster::App(None).icon("/etc/hostname".to_owned()),
            IconChoice::Dropped
        );
        assert!(stage_shared_icon(&app_id, Path::new("/etc/hostname"), 1, 1).is_none());

        if let Some(runtime) = meridian_dirs::runtime_dir() {
            let shared = runtime.join("app").join(&app_id);
            std::fs::create_dir_all(&shared).expect("shared app dir");
            let ok_file = shared.join("avatar.png");
            std::fs::write(&ok_file, b"png").expect("shared file");
            let escape_link = shared.join("escape.png");
            let _ = std::fs::remove_file(&escape_link);
            std::os::unix::fs::symlink("/etc/hostname", &escape_link).expect("symlink");

            let staged = stage_shared_icon(&app_id, &ok_file, 99, 12345)
                .expect("shared file stages into private runtime dir");
            assert_ne!(staged, ok_file);
            assert_eq!(std::fs::read(&staged).expect("staged bytes"), b"png");
            let _ = std::fs::remove_file(&staged);
            assert!(stage_shared_icon(&app_id, &escape_link, 99, 12346).is_none());

            let _ = std::fs::remove_dir_all(&shared);
        }
    }

    #[test]
    fn write_picture_creates_private_nested_directories_and_files() {
        use std::os::unix::fs::MetadataExt;

        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join("meridian").join("notifications");
        let path = write_picture_in(&dir, 7, 42, b"png-bytes").expect("picture written");
        assert_eq!(path, dir.join("7-42.png"));
        assert_eq!(fs::read(&path).expect("bytes"), b"png-bytes");
        assert_eq!(
            fs::metadata(root.path().join("meridian"))
                .expect("parent metadata")
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&dir).expect("dir metadata").mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&path).expect("file metadata").mode() & 0o777,
            0o600
        );
    }
}
