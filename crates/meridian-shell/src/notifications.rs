//! The desktop's notification server, org.freedesktop.Notifications: each
//! notification shows as a banner at the top right, under the bar, for a
//! few seconds, or until it is clicked when it is critical, and stays in
//! the list at the bottom of the Control Center until it is dismissed
//! there, kept for when the shell starts again. Do Not Disturb,
//! org.gnome.desktop.notifications show-banners off, keeps all but critical
//! ones out of the banners and quiet, and can be on a schedule. Each app's
//! own settings can keep its notifications out, or out of the banners, or
//! quiet. The lock screen is told how many wait from each app, of those it
//! may show, over org.meridian.Notifications. An app with notifications
//! listed has a dot on its icon, unless they are all of low urgency or
//! org.meridian.notifications turns its dots off.

use std::{
    cell::{Cell, RefCell, RefMut},
    collections::HashSet,
    fs,
    ops::Range,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use gio::prelude::*;

use crate::control_center::alerts;
use crate::{
    motion::settings_if_installed,
    schedule::{Keys, Schedule},
};
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::Haptic;

const PATH: &str = "/org/freedesktop/Notifications";
const DOTS: &str = "dots";
const NO_DOTS: &str = "apps-without-dots";
const NO_VIBRATION: &str = "apps-without-vibration";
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

const MOST_LINKS: usize = 2;
const RING_BUZZ_EVERY: std::time::Duration = std::time::Duration::from_secs(3);
/// The most notifications listed: past them the oldest go, as each is
/// kept on disk and drawn in the list.
const MOST_KEPT: usize = 100;

#[derive(Clone, Copy)]
enum Reason {
    Expired = 1,
    Dismissed = 2,
    Closed = 3,
}

#[derive(Clone)]
struct Notification {
    id: u32,
    app: String,
    entry: String,
    settings: String,
    summary: String,
    body: String,
    icon: String,
    png: Option<glib::Bytes>,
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
            .then(|| gio_unix::DesktopAppInfo::new(&format!("{entry}.desktop")))
            .flatten()
        else {
            return;
        };
        if self.app.is_empty() {
            self.app = gio::prelude::AppInfoExt::name(&info).into();
        }
        if self.icon.is_empty()
            && let Some(themed) =
                gio::prelude::AppInfoExt::icon(&info).and_downcast::<gio::ThemedIcon>()
            && let Some(name) = themed.names().first()
        {
            self.icon = name.to_string();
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
                        gettext("Reply")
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

/// Writes the image of `notification` down where a list can show it from,
/// in the runtime directory, as it never outlives the session.
fn picture_of(notification: &Notification) -> Option<PathBuf> {
    let png = notification.png.as_ref()?;
    let path = glib::user_runtime_dir()
        .join("meridian")
        .join("notifications")
        .join(format!("{}-{}.png", notification.id, notification.time));
    let written = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&path, png));
    match written {
        Ok(()) => Some(path),
        Err(error) => {
            tracing::warn!("cannot write {}: {error}", path.display());
            None
        }
    }
}

fn forget_picture(notification: &Notification) {
    if let Some(path) = &notification.picture {
        let _ = fs::remove_file(path);
    }
}

fn kept_path() -> PathBuf {
    glib::user_state_dir()
        .join("meridian")
        .join("notifications")
}

type BannerFollowers = RefCell<Vec<Box<dyn Fn(Banner)>>>;

pub struct Notifications {
    settings: Option<gio::Settings>,
    dot_settings: Option<gio::Settings>,
    display: meridian_toolkit::Display,
    urgent: Cell<Option<u32>>,
    _quiet_hours: Option<Rc<Schedule>>,
    connection: RefCell<Option<gio::DBusConnection>>,
    owner: RefCell<Option<gio::OwnerId>>,
    registrations: RefCell<Vec<gio::RegistrationId>>,
    last_id: Cell<u32>,
    writing: Cell<bool>,
    stale: Cell<bool>,
    notifications: RefCell<Vec<Notification>>,
    listed: RefCell<Option<Listed>>,
    dotted: RefCell<Option<HashSet<String>>>,
    followers: RefCell<Vec<Box<dyn Fn()>>>,
    banner_followers: BannerFollowers,
}

impl Notifications {
    pub fn new(display: &meridian_toolkit::Display) -> Rc<Self> {
        let settings = settings_if_installed("org.gnome.desktop.notifications");
        let notifications = Rc::new(Self {
            _quiet_hours: quiet_hours(settings.as_ref()),
            settings,
            dot_settings: settings_if_installed("org.meridian.notifications"),
            display: display.clone(),
            urgent: Cell::new(None),
            connection: RefCell::default(),
            owner: RefCell::default(),
            registrations: RefCell::default(),
            last_id: Cell::new(0),
            writing: Cell::new(false),
            stale: Cell::new(false),
            notifications: RefCell::default(),
            listed: RefCell::default(),
            dotted: RefCell::default(),
            followers: RefCell::default(),
            banner_followers: RefCell::default(),
        });
        if let Some(settings) = &notifications.settings {
            let weak = Rc::downgrade(&notifications);
            settings.connect_changed(Some("show-in-lock-screen"), move |_, _| {
                if let Some(notifications) = weak.upgrade() {
                    notifications.emit(LOCK_SCREEN, "Changed", None);
                }
            });
        }
        if let Some(dot_settings) = &notifications.dot_settings {
            let weak = Rc::downgrade(&notifications);
            dot_settings.connect_changed(None, move |_, key| {
                if let Some(notifications) = weak.upgrade()
                    && [DOTS, NO_DOTS].contains(&key)
                {
                    notifications.dotted.take();
                    notifications.changed();
                }
            });
        }
        notifications.restore();
        notifications.serve();
        notifications
    }

    fn serve(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let owner = gio::bus_own_name(
            gio::BusType::Session,
            INTERFACE,
            gio::BusNameOwnerFlags::NONE,
            move |connection, _| {
                if let Some(notifications) = weak.upgrade() {
                    notifications.register(&connection);
                }
            },
            |_, _| {},
            |_, name| {
                tracing::warn!("another notification server has {name}; none are shown");
            },
        );
        self.owner.replace(Some(owner));
    }

    fn register(self: &Rc<Self>, connection: &gio::DBusConnection) {
        let node = gio::DBusNodeInfo::for_xml(INTROSPECTION).expect("the notification interfaces");
        let weak = Rc::downgrade(self);
        let served = connection
            .register_object(
                PATH,
                &node
                    .lookup_interface(INTERFACE)
                    .expect("the notification interface"),
            )
            .method_call(move |_, _, _, _, method, parameters, invocation| {
                let Some(notifications) = weak.upgrade() else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.Failed",
                        "the shell is going",
                    );
                    return;
                };
                match method {
                    "GetCapabilities" => invocation.return_value(Some(
                        &(vec![
                            "actions",
                            "body",
                            "body-markup",
                            "icon-static",
                            "inline-reply",
                            "persistence",
                        ],)
                            .to_variant(),
                    )),
                    "Notify" => match notifications.notify(&parameters) {
                        Some(id) => invocation.return_value(Some(&(id,).to_variant())),
                        None => invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.InvalidArgs",
                            "not a notification",
                        ),
                    },
                    "CloseNotification" => {
                        if let Some((id,)) = parameters.get::<(u32,)>() {
                            notifications.close(id, Reason::Closed);
                        }
                        invocation.return_value(None);
                    }
                    "GetServerInformation" => invocation.return_value(Some(
                        &("Meridian", "Meridian", env!("CARGO_PKG_VERSION"), "1.2").to_variant(),
                    )),
                    _ => invocation
                        .return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method),
                }
            })
            .build();
        let weak = Rc::downgrade(self);
        let told = connection
            .register_object(
                PATH,
                &node
                    .lookup_interface(LOCK_SCREEN)
                    .expect("the lock screen's interface"),
            )
            .method_call(
                move |_, _, _, _, method, _, invocation| match weak.upgrade() {
                    Some(notifications) if method == "LockScreen" => {
                        invocation.return_value(Some(&(notifications.lock_screen(),).to_variant()));
                    }
                    _ => invocation
                        .return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method),
                },
            )
            .build();
        match served.and_then(|served| told.map(|told| [served, told])) {
            Ok(registrations) => {
                self.registrations.replace(registrations.into());
                self.connection.replace(Some(connection.clone()));
            }
            Err(error) => {
                tracing::warn!("notifications cannot be served: {error}");
            }
        }
    }

    fn lock_screen(&self) -> Vec<(String, String, u32)> {
        if self
            .settings
            .as_ref()
            .is_some_and(|settings| !settings.boolean("show-in-lock-screen"))
        {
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
            let (on, off) = self
                .dot_settings
                .as_ref()
                .map_or((true, Vec::new()), |settings| {
                    let off = settings.strv(NO_DOTS);
                    let off: Vec<String> = off.iter().map(ToString::to_string).collect();
                    (settings.boolean(DOTS), off)
                });
            dotted(&self.notifications.borrow(), on, &off)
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
            self.emit(
                INTERFACE,
                "ActivationToken",
                Some(&(id, token).to_variant()),
            );
        }
        self.emit(INTERFACE, "ActionInvoked", Some(&(id, action).to_variant()));
        self.acted_on(&notification);
        None
    }

    fn emit(&self, interface: &str, signal: &str, parameters: Option<&glib::Variant>) {
        if let Some(connection) = self.connection.borrow().as_ref()
            && let Err(error) = connection.emit_signal(None, PATH, interface, signal, parameters)
        {
            tracing::warn!("{signal} was not sent: {error}");
        }
    }

    fn take_in(self: &Rc<Self>, notification: &mut Notification, replaces: u32) {
        let replacing = replaces != 0
            && self
                .notifications
                .borrow()
                .iter()
                .any(|kept| kept.id == replaces);
        notification.id = if replacing {
            replaces
        } else {
            self.last_id.get() + 1
        };
        notification.picture = picture_of(notification);
        if replacing {
            self.tell(Banner::Went(replaces));
            if let Some(kept) = self
                .notifications_mut()
                .iter_mut()
                .find(|kept| kept.id == replaces)
            {
                forget_picture(kept);
                *kept = notification.clone();
            }
        } else {
            self.last_id.set(notification.id);
            self.notifications_mut().push(notification.clone());
            let over = self.notifications.borrow().len().saturating_sub(MOST_KEPT);
            let oldest: Vec<u32> = self.notifications.borrow()[..over]
                .iter()
                .map(|kept| kept.id)
                .collect();
            for id in oldest {
                self.close(id, Reason::Expired);
            }
        }
    }

    fn notify(self: &Rc<Self>, parameters: &glib::Variant) -> Option<u32> {
        let (app, replaces, icon, summary, body, actions, hints, timeout): (
            String,
            u32,
            String,
            String,
            String,
            Vec<String>,
            glib::VariantDict,
            i32,
        ) = parameters.get()?;
        let text = |name: &str, alternative: &str| {
            hints
                .lookup::<String>(name)
                .ok()
                .flatten()
                .or_else(|| hints.lookup::<String>(alternative).ok().flatten())
                .unwrap_or_default()
        };
        let flag = |name: &str| hints.lookup::<bool>(name).ok().flatten().unwrap_or(false);
        let named = text("desktop-entry", "desktop_entry");
        let entry = if named.is_empty() {
            alerts::entry_named(&app).unwrap_or_default()
        } else {
            named
        };
        let mut notification = Notification {
            id: 0,
            settings: alerts::settings_name(&entry, &app),
            entry: entry.trim_end_matches(".desktop").to_owned(),
            app,
            summary,
            body,
            icon: text("image-path", "image_path"),
            png: None,
            actions: actions
                .chunks_exact(2)
                .map(|pair| (pair[0].clone(), pair[1].clone()))
                .collect(),
            critical: hints.lookup::<u8>("urgency").ok().flatten() == Some(2),
            low: hints.lookup::<u8>("urgency").ok().flatten() == Some(0),
            reply_placeholder: hints
                .lookup::<String>("x-kde-reply-placeholder-text")
                .ok()
                .flatten()
                .unwrap_or_default(),
            transient: flag("transient"),
            resident: flag("resident"),
            timeout,
            time: glib::real_time(),
            picture: None,
        };
        if notification.icon.is_empty() {
            notification.icon = icon;
        }
        let allowed = alerts::allowed(self.settings.as_ref(), &entry, &notification.app);
        if !allowed.shown {
            // Taken, with an id as any, but kept from sight.
            let id = self.last_id.get() + 1;
            self.last_id.set(id);
            return Some(id);
        }
        notification.fill_from_entry(&entry);
        notification.png = hints
            .lookup_value("image-data", None)
            .or_else(|| hints.lookup_value("image_data", None))
            .and_then(|image| png_of(&image));

        self.take_in(&mut notification, replaces);
        self.keep();
        let quiet = self
            .settings
            .as_ref()
            .is_some_and(|settings| !settings.boolean("show-banners"))
            && !notification.critical;
        if !quiet && (allowed.banners || notification.critical) {
            self.tell(Banner::Came(notification.id));
        }
        // A call's ring is its sound, played by whoever rings: it makes
        // none here, and buzzes all the same.
        let rings = notification.critical && text("category", "category") == "call.incoming";
        if !quiet && allowed.sound && (alerts::play(&hints) || rings) {
            self.buzz(&notification, rings);
        }
        self.changed();
        Some(notification.id)
    }

    fn buzz(self: &Rc<Self>, notification: &Notification, rings: bool) {
        let off = self.dot_settings.as_ref().is_some_and(|settings| {
            settings
                .strv(NO_VIBRATION)
                .iter()
                .any(|app| app.as_str() == notification.settings)
        });
        if off {
            return;
        }
        if notification.critical {
            let id = notification.id;
            self.urgent.set(Some(id));
            self.display.feel(Haptic::Urgent);
            if rings {
                let weak = Rc::downgrade(self);
                glib::timeout_add_local(RING_BUZZ_EVERY, move || {
                    let Some(notifications) = weak.upgrade() else {
                        return glib::ControlFlow::Break;
                    };
                    if notifications.urgent.get() != Some(id) {
                        return glib::ControlFlow::Break;
                    }
                    notifications.display.feel(Haptic::Urgent);
                    glib::ControlFlow::Continue
                });
            }
        } else {
            self.display.feel(Haptic::Notification);
        }
    }

    fn calm(&self, id: u32) {
        if self.urgent.get() == Some(id) {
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
        glib::spawn_future_local(async move {
            loop {
                let Some(notifications) = weak.upgrade() else {
                    return;
                };
                if !notifications.stale.replace(false) {
                    notifications.writing.set(false);
                    return;
                }
                let kept = notifications.kept().to_variant().data_as_bytes();
                drop(notifications);
                let path = kept_path();
                let written = gio::spawn_blocking(move || {
                    path.parent()
                        .map_or(Ok(()), fs::create_dir_all)
                        .map_err(|error| error.to_string())
                        .and_then(|()| {
                            glib::file_set_contents(&path, &kept).map_err(|error| error.to_string())
                        })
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
                    notification
                        .png
                        .as_ref()
                        .map(|png| png.to_vec())
                        .unwrap_or_default(),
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
        let Some(kept) = glib::Variant::from_bytes::<Vec<Kept>>(&glib::Bytes::from_owned(data))
            .get::<Vec<Kept>>()
        else {
            return;
        };
        let restored: Vec<Notification> = kept
            .into_iter()
            .map(
                |(id, app, settings, summary, body, icon, image, time, low)| {
                    let png = (!image.is_empty()).then(|| glib::Bytes::from_owned(image));
                    let mut notification = Notification {
                        id,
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
                    };
                    notification.picture = picture_of(&notification);
                    notification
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
        *self.notifications_mut() = restored;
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
            let before = notifications.len();
            notifications.retain(|notification| {
                let gone = notification.id == id;
                if gone {
                    forget_picture(notification);
                }
                !gone
            });
            notifications.len() != before
        };
        if !removed {
            return;
        }
        self.calm(id);
        self.tell(Banner::Went(id));
        self.keep();
        self.changed();
        self.emit(
            INTERFACE,
            "NotificationClosed",
            Some(&(id, reason as u32).to_variant()),
        );
    }

    /// Closes every notification at once, the list going as one.
    pub fn clear(self: &Rc<Self>) {
        let gone = std::mem::take(&mut *self.notifications_mut());
        let ids: Vec<u32> = gone
            .iter()
            .map(|notification| {
                forget_picture(notification);
                notification.id
            })
            .collect();
        for &id in &ids {
            self.calm(id);
            self.tell(Banner::Went(id));
        }
        self.keep();
        self.changed();
        for id in ids {
            self.emit(
                INTERFACE,
                "NotificationClosed",
                Some(&(id, Reason::Dismissed as u32).to_variant()),
            );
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
        self.emit(
            INTERFACE,
            "NotificationReplied",
            Some(&(id, answer).to_variant()),
        );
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

fn quiet_hours(notifications: Option<&gio::Settings>) -> Option<Rc<Schedule>> {
    let notifications = notifications?.clone();
    let keys = Keys {
        scheduled: "do-not-disturb-scheduled",
        from: "do-not-disturb-from",
        until: "do-not-disturb-until",
    };
    Some(Schedule::watch(
        settings_if_installed("org.meridian.notifications")?,
        keys,
        move |quiet| {
            let _ = notifications.set_boolean("show-banners", !quiet);
        },
    ))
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

impl Drop for Notifications {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            for registration in self.registrations.take() {
                let _ = connection.unregister_object(registration);
            }
        }
        if let Some(owner) = self.owner.take() {
            gio::bus_unown_name(owner);
        }
    }
}

fn markup_of(text: &str) -> (String, Vec<String>) {
    if readable(&unlinked(text)) {
        linked(text)
    } else {
        linked(&glib::markup_escape_text(text))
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
        let place = glib::Uri::parse(link, glib::UriFlags::NONE)
            .ok()
            .and_then(|uri| {
                uri.host()
                    .map(|host| host.trim_start_matches("www.").to_owned())
                    .or_else(|| (uri.scheme() == "mailto").then(|| uri.path().to_string()))
            })
            .unwrap_or_else(|| link.clone());
        if places.len() < MOST_LINKS && !places.iter().any(|(_, known)| *known == place) {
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
    while let Some(start) = ["https://", "http://"]
        .iter()
        .filter_map(|scheme| rest.find(scheme))
        .min()
    {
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
        // Not the stop or bracket closing the sentence around it.
        while let Some(last) = address[..end].chars().last() {
            let unopened = last == ')'
                && address[..end].matches('(').count() < address[..end].matches(')').count();
            if ".,;:!?'".contains(last) || unopened {
                end -= last.len_utf8();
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

fn png_of(image: &glib::Variant) -> Option<glib::Bytes> {
    let (width, height, stride, alpha, bits, given, pixels): (
        i32,
        i32,
        i32,
        bool,
        i32,
        i32,
        Vec<u8>,
    ) = image.get()?;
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
    Some(glib::Bytes::from_owned(png))
}

/// The longest side a notification's picture is kept at. It is shown no
/// more than 32 pixels across, and this keeps it sharp at any display's
/// scale; larger images are scaled down before encoding.
const MOST_PICTURE_SIDE: u32 = 256;

fn shrunk(
    width: u32,
    height: u32,
    stride: usize,
    channels: usize,
    pixels: &[u8],
) -> (u32, u32, Vec<u8>) {
    let factor = width.max(height).div_ceil(MOST_PICTURE_SIDE).max(1);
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
    let minutes = (glib::real_time() - time) / 60_000_000;
    match minutes {
        ..1 => gettext("now"),
        1..60 => gettext_f("{minutes} min", &[("minutes", &minutes.to_string())]),
        60..1440 => gettext_f("{hours} h", &[("hours", &(minutes / 60).to_string())]),
        _ => glib::DateTime::from_unix_local(time / 1_000_000)
            // Translators: a day of the year, as strftime writes it.
            .and_then(|then| then.format(&gettext("%b %-d")))
            .map(String::from)
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(id: u32, app: &str) -> Notification {
        Notification {
            id,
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
    fn an_image_sent_with_padded_rows_is_kept_as_its_pixels() {
        // Two pixels a row, red then blue, rows padded to eight bytes.
        let pixels: Vec<u8> = [[255, 0, 0, 0, 0, 255, 9, 9]; 2].concat();
        let image = (2_i32, 2_i32, 8_i32, false, 8_i32, 3_i32, pixels).to_variant();
        let png = png_of(&image).expect("an image");
        let mut reader = png::Decoder::new(std::io::Cursor::new(png.to_vec()))
            .read_info()
            .expect("a PNG");
        let mut decoded = vec![0; reader.output_buffer_size().expect("a size")];
        let info = reader.next_frame(&mut decoded).expect("a frame");
        assert_eq!((info.width, info.height), (2, 2));
        assert_eq!(
            &decoded[..info.buffer_size()],
            [[255, 0, 0, 0, 0, 255]; 2].concat()
        );
        let short = (2_i32, 2_i32, 8_i32, false, 8_i32, 3_i32, vec![0_u8; 10]).to_variant();
        assert!(png_of(&short).is_none(), "a short image is refused");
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
        )
            .to_variant();
        let png = png_of(&image).expect("an image");
        let mut reader = png::Decoder::new(std::io::Cursor::new(png.to_vec()))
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
        assert!(dotted(&listed, false, &[]).is_empty());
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
}
