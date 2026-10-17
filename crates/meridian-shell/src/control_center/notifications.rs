//! The desktop's notification server, org.freedesktop.Notifications: each
//! notification shows as a banner at the top right, under the bar, for a
//! few seconds, or until it is clicked when it is critical, and stays in
//! the list at the bottom of the Control Center until it is dismissed
//! there, kept for when the shell starts again. Do Not Disturb,
//! org.gnome.desktop.notifications show-banners off, keeps all but critical
//! ones out of the banners and quiet, and can be on a schedule. Each app's
//! own settings can keep its notifications out, or out of the banners, or
//! quiet. The lock screen is told how many wait from each app, of those it
//! may show, over org.meridian.Notifications.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fs,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use super::alerts;
use crate::{
    apps, menu,
    motion::{self, Spring, settings_if_installed},
    reveal::Reveal,
    schedule::{Keys, Schedule},
    slide::{Pose, Slide},
    wayland::Wayland,
};
use meridian_glass::{Corners, Glass, Tier};
use meridian_i18n::{gettext, gettext_f, ngettext_f};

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
  </interface>
  <interface name="org.meridian.Notifications">
    <method name="LockScreen"><arg type="a(ssu)" direction="out"/></method>
    <signal name="Changed"/>
  </interface>
</node>"#;
const STYLE: &str = include_str!("notifications.css");
const INLINE_REPLY: &str = "inline-reply";

const BANNER_MSEC: u32 = 5000;
const MOST_BANNERS: usize = 3;
const BANNER_EDGE: f64 = 32.0;
/// Around a banner, inside the room it opens in, for its shadow (the card
/// tier's, 0 4px 16px in glass.css) not to be cut off with the room: above,
/// aside and below. notifications.css takes it back around the room.
const SHADOW_ROOM: [i32; 3] = [12, 16, 20];
const MOST_LINKS: usize = 2;
const THROWN: f64 = 1.0 / 3.0;
const ICON_SIZE: i32 = 32;
const LIST_HEIGHT: i32 = 320;
const ROW_SPACING: i32 = 8;
const ROW_SHIFT: f64 = 48.0;
/// How long after the row over it each row starts to go when they all do,
/// and the most rows that wait for the ones over them.
const STAGGER_MSEC: u32 = 30;
const MOST_STAGGERED: usize = 8;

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
    settings: String,
    summary: String,
    body: String,
    icon: String,
    image: Option<gdk::Texture>,
    png: Option<glib::Bytes>,
    actions: Vec<(String, String)>,
    critical: bool,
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

type Kept = (u32, String, String, String, String, String, Vec<u8>, i64);

fn kept_path() -> PathBuf {
    glib::user_state_dir()
        .join("meridian")
        .join("notifications")
}

struct Shown {
    id: u32,
    card: gtk::Box,
    when: gtk::Label,
    msec: Option<u32>,
    replies: bool,
    replying: bool,
}

enum Row {
    Notification(Box<Notification>),
    More(String, String),
}

impl Row {
    fn stays_for(&self, other: &Row) -> bool {
        match (self, other) {
            (Row::Notification(shown), Row::Notification(other)) => {
                shown.id == other.id && shown.time == other.time
            }
            (Row::More(app, _), Row::More(other, _)) => app == other,
            _ => false,
        }
    }
}

struct Listed {
    row: Row,
    room: Reveal,
    slide: Slide,
    when: Option<gtk::Label>,
}

pub struct Notifications {
    glass: Rc<Glass>,
    wayland: Rc<Wayland>,
    activated: Box<dyn Fn()>,
    section: Reveal,
    list: gtk::Box,
    window: gtk::Window,
    banners: gtk::Box,
    settings: Option<gio::Settings>,
    _quiet_hours: Option<Rc<Schedule>>,
    connection: RefCell<Option<gio::DBusConnection>>,
    owner: RefCell<Option<gio::OwnerId>>,
    registrations: RefCell<Vec<gio::RegistrationId>>,
    last_id: Cell<u32>,
    writing: Cell<bool>,
    stale: Cell<bool>,
    banners_hidden: Cell<bool>,
    notifications: RefCell<Vec<Notification>>,
    rows: RefCell<Vec<Listed>>,
    waiting: RefCell<Vec<Reveal>>,
    expanded: RefCell<HashSet<String>>,
    shown_banners: RefCell<Vec<Shown>>,
    timeouts: RefCell<HashMap<u32, glib::SourceId>>,
}

impl Notifications {
    /// Fills `section`, the list's place in the Control Center, which opens
    /// while there is any; `activated` runs once a click has done what the
    /// notification offers.
    pub fn new(
        application: &adw::Application,
        glass: &Rc<Glass>,
        wayland: &Rc<Wayland>,
        section: &Reveal,
        activated: impl Fn() + 'static,
    ) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let (list, clear) = fill_section(section);
        inset_when_shown(glass, &clear);

        let window = gtk::Window::builder()
            .application(application)
            .title(gettext("Notifications"))
            .css_classes(["banners"])
            .build();
        window.init_layer_shell();
        window.set_namespace(Some("notifications"));
        window.set_layer(Layer::Top);
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Right, true);
        window.set_keyboard_mode(KeyboardMode::None);
        let banners = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["banners"])
            .build();
        window.set_child(Some(&banners));

        let settings = settings_if_installed("org.gnome.desktop.notifications");
        let notifications = Rc::new(Self {
            glass: Rc::clone(glass),
            wayland: Rc::clone(wayland),
            activated: Box::new(activated),
            section: section.clone(),
            list,
            window,
            banners,
            _quiet_hours: quiet_hours(settings.as_ref()),
            settings,
            connection: RefCell::default(),
            owner: RefCell::default(),
            registrations: RefCell::default(),
            last_id: Cell::new(0),
            writing: Cell::new(false),
            stale: Cell::new(false),
            banners_hidden: Cell::new(false),
            notifications: RefCell::default(),
            rows: RefCell::default(),
            waiting: RefCell::default(),
            expanded: RefCell::default(),
            shown_banners: RefCell::default(),
            timeouts: RefCell::default(),
        });
        let weak = Rc::downgrade(&notifications);
        clear.connect_clicked(move |_| {
            if let Some(notifications) = weak.upgrade() {
                notifications.clear();
            }
        });
        if let Some(settings) = &notifications.settings {
            let weak = Rc::downgrade(&notifications);
            settings.connect_changed(Some("show-in-lock-screen"), move |_, _| {
                if let Some(notifications) = weak.upgrade() {
                    notifications.emit(LOCK_SCREEN, "Changed", None);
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

    fn emit(&self, interface: &str, signal: &str, parameters: Option<&glib::Variant>) {
        if let Some(connection) = self.connection.borrow().as_ref()
            && let Err(error) = connection.emit_signal(None, PATH, interface, signal, parameters)
        {
            tracing::warn!("{signal} was not sent: {error}");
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
        let entry = text("desktop-entry", "desktop_entry");
        let mut notification = Notification {
            id: 0,
            settings: alerts::settings_name(&entry, &app),
            app,
            summary,
            body,
            icon: text("image-path", "image_path"),
            image: None,
            png: None,
            actions: actions
                .chunks_exact(2)
                .map(|pair| (pair[0].clone(), pair[1].clone()))
                .collect(),
            critical: hints.lookup::<u8>("urgency").ok().flatten() == Some(2),
            reply_placeholder: hints
                .lookup::<String>("x-kde-reply-placeholder-text")
                .ok()
                .flatten()
                .unwrap_or_default(),
            transient: flag("transient"),
            resident: flag("resident"),
            timeout,
            time: glib::real_time(),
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
        notification.image = hints
            .lookup_value("image-data", None)
            .or_else(|| hints.lookup_value("image_data", None))
            .and_then(|image| texture_of(&image));
        notification.png = notification
            .image
            .as_ref()
            .filter(|_| !notification.transient)
            .map(gdk::Texture::save_to_png_bytes);

        // One that replaces another takes its place, and its id.
        let replacing = replaces != 0
            && self
                .notifications
                .borrow()
                .iter()
                .any(|kept| kept.id == replaces);
        if replacing {
            notification.id = replaces;
            self.drop_banner(replaces);
            if let Some(kept) = self
                .notifications
                .borrow_mut()
                .iter_mut()
                .find(|kept| kept.id == replaces)
            {
                *kept = notification.clone();
            }
        } else {
            notification.id = self.last_id.get() + 1;
            self.last_id.set(notification.id);
            self.notifications.borrow_mut().push(notification.clone());
        }
        self.keep();
        let quiet = self
            .settings
            .as_ref()
            .is_some_and(|settings| !settings.boolean("show-banners"))
            && !notification.critical;
        if !quiet && (allowed.banners || notification.critical) {
            self.show_banner(&notification);
        }
        if !quiet && allowed.sound {
            alerts::play(&hints);
        }
        self.show_list();
        Some(notification.id)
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
            .map(|(id, app, settings, summary, body, icon, image, time)| {
                let png = (!image.is_empty()).then(|| glib::Bytes::from_owned(image));
                Notification {
                    id,
                    app,
                    settings,
                    summary,
                    body,
                    icon,
                    image: png
                        .as_ref()
                        .and_then(|png| gdk::Texture::from_bytes(png).ok()),
                    png,
                    actions: Vec::new(),
                    critical: false,
                    transient: false,
                    resident: false,
                    timeout: 0,
                    reply_placeholder: String::new(),
                    time,
                }
            })
            .collect();
        self.last_id.set(
            restored
                .iter()
                .map(|notification| notification.id)
                .max()
                .unwrap_or(0),
        );
        self.notifications.replace(restored);
        self.show_list();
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
            let mut notifications = self.notifications.borrow_mut();
            let before = notifications.len();
            notifications.retain(|notification| notification.id != id);
            notifications.len() != before
        };
        if !removed {
            return;
        }
        self.drop_banner(id);
        self.keep();
        self.show_list();
        self.emit(
            INTERFACE,
            "NotificationClosed",
            Some(&(id, reason as u32).to_variant()),
        );
    }

    fn clear(self: &Rc<Self>) {
        let ids: Vec<u32> = self
            .notifications
            .take()
            .iter()
            .map(|notification| notification.id)
            .collect();
        for &id in &ids {
            self.drop_banner(id);
        }
        self.keep();
        self.show_list();
        for id in ids {
            self.emit(
                INTERFACE,
                "NotificationClosed",
                Some(&(id, Reason::Dismissed as u32).to_variant()),
            );
        }
    }

    fn invoke(self: &Rc<Self>, id: u32, action: &str) {
        let Some(notification) = self.find(id) else {
            return;
        };
        self.emit(INTERFACE, "ActionInvoked", Some(&(id, action).to_variant()));
        if notification.resident {
            self.drop_banner(id);
        } else {
            self.close(id, Reason::Dismissed);
        }
    }

    fn opened(self: &Rc<Self>, id: u32, banner: bool) -> Rc<dyn Fn()> {
        let weak = Rc::downgrade(self);
        Rc::new(move || {
            if let Some(notifications) = weak.upgrade() {
                if banner {
                    notifications.drop_banner(id);
                } else {
                    (notifications.activated)();
                }
            }
        })
    }

    fn buttons(
        self: &Rc<Self>,
        notification: &Notification,
        links: &[String],
        opened: &Rc<dyn Fn()>,
        reply: Option<&(gtk::Box, gtk::Entry)>,
    ) -> adw::WrapBox {
        // On further lines where they do not fit on one, rather than each
        // cut short.
        let buttons = adw::WrapBox::builder()
            .child_spacing(6)
            .line_spacing(6)
            .natural_line_length(0)
            .margin_top(6)
            .build();
        if let Some(code) = code_of(&notification.summary, &notification.body) {
            buttons.append(&self.copy_button(code));
        }
        let places = places_of(links);
        for (link, place) in &places {
            let label = if places.len() == 1 {
                gettext("Open Link")
            } else {
                gettext_f("Open {place}", &[("place", place)])
            };
            let open = action_button(&label);
            open.set_tooltip_text(Some(link.as_str()));
            menu::glass_tooltips(&self.glass, open.upcast_ref());
            let (link, opened) = (link.clone(), Rc::clone(opened));
            open.connect_clicked(move |open| {
                apps::open_uri(open, &link);
                opened();
            });
            buttons.append(&open);
        }
        for (key, label) in &notification.actions {
            if key == "default" {
                continue;
            }
            let action = action_button(label);
            let id = notification.id;
            if key == INLINE_REPLY {
                if let Some((field, entry)) = reply {
                    let (weak, field, entry) = (Rc::downgrade(self), field.clone(), entry.clone());
                    action.connect_clicked(move |_| {
                        if let Some(notifications) = weak.upgrade() {
                            notifications.answer(id, &field, &entry, true);
                        }
                    });
                    buttons.append(&action);
                    continue;
                }
                // Typed only into a banner: elsewhere it brings the app up.
                if !notification.offers("default") {
                    continue;
                }
            }
            let key = if key == INLINE_REPLY { "default" } else { key };
            let (weak, key) = (Rc::downgrade(self), key.to_owned());
            action.connect_clicked(move |_| {
                if let Some(notifications) = weak.upgrade() {
                    notifications.invoke(id, &key);
                    (notifications.activated)();
                }
            });
            buttons.append(&action);
        }
        buttons.set_visible(buttons.first_child().is_some());
        buttons
    }

    fn reply_field(self: &Rc<Self>, notification: &Notification) -> (gtk::Box, gtk::Entry) {
        let field = gtk::Box::builder()
            .spacing(6)
            .margin_top(6)
            .visible(false)
            .build();
        let placeholder = if notification.reply_placeholder.is_empty() {
            gettext("Reply")
        } else {
            notification.reply_placeholder.clone()
        };
        let entry = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text(placeholder)
            .build();
        let send = gtk::Button::builder()
            .label(gettext("Send"))
            .css_classes(["action"])
            .build();
        field.append(&entry);
        field.append(&send);
        let id = notification.id;
        let reply = glib::clone!(
            #[weak(rename_to = notifications)]
            self,
            #[weak]
            entry,
            move || {
                let answer = entry.text();
                if !answer.trim().is_empty() {
                    notifications.emit(
                        INTERFACE,
                        "NotificationReplied",
                        Some(&(id, answer.as_str()).to_variant()),
                    );
                    notifications.close(id, Reason::Dismissed);
                }
            }
        );
        let replied = reply.clone();
        entry.connect_activate(move |_| replied());
        send.connect_clicked(move |_| reply());
        let escape = gtk::EventControllerKey::new();
        escape.connect_key_pressed(glib::clone!(
            #[weak(rename_to = notifications)]
            self,
            #[weak]
            field,
            #[weak]
            entry,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key != gdk::Key::Escape {
                    return glib::Propagation::Proceed;
                }
                notifications.answer(id, &field, &entry, false);
                glib::Propagation::Stop
            }
        ));
        entry.add_controller(escape);
        (field, entry)
    }

    fn answer(self: &Rc<Self>, id: u32, field: &gtk::Box, entry: &gtk::Entry, answering: bool) {
        field.set_visible(answering);
        let msec = {
            let mut banners = self.shown_banners.borrow_mut();
            let Some(shown) = banners.iter_mut().find(|shown| shown.id == id) else {
                return;
            };
            shown.replying = answering;
            shown.msec
        };
        if answering {
            if let Some(timeout) = self.timeouts.borrow_mut().remove(&id) {
                timeout.remove();
            }
            entry.grab_focus();
        } else if let Some(msec) = msec {
            self.time_out(id, msec);
        }
    }

    fn copy_button(self: &Rc<Self>, code: String) -> gtk::Button {
        let copy = action_button(&gettext_f("Copy {code}", &[("code", &code)]));
        let wayland = Rc::clone(&self.wayland);
        copy.connect_clicked(move |copy| {
            wayland.copy(&code);
            copy.set_label(&gettext("Copied"));
        });
        copy
    }

    fn card(self: &Rc<Self>, notification: &Notification, banner: bool) -> Shown {
        let card = gtk::Box::builder()
            .spacing(12)
            .css_classes(["notification"])
            .build();
        card.append(&icon_of(&notification.icon, notification.image.as_ref()));
        let (markup, links) = markup_of(&notification.body);
        let (text, when, body) = text_of(notification, &markup);
        let opened = self.opened(notification.id, banner);
        body.connect_activate_link(glib::clone!(
            #[strong]
            opened,
            move |body, uri| {
                if openable(uri) {
                    apps::open_uri(body, uri);
                    opened();
                }
                glib::Propagation::Stop
            }
        ));
        let reply =
            (banner && notification.offers(INLINE_REPLY)).then(|| self.reply_field(notification));
        text.append(&self.buttons(notification, &links, &opened, reply.as_ref()));
        if let Some((field, _)) = &reply {
            text.append(field);
        }
        card.append(&text);

        // A banner that goes leaves the notification in the list; one
        // dismissed from the list is gone.
        let dismiss = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .css_classes(["dismiss"])
            .valign(gtk::Align::Start)
            .tooltip_text(gettext("Dismiss"))
            .build();
        menu::glass_tooltips(&self.glass, dismiss.upcast_ref());
        let (weak, id) = (Rc::downgrade(self), notification.id);
        dismiss.connect_clicked(move |_| {
            if let Some(notifications) = weak.upgrade() {
                if banner {
                    notifications.drop_banner(id);
                } else {
                    notifications.close(id, Reason::Dismissed);
                }
            }
        });
        card.append(&dismiss);

        // A click on it does what it offers by default.
        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_released(move |_, _, _, _| {
            let Some(notifications) = weak.upgrade() else {
                return;
            };
            match notifications.find(id) {
                Some(notification) if notification.offers("default") => {
                    notifications.invoke(id, "default");
                    (notifications.activated)();
                }
                Some(_) => notifications.drop_banner(id),
                None => {}
            }
        });
        card.add_controller(click);
        Shown {
            id,
            card,
            when,
            msec: None,
            replies: reply.is_some(),
            replying: false,
        }
    }

    fn show_list(self: &Rc<Self>) {
        let notifications = self.notifications.borrow().clone();
        let mut wanted = Vec::new();
        for (app, group) in by_app(&notifications) {
            let expanded = self.expanded.borrow().contains(&app);
            let shown = if expanded { group.len() } else { 1 };
            for notification in &group[..shown] {
                wanted.push(Row::Notification(Box::new(notification.clone())));
            }
            if group.len() > 1 {
                let label = more_label(&app, group.len() - 1, expanded);
                wanted.push(Row::More(app, label));
            }
        }
        let (kept, gone): (Vec<Listed>, Vec<Listed>) = self
            .rows
            .take()
            .into_iter()
            .partition(|listed| wanted.iter().any(|row| listed.row.stays_for(row)));
        // Rows kept in the order they were need not move, which would take
        // those going along to the end.
        let kept_order: Vec<&Row> = kept.iter().map(|listed| &listed.row).collect();
        let wanted_order: Vec<&Row> = wanted
            .iter()
            .filter(|row| kept.iter().any(|listed| listed.row.stays_for(row)))
            .collect();
        let moving = kept_order
            .iter()
            .zip(&wanted_order)
            .any(|(kept, wanted)| !kept.stays_for(wanted));
        let mut kept = kept;
        let mut rows = Vec::new();
        let mut previous: Option<gtk::Widget> = None;
        for row in wanted {
            let listed = if let Some(at) = kept.iter().position(|listed| listed.row.stays_for(&row))
            {
                let listed = kept.remove(at);
                if moving {
                    self.list
                        .reorder_child_after(&listed.room, previous.as_ref());
                }
                if let (Row::More(_, label), Some(button)) = (
                    &row,
                    listed.slide.first_child().and_downcast::<gtk::Button>(),
                ) {
                    button.set_label(label);
                }
                Listed { row, ..listed }
            } else {
                let listed = self.arrive(row);
                self.list
                    .insert_child_after(&listed.room, previous.as_ref());
                listed.room.open_to(true, || ());
                listed
                    .slide
                    .show(true, Pose::default(), Spring::SWIFT, || ());
                listed
            };
            previous = Some(listed.room.clone().upcast());
            rows.push(listed);
        }
        self.expanded.borrow_mut().retain(|app| {
            notifications
                .iter()
                .any(|notification| &notification.app == app)
        });
        let any = !rows.is_empty();
        self.rows.replace(rows);
        if any {
            for listed in gone {
                let thrown = match &listed.row {
                    Row::Notification(shown) => !notifications
                        .iter()
                        .any(|notification| notification.id == shown.id),
                    Row::More(..) => false,
                };
                self.leave(listed, thrown);
            }
            self.reveal_section(true);
        } else {
            self.leave_all(gone);
        }
        self.emit(LOCK_SCREEN, "Changed", None);
    }

    fn reveal_section(self: &Rc<Self>, revealed: bool) {
        if revealed {
            for room in self.waiting.take() {
                self.close_up(&room);
            }
            self.section.open_to(true, || ());
            return;
        }
        let weak = Rc::downgrade(self);
        self.section.open_to(false, move || {
            if let Some(notifications) = weak.upgrade() {
                for room in notifications.waiting.take() {
                    notifications.list.remove(&room);
                }
            }
        });
    }

    fn arrive(self: &Rc<Self>, row: Row) -> Listed {
        let (content, when): (gtk::Widget, _) = match &row {
            Row::Notification(notification) => {
                let shown = self.card(notification, false);
                (shown.card.upcast(), Some(shown.when))
            }
            Row::More(app, label) => (self.expander(app, label).upcast(), None),
        };
        inset_when_shown(&self.glass, &content);
        let slide = Slide::new(&content);
        if let Row::Notification(notification) = &row {
            let id = notification.id;
            throw_by_drag(
                &slide,
                &slide,
                0.0,
                glib::clone!(
                    #[weak(rename_to = notifications)]
                    self,
                    move || notifications.close(id, Reason::Dismissed)
                ),
            );
        }
        // Above each, inside what closes up, so none is left between.
        slide.set_margin_top(ROW_SPACING);
        slide.set_opacity(0.0);
        let room = Reveal::new(gtk::Orientation::Vertical);
        room.set_child(&slide);
        Listed {
            row,
            room,
            slide,
            when,
        }
    }

    fn leave(self: &Rc<Self>, listed: Listed, thrown: bool) {
        let Listed { room, slide, .. } = listed;
        let aside = if thrown {
            f64::from(slide.width())
        } else {
            ROW_SHIFT
        };
        slide.show(false, Pose::moved(aside, 0.0), Spring::SWIFT, || ());
        self.close_up(&room);
    }

    fn leave_all(self: &Rc<Self>, gone: Vec<Listed>) {
        let mut last = Duration::ZERO;
        for (index, Listed { room, slide, .. }) in gone.into_iter().enumerate() {
            self.waiting.borrow_mut().push(room);
            last = stagger(index);
            let throw = move || {
                let aside = f64::from(slide.width());
                slide.show(false, Pose::moved(aside, 0.0), Spring::SWIFT, || ());
            };
            if last.is_zero() {
                throw();
            } else {
                glib::timeout_add_local_once(last, throw);
            }
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(last, move || {
            if let Some(notifications) = weak.upgrade()
                && notifications.rows.borrow().is_empty()
            {
                notifications.reveal_section(false);
            }
        });
    }

    fn close_up(self: &Rc<Self>, room: &Reveal) {
        room.open_to(
            false,
            glib::clone!(
                #[weak(rename_to = notifications)]
                self,
                #[weak]
                room,
                move || {
                    if room.parent().is_some() {
                        notifications.list.remove(&room);
                    }
                }
            ),
        );
    }

    fn expander(self: &Rc<Self>, app: &str, label: &str) -> gtk::Button {
        let button = gtk::Button::builder()
            .label(label)
            .halign(gtk::Align::Center)
            .css_classes(["more"])
            .build();
        cut_short(&button);
        let (weak, app) = (Rc::downgrade(self), app.to_owned());
        button.connect_clicked(move |_| {
            if let Some(notifications) = weak.upgrade() {
                {
                    let mut expanded = notifications.expanded.borrow_mut();
                    if !expanded.remove(&app) {
                        expanded.insert(app.clone());
                    }
                }
                notifications.show_list();
            }
        });
        button
    }

    /// Shows how long ago each came again.
    pub fn refresh_times(&self) {
        for listed in self.rows.borrow().iter() {
            if let (Row::Notification(shown), Some(when)) = (&listed.row, &listed.when) {
                when.set_text(&ago(shown.time));
            }
        }
    }

    fn show_banner(self: &Rc<Self>, notification: &Notification) {
        let mut shown = self.card(notification, true);
        // Inside what closes up, so no room is left between those staying.
        let [up, aside, down] = SHADOW_ROOM;
        shown.card.set_margin_top(up);
        shown.card.set_margin_start(aside);
        shown.card.set_margin_end(aside);
        shown.card.set_margin_bottom(down);
        let room = Reveal::new(gtk::Orientation::Vertical);
        room.set_child(&shown.card);
        let slide = Slide::new(&room);
        slide.add_css_class("banner");
        slide.set_opacity(0.0);
        let alone = self.banners.first_child().is_none();
        self.banners.prepend(&slide);
        self.glass
            .make(&shown.card, Corners::Radius(24), Tier::Card);
        // Shown first, for what moves to have frames to move on.
        self.show_banner_window();
        if alone {
            room.set_open(true);
        } else {
            room.open_to(true, || ());
        }
        let aside = f64::from(slide.measure(gtk::Orientation::Horizontal, -1).1) + BANNER_EDGE;
        slide.show(true, Pose::moved(aside, 0.0), Spring::SWIFT, || ());
        if !notification.critical {
            shown.msec = Some(
                u32::try_from(notification.timeout)
                    .ok()
                    .filter(|&msec| msec > 0)
                    .unwrap_or_else(|| motion::at_speed(BANNER_MSEC)),
            );
        }
        // On the card alone, not on the room around it.
        self.hold_while_pointed_at(&shown.card, notification.id);
        let id = notification.id;
        throw_by_drag(
            &slide,
            &shown.card,
            BANNER_EDGE,
            glib::clone!(
                #[weak(rename_to = notifications)]
                self,
                move || notifications.drop_banner(id)
            ),
        );
        let (id, msec) = (shown.id, shown.msec);
        self.shown_banners.borrow_mut().insert(0, shown);
        self.take_keyboard_for_replies();
        // The oldest give way, but for one being answered.
        loop {
            let oldest = {
                let banners = self.shown_banners.borrow();
                (banners.len() > MOST_BANNERS)
                    .then(|| banners.iter().rev().find(|shown| !shown.replying))
                    .flatten()
                    .map(|shown| shown.id)
            };
            let Some(oldest) = oldest else {
                break;
            };
            self.drop_banner(oldest);
        }
        if let Some(msec) = msec {
            self.time_out(id, msec);
        }
    }

    fn time_out(self: &Rc<Self>, id: u32, msec: u32) {
        let weak = Rc::downgrade(self);
        let timeout = glib::timeout_add_local_once(Duration::from_millis(msec.into()), move || {
            let Some(notifications) = weak.upgrade() else {
                return;
            };
            notifications.timeouts.borrow_mut().remove(&id);
            if notifications
                .find(id)
                .is_some_and(|notification| notification.transient)
            {
                notifications.close(id, Reason::Expired);
            } else {
                notifications.drop_banner(id);
            }
        });
        if let Some(before) = self.timeouts.borrow_mut().insert(id, timeout) {
            before.remove();
        }
    }

    fn hold_while_pointed_at(self: &Rc<Self>, banner: &impl IsA<gtk::Widget>, id: u32) {
        let motion = gtk::EventControllerMotion::new();
        let weak = Rc::downgrade(self);
        let pointed = banner.as_ref().downgrade();
        motion.connect_enter(move |_, _, _| {
            if let Some(notifications) = weak.upgrade()
                && pointed
                    .upgrade()
                    .is_some_and(|banner| crate::hover::pointer_over(&banner))
                && let Some(timeout) = notifications.timeouts.borrow_mut().remove(&id)
            {
                timeout.remove();
            }
        });
        let weak = Rc::downgrade(self);
        motion.connect_leave(move |_| {
            let Some(notifications) = weak.upgrade() else {
                return;
            };
            let msec = notifications
                .shown_banners
                .borrow()
                .iter()
                .find(|shown| shown.id == id && !shown.replying)
                .and_then(|shown| shown.msec);
            if let Some(msec) = msec {
                notifications.time_out(id, msec);
            }
        });
        banner.add_controller(motion);
    }

    fn drop_banner(self: &Rc<Self>, id: u32) {
        if let Some(timeout) = self.timeouts.borrow_mut().remove(&id) {
            timeout.remove();
        }
        let dropped: Vec<Shown> = {
            let mut banners = self.shown_banners.borrow_mut();
            let (dropped, kept) = banners.drain(..).partition(|shown| shown.id == id);
            *banners = kept;
            dropped
        };
        if !dropped.is_empty() {
            self.take_keyboard_for_replies();
        }
        for shown in dropped {
            let Some(room) = shown.card.parent().and_downcast::<Reveal>() else {
                continue;
            };
            let Some(slide) = room.parent().and_downcast::<Slide>() else {
                continue;
            };
            // The lowest leaves its room as it is, with none under it to
            // move up.
            if slide.next_sibling().is_some() {
                room.open_to(false, || ());
            }
            let (weak, card, gone) = (Rc::downgrade(self), shown.card, slide.downgrade());
            let aside = f64::from(slide.width()) + BANNER_EDGE;
            slide.show(false, Pose::moved(aside, 0.0), Spring::SWIFT, move || {
                let Some(notifications) = weak.upgrade() else {
                    return;
                };
                notifications.glass.unmake(&card);
                if let Some(slide) = gone.upgrade()
                    && slide.parent().is_some()
                {
                    notifications.banners.remove(&slide);
                }
                notifications.show_banner_window();
            });
        }
    }

    /// Keeps the banners out of sight while the list is, which they would
    /// cover.
    pub fn hide_banners(&self, hidden: bool) {
        self.banners_hidden.set(hidden);
        self.show_banner_window();
    }

    /// Has the banners take the keyboard when clicked while one can be
    /// answered in place, and never otherwise.
    fn take_keyboard_for_replies(&self) {
        let replies = self
            .shown_banners
            .borrow()
            .iter()
            .any(|shown| shown.replies);
        self.window.set_keyboard_mode(if replies {
            KeyboardMode::OnDemand
        } else {
            KeyboardMode::None
        });
    }

    fn show_banner_window(&self) {
        if !self.banners_hidden.get() && self.banners.first_child().is_some() {
            self.window.present();
        } else {
            self.window.set_visible(false);
        }
    }
}

fn throw_by_drag(
    slide: &Slide,
    handle: &impl IsA<gtk::Widget>,
    beyond: f64,
    thrown: impl Fn() + 'static,
) {
    let drag = gtk::GestureDrag::new();
    let aside = move |slide: &Slide| Pose::moved(f64::from(slide.width()) + beyond, 0.0);
    let away = move |slide: &Slide, x: f64| (x / aside(slide).x).clamp(0.0, 1.0);
    let held = Rc::new(Cell::new(false));
    let holding = Rc::clone(&held);
    let handle: gtk::Widget = handle.clone().upcast();
    drag.connect_drag_begin(glib::clone!(
        #[weak]
        slide,
        move |drag, x, y| {
            holding.set(false);
            let on = slide
                .compute_point(&handle, &gtk::graphene::Point::new(x as f32, y as f32))
                .is_some_and(|at| handle.contains(f64::from(at.x()), f64::from(at.y())));
            if !on {
                drag.set_state(gtk::EventSequenceState::Denied);
            }
        }
    ));
    let holding = Rc::clone(&held);
    drag.connect_drag_update(glib::clone!(
        #[weak]
        slide,
        move |drag, x, _| {
            if !holding.get() {
                if x < f64::from(slide.settings().gtk_dnd_drag_threshold()) {
                    return;
                }
                // Not a click on it, then.
                drag.set_state(gtk::EventSequenceState::Claimed);
                holding.set(true);
            }
            slide.set_away(aside(&slide), away(&slide, x));
        }
    ));
    drag.connect_drag_end(glib::clone!(
        #[weak]
        slide,
        move |_, x, _| {
            if !held.replace(false) {
                return;
            }
            if away(&slide, x) > THROWN {
                thrown();
            } else {
                slide.show(true, aside(&slide), Spring::SWIFT, || ());
            }
        }
    ));
    slide.add_controller(drag);
}

fn text_of(notification: &Notification, markup: &str) -> (gtk::Box, gtk::Label, gtk::Label) {
    let text = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(2)
        .hexpand(true)
        .build();
    let top = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let app = gtk::Label::builder()
        .label(&notification.app)
        .css_classes(["app"])
        .xalign(0.0)
        .hexpand(true)
        .build();
    super::parts::shorten(&app);
    top.append(&app);
    let when = gtk::Label::builder()
        .label(ago(notification.time))
        .css_classes(["when"])
        .build();
    top.append(&when);
    text.append(&top);
    let summary = gtk::Label::builder()
        .label(&notification.summary)
        .css_classes(["summary"])
        .lines(2)
        .build();
    let body = gtk::Label::builder()
        .lines(3)
        .visible(!notification.body.is_empty())
        .build();
    body.set_markup(markup);
    for label in [&summary, &body] {
        label.set_xalign(0.0);
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        super::parts::shorten(label);
        text.append(label);
    }
    (text, when, body)
}

fn action_button(label: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .label(label)
        .css_classes(["action"])
        .build();
    cut_short(&button);
    button
}

fn cut_short(button: &gtk::Button) {
    if let Some(label) = button.child().and_downcast::<gtk::Label>() {
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    }
}

fn inset_when_shown(glass: &Rc<Glass>, widget: &impl IsA<gtk::Widget>) {
    let glass = Rc::clone(glass);
    widget.connect_map(move |widget| {
        let widget = widget.upcast_ref::<gtk::Widget>();
        if !widget.has_css_class("notification") {
            glass.make(widget, Corners::Pill, Tier::Inset);
            return;
        }
        glass.make(widget, Corners::Radius(24), Tier::Inset);
        let mut within = vec![widget.clone()];
        while let Some(part) = within.pop() {
            if part.has_css_class("action") {
                glass.make(&part, Corners::Pill, Tier::Inset);
            }
            within.extend(std::iter::successors(
                part.first_child(),
                gtk::Widget::next_sibling,
            ));
        }
    });
}

fn fill_section(section: &Reveal) -> (gtk::Box, gtk::Button) {
    let heading = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    heading.append(
        &gtk::Label::builder()
            .label(gettext("Notifications"))
            .css_classes(["notifications-heading"])
            .xalign(0.0)
            .hexpand(true)
            .build(),
    );
    let clear = gtk::Button::builder()
        .label(gettext("Clear All"))
        .css_classes(["clear-all"])
        .build();
    heading.append(&clear);
    // Under the part of the card before, inside what closes up.
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(12)
        .build();
    content.append(&heading);
    section.set_child(&content);
    let list = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .css_classes(["notification-rows"])
        .build();
    content.append(
        &gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(LIST_HEIGHT)
            // A notification cut off at the end is as round as the rest.
            .css_classes(["notification-list"])
            .overflow(gtk::Overflow::Hidden)
            .child(&list)
            .build(),
    );
    (list, clear)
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

fn stagger(index: usize) -> Duration {
    let rows = u32::try_from(index.min(MOST_STAGGERED)).unwrap_or(0);
    Duration::from_millis(motion::at_speed(STAGGER_MSEC * rows).into())
}

fn more_label(app: &str, more: usize, expanded: bool) -> String {
    if expanded {
        gettext("Show Less")
    } else {
        ngettext_f(
            "{count} More from {app}",
            "{count} More from {app}",
            u32::try_from(more).unwrap_or(u32::MAX),
            &[("count", &more.to_string()), ("app", app)],
        )
    }
}

impl Drop for Notifications {
    fn drop(&mut self) {
        for (_, timeout) in self.timeouts.take() {
            timeout.remove();
        }
        if let Some(connection) = self.connection.take() {
            for registration in self.registrations.take() {
                let _ = connection.unregister_object(registration);
            }
        }
        if let Some(owner) = self.owner.take() {
            gio::bus_unown_name(owner);
        }
        self.window.destroy();
    }
}

fn markup_of(text: &str) -> (String, Vec<String>) {
    if gtk::pango::parse_markup(&unlinked(text), '\0').is_ok() {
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
            match gtk::pango::parse_markup(href, '\0')
                .ok()
                .map(|(_, target, _)| target.to_string())
                .filter(|target| openable(target))
            {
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
    let body = gtk::pango::parse_markup(&unlinked(body), '\0')
        .map_or_else(|_| body.to_owned(), |(_, text, _)| text.to_string());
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
        match gtk::pango::parse_markup(address, '\0') {
            Ok((_, target, _)) if openable(&target) => {
                for part in ["<a href=\"", address, "\">", address, "</a>"] {
                    out.push_str(part);
                }
                links.push(target.to_string());
            }
            _ => out.push_str(address),
        }
        rest = after;
    }
    out.push_str(rest);
}

fn texture_of(image: &glib::Variant) -> Option<gdk::Texture> {
    let (width, height, stride, alpha, bits, channels, pixels): (
        i32,
        i32,
        i32,
        bool,
        i32,
        i32,
        Vec<u8>,
    ) = image.get()?;
    let rows = usize::try_from(stride).ok()? * usize::try_from(height).ok()?;
    if bits != 8 || channels != if alpha { 4 } else { 3 } || width <= 0 || pixels.len() < rows {
        return None;
    }
    Some(
        gdk::MemoryTexture::new(
            width,
            height,
            if alpha {
                gdk::MemoryFormat::R8g8b8a8
            } else {
                gdk::MemoryFormat::R8g8b8
            },
            &glib::Bytes::from_owned(pixels),
            usize::try_from(stride).ok()?,
        )
        .upcast(),
    )
}

fn ago(time: i64) -> String {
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

fn icon_of(icon: &str, image: Option<&gdk::Texture>) -> gtk::Image {
    let widget = if let Some(image) = image {
        gtk::Image::from_paintable(Some(image))
    } else if icon.starts_with("file://") || icon.starts_with('/') {
        let file = if icon.starts_with('/') {
            gio::File::for_path(icon)
        } else {
            gio::File::for_uri(icon)
        };
        gtk::Image::from_gicon(&gio::FileIcon::new(&file))
    } else {
        gtk::Image::from_icon_name(if icon.is_empty() {
            "dialog-information-symbolic"
        } else {
            icon
        })
    };
    widget.set_pixel_size(ICON_SIZE);
    widget.set_valign(gtk::Align::Start);
    widget
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(id: u32, app: &str) -> Notification {
        Notification {
            id,
            app: app.to_owned(),
            settings: String::new(),
            summary: String::new(),
            body: String::new(),
            icon: String::new(),
            image: None,
            png: None,
            actions: Vec::new(),
            critical: false,
            transient: false,
            resident: false,
            timeout: -1,
            reply_placeholder: String::new(),
            time: 0,
        }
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

    #[test]
    fn notifications_shown_again_restyle_nothing() {
        use crate::probe::{in_session_with, show};
        in_session_with(&[("org/meridian/appearance", "glass", "true")], || {
            let glass = Glass::shared();
            let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
            let rows: Vec<gtk::Box> = (0..2)
                .map(|_| {
                    let row = gtk::Box::builder()
                        .css_classes(["notification"])
                        .height_request(40)
                        .build();
                    inset_when_shown(&glass, &row);
                    list.append(&row);
                    row
                })
                .collect();
            let _window = show(&list);
            let restyled = Rc::new(Cell::new(0));
            let counted = Rc::clone(&restyled);
            rows[0].connect_notify_local(Some("css-classes"), move |_, _| {
                counted.set(counted.get() + 1);
            });
            for row in &rows {
                row.unmap();
                row.map();
            }
            assert_eq!(restyled.get(), 0, "the first row was restyled");
        });
    }
}
