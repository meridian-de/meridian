//! The tray: the icons apps show in the bar through `StatusNotifierItem`,
//! served the `org.kde.StatusNotifierWatcher` they register with. An icon's
//! menu, com.canonical.dbusmenu, shows as the bar's other menus do, and
//! puts the icon behind the chevron or brings it back; icons their app says
//! are passive stay behind it too. Over a whole Mobile display the icons
//! are at the bottom of the Control Center, those behind the chevron coming
//! beside it, and a menu is one of its pages. An icon is kept behind the
//! chevron by its app, found from the process that owns it, as some apps
//! give their icon another id each time they run.

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
};

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, MENU_PADDING, Sender, Side, View, icon, menu_card, row, style::Style,
};
use serde_json::{Value, json};

use super::{
    Bars, Message, Spot,
    applets::{ICON, MENU_GAP, bar_button},
};
use crate::{
    apps::Face,
    motion::{has_key, settings_if_installed},
    program::{Picked, described_menu},
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const DBUSMENU: &str = "com.canonical.dbusmenu";
const HIDDEN: &str = "hidden-tray-items";
const INTROSPECTION: &str = r#"<node>
  <interface name="org.kde.StatusNotifierWatcher">
    <method name="RegisterStatusNotifierItem">
      <arg name="service" type="s" direction="in"/>
    </method>
    <method name="RegisterStatusNotifierHost">
      <arg name="service" type="s" direction="in"/>
    </method>
    <property name="RegisteredStatusNotifierItems" type="as" access="read"/>
    <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
    <property name="ProtocolVersion" type="i" access="read"/>
    <signal name="StatusNotifierItemRegistered"><arg type="s"/></signal>
    <signal name="StatusNotifierItemUnregistered"><arg type="s"/></signal>
    <signal name="StatusNotifierHostRegistered"/>
    <signal name="StatusNotifierHostUnregistered"/>
  </interface>
</node>"#;
const TIMEOUT_MSEC: i32 = 2000;
const MENU_WIDTH: f32 = 260.0;
const CHEVRON_ITEM: &str = "chevron";
/// How large icons are looked for: large enough for a display at twice the
/// scale.
const LOOKED_UP: u32 = 32;
const LARGEST_PIXMAP: i32 = 512;
const MOST_MENU_ITEMS: usize = 500;
const SIDES: f32 = 6.0;
const BEHIND_SPACING: f32 = 2.0;
const BEHIND_BUTTON: f32 = 24.0;

type Pixmap = (i32, i32, Vec<u8>);

#[derive(Debug, Clone)]
pub(super) enum Event {
    Served(gio::DBusConnection),
    Registered(String, String),
    Read(String, Option<String>, Described),
    Changed(String),
    Gone(String),
    Pressed(Spot, String, u32),
    Scrolled(String, i32),
    Chevron(Spot),
    MenuRead(Spot, String, Vec<Value>),
    Menu(Picked),
    MenuClosed,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Described {
    id: String,
    passive: bool,
    menu: Option<String>,
    is_menu: bool,
    icon: Icon,
    tooltip: String,
}

#[derive(Debug, Clone, Default)]
enum Icon {
    #[default]
    None,
    Named(String),
    File(PathBuf),
    Pixels(u32, u32, Vec<u8>),
}

#[derive(Clone)]
enum Owner {
    Unasked,
    Found(String),
    Unknown,
}

struct Item {
    service: String,
    path: String,
    app: Owner,
    described: Described,
    face: Option<Face>,
    _subscriptions: Vec<gio::SignalSubscription>,
}

impl Item {
    fn key(&self) -> String {
        key(&self.service, &self.path)
    }

    fn kept_as(&self) -> String {
        match &self.app {
            Owner::Found(app) => app.clone(),
            Owner::Unasked | Owner::Unknown => self.described.id.clone(),
        }
    }
}

fn key(service: &str, path: &str) -> String {
    format!("{service}{path}")
}

struct OpenMenu {
    key: String,
    items: Vec<Value>,
    shown: Vec<usize>,
}

pub(super) struct Tray {
    settings: Option<gio::Settings>,
    owner: Option<gio::OwnerId>,
    connection: Option<gio::DBusConnection>,
    registration: Rc<RefCell<Option<(gio::DBusConnection, gio::RegistrationId)>>>,
    registered: Rc<RefCell<Vec<String>>>,
    items: Vec<Item>,
    behind_shown: bool,
    menu: Option<OpenMenu>,
}

impl Tray {
    /// Takes the watcher's name, unless another tray has it. The watcher is
    /// served before the name is asked for: apps already running register
    /// the moment the name is had again, as when the shell starts again.
    pub fn new(sender: &Sender<Message>) -> Self {
        let registered: Rc<RefCell<Vec<String>>> = Rc::default();
        let registration: Rc<RefCell<Option<_>>> = Rc::default();
        let (told, read, served) = (
            sender.clone(),
            Rc::clone(&registered),
            Rc::clone(&registration),
        );
        let owner = gio::bus_own_name(
            gio::BusType::Session,
            WATCHER,
            gio::BusNameOwnerFlags::NONE,
            move |connection, _| {
                if let Some(registration) = serve(&connection, &told, &read) {
                    *served.borrow_mut() = Some((connection.clone(), registration));
                    told.send(Message::Tray(Event::Served(connection)));
                }
            },
            |_, _| {},
            |_, name| {
                tracing::warn!("another tray has {name}; no tray icons are shown");
            },
        );
        Self {
            settings: settings_if_installed(meridian_applets::PANEL_SCHEMA)
                .filter(|settings| has_key(settings, HIDDEN)),
            owner: Some(owner),
            connection: None,
            registration,
            registered,
            items: Vec::new(),
            behind_shown: false,
            menu: None,
        }
    }

    /// Lets go of what shows of it.
    pub fn closed(&mut self) {
        self.behind_shown = false;
        self.menu = None;
    }

    fn item(&self, key: &str) -> Option<&Item> {
        self.items.iter().find(|item| item.key() == key)
    }

    pub(super) fn behind_shown(&self) -> bool {
        self.behind_shown
    }

    pub(super) fn faces(&self, size: f32, behind: bool) -> Vec<(String, View<Message>, String)> {
        self.items
            .iter()
            .filter(|item| self.behind(item) == behind)
            .filter_map(|item| {
                let face = item.face.as_ref()?.view(size);
                Some((item.key(), face, item.described.tooltip.clone()))
            })
            .collect()
    }

    pub(super) fn open_menu(&self) -> Option<(String, &[Value], &[usize])> {
        let menu = self.menu.as_ref()?;
        let item = self.item(&menu.key)?;
        let title = [&item.described.tooltip, &item.kept_as()]
            .into_iter()
            .find(|title| !title.is_empty())
            .cloned()
            .unwrap_or_default();
        Some((title, &menu.items, &menu.shown))
    }

    fn behind(&self, item: &Item) -> bool {
        if item.described.passive {
            return true;
        }
        let (app, id) = (item.kept_as(), &item.described.id);
        self.settings.as_ref().is_some_and(|settings| {
            settings
                .strv(HIDDEN)
                .iter()
                .any(|kept| kept.as_str() == app || kept.as_str() == id)
        })
    }

    fn emit(&self, signal: &str, key: &str) {
        if let Some(connection) = &self.connection
            && let Err(error) = connection.emit_signal(
                None,
                WATCHER_PATH,
                WATCHER,
                signal,
                Some(&(key,).to_variant()),
            )
        {
            tracing::warn!("{signal} was not sent: {error}");
        }
    }

    fn call(&self, item: &Item, method: &str, parameters: &impl ToVariant) {
        if let Some(connection) = &self.connection {
            connection.call(
                Some(&item.service),
                &item.path,
                ITEM,
                method,
                Some(&parameters.to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                TIMEOUT_MSEC,
                gio::Cancellable::NONE,
                |_| {},
            );
        }
    }

    fn chevron_item(&self, item: &Item) -> Option<Value> {
        if self.settings.is_none() || item.described.passive || item.kept_as().is_empty() {
            return None;
        }
        let label = if self.behind(item) {
            gettext("Show")
        } else {
            gettext("Hide")
        };
        Some(json!({"id": CHEVRON_ITEM, "label": label}))
    }

    fn keep_behind(&self, item: &Item, behind: bool) {
        let Some(settings) = &self.settings else {
            return;
        };
        let (app, id) = (item.kept_as(), item.described.id.clone());
        let mut kept: Vec<String> = settings
            .strv(HIDDEN)
            .iter()
            .map(ToString::to_string)
            .filter(|kept| *kept != app && *kept != id)
            .collect();
        if behind {
            kept.push(app);
        }
        let kept: Vec<&str> = kept.iter().map(String::as_str).collect();
        if let Err(error) = settings.set_strv(HIDDEN, kept.as_slice()) {
            tracing::warn!("cannot keep the tray icon: {error}");
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Some((connection, registration)) = self.registration.borrow_mut().take() {
            let _ = connection.unregister_object(registration);
        }
        if let Some(owner) = self.owner.take() {
            gio::bus_unown_name(owner);
        }
    }
}

impl Bars {
    pub(super) fn tray_heard(&mut self, event: Event) {
        match event {
            Event::Served(connection) => self.tray.connection = Some(connection),
            Event::Registered(sender, registered) => self.register(&sender, &registered),
            Event::Read(key, app, described) => self.described(&key, app, described),
            Event::Changed(key) => self.read_icon(&key),
            Event::Gone(key) => self.icon_gone(&key),
            Event::Pressed(spot, key, button) => self.icon_pressed(spot, &key, button),
            Event::Scrolled(key, delta) => {
                if let Some(item) = self.tray.item(&key) {
                    self.tray.call(item, "Scroll", &(delta, "vertical"));
                }
            }
            // Over a whole display, the icons behind it show beside it.
            Event::Chevron(spot)
                if self.whole_on().is_some() && self.open.as_ref() == Some(&spot) =>
            {
                self.tray.behind_shown = !self.tray.behind_shown;
            }
            Event::Chevron(spot) => {
                if self.open.as_ref() == Some(&spot) && self.tray.behind_shown {
                    self.menu_closed();
                } else {
                    self.open(spot);
                    self.tray.behind_shown = true;
                }
            }
            Event::MenuRead(spot, key, items) => self.show_icon_menu(spot, key, items),
            Event::Menu(Picked::Submenu(shown)) => {
                if let Some(menu) = &mut self.tray.menu {
                    menu.shown = shown;
                }
            }
            Event::Menu(Picked::Chose(id, _)) => self.icon_menu_chose(&id),
            // The items read from an icon's menu carry no URI.
            Event::Menu(Picked::Open(_)) => {}
            // Behind the chevron, its card stays.
            Event::MenuClosed if self.tray.behind_shown => self.tray.menu = None,
            Event::MenuClosed => self.menu_closed(),
        }
    }

    fn register(&mut self, sender: &str, registered: &str) {
        let (service, path) = if registered.starts_with('/') {
            (sender.to_owned(), registered.to_owned())
        } else {
            (registered.to_owned(), ITEM_PATH.to_owned())
        };
        let key = key(&service, &path);
        let Some(connection) = self.tray.connection.clone() else {
            return;
        };
        if self.tray.item(&key).is_some() {
            return;
        }
        let (told, gone) = (self.sender.clone(), key.clone());
        let left = connection.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(&service),
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let Some((_, _, owner)) = signal.parameters.get::<(String, String, String)>()
                    && owner.is_empty()
                {
                    told.send(Message::Tray(Event::Gone(gone.clone())));
                }
            },
        );
        let (told, changed) = (self.sender.clone(), key.clone());
        let news = connection.subscribe_to_signal(
            Some(&service),
            Some(ITEM),
            None,
            Some(&path),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if signal.signal_name.starts_with("New") {
                    told.send(Message::Tray(Event::Changed(changed.clone())));
                }
            },
        );
        self.tray.items.push(Item {
            service,
            path,
            app: Owner::Unasked,
            described: Described::default(),
            face: None,
            _subscriptions: vec![left, news],
        });
        self.tray.registered.borrow_mut().push(key.clone());
        self.tray.emit("StatusNotifierItemRegistered", &key);
        self.read_icon(&key);
    }

    fn read_icon(&self, key: &str) {
        let (Some(connection), Some(item)) = (self.tray.connection.clone(), self.tray.item(key))
        else {
            return;
        };
        let (service, path, known) = (item.service.clone(), item.path.clone(), item.app.clone());
        let theme = self
            .interface
            .as_ref()
            .filter(|interface| has_key(interface, "icon-theme"))
            .map_or_else(
                || "Adwaita".to_owned(),
                |interface| interface.string("icon-theme").into(),
            );
        let (told, key) = (self.sender.clone(), key.to_owned());
        glib::spawn_future_local(async move {
            let app = match known {
                Owner::Found(app) => Some(app),
                Owner::Unknown => None,
                Owner::Unasked => app_owning(&connection, &service).await,
            };
            let reply = connection
                .call_future(
                    Some(&service),
                    &path,
                    "org.freedesktop.DBus.Properties",
                    "GetAll",
                    Some(&(ITEM,).to_variant()),
                    glib::VariantTy::new("(a{sv})").ok(),
                    gio::DBusCallFlags::NONE,
                    TIMEOUT_MSEC,
                )
                .await;
            match reply.map(|reply| reply.get::<(glib::VariantDict,)>()) {
                Ok(Some((properties,))) => {
                    let described = describe(&properties, theme).await;
                    told.send(Message::Tray(Event::Read(key, app, described)));
                }
                // Gone before the tray heard it go.
                Err(error) if error.matches(gio::DBusError::ServiceUnknown) => {
                    told.send(Message::Tray(Event::Gone(key)));
                }
                Ok(None) | Err(_) => {}
            }
        });
    }

    fn described(&mut self, key: &str, app: Option<String>, described: Described) {
        let face = match &described.icon {
            Icon::None => None,
            Icon::Named(name) => Some(Face::Named(name.clone())),
            Icon::File(file) => Some(Face::Picture(file.clone())),
            Icon::Pixels(width, height, pixels) => self
                .shell
                .display
                .image_from_pixels(*width, *height, width * 4, pixels)
                .map(Face::Image),
        };
        let Some(item) = self.tray.items.iter_mut().find(|item| item.key() == key) else {
            return;
        };
        item.app = app.map_or(Owner::Unknown, Owner::Found);
        item.described = described;
        item.face = face;
    }

    fn icon_gone(&mut self, key: &str) {
        let Some(at) = self.tray.items.iter().position(|item| item.key() == key) else {
            return;
        };
        self.tray.items.remove(at);
        self.tray.registered.borrow_mut().retain(|kept| kept != key);
        self.tray.emit("StatusNotifierItemUnregistered", key);
        let whole = self.whole_on().is_some();
        if self.tray.menu.as_ref().is_some_and(|menu| menu.key == key) {
            self.tray.menu = None;
            if whole {
                self.close_tray_page();
            } else if !self.tray.behind_shown {
                self.menu_closed();
            }
        }
        if self.tray.behind_shown && !self.tray.items.iter().any(|item| self.tray.behind(item)) {
            if whole {
                self.tray.behind_shown = false;
            } else {
                self.menu_closed();
            }
        }
    }

    fn icon_pressed(&self, spot: Spot, key: &str, button: u32) {
        let Some(item) = self.tray.item(key) else {
            return;
        };
        match button {
            1 if !item.described.is_menu => self.activate(spot, item),
            2 => {
                self.hand_token(item);
                self.tray.call(item, "SecondaryActivate", &(0i32, 0i32));
            }
            _ => self.read_icon_menu(spot, key),
        }
    }

    fn hand_token(&self, item: &Item) {
        if let Some(token) = self.shell.display.activation_token(None) {
            self.tray.call(item, "ProvideXdgActivationToken", &(token,));
        }
    }

    fn activate(&self, spot: Spot, item: &Item) {
        let Some(connection) = &self.tray.connection else {
            return;
        };
        let (told, key, has_menu) = (
            self.sender.clone(),
            item.key(),
            item.described.menu.is_some(),
        );
        self.hand_token(item);
        connection.call(
            Some(&item.service),
            &item.path,
            ITEM,
            "Activate",
            Some(&(0i32, 0i32).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            TIMEOUT_MSEC,
            gio::Cancellable::NONE,
            move |reply| {
                if reply.is_err() && has_menu {
                    told.send(Message::Tray(Event::Pressed(spot, key, 3)));
                }
            },
        );
    }

    fn read_icon_menu(&self, spot: Spot, key: &str) {
        let (Some(connection), Some(item)) = (self.tray.connection.clone(), self.tray.item(key))
        else {
            return;
        };
        let (service, menu) = (item.service.clone(), item.described.menu.clone());
        let (told, key) = (self.sender.clone(), key.to_owned());
        glib::spawn_future_local(async move {
            let items = match menu {
                Some(path) => menu_items(&connection, &service, &path).await,
                None => Vec::new(),
            };
            told.send(Message::Tray(Event::MenuRead(spot, key, items)));
        });
    }

    fn show_icon_menu(&mut self, spot: Spot, key: String, mut items: Vec<Value>) {
        let Some(item) = self.tray.item(&key) else {
            return;
        };
        // Over a whole display, the menu is a page of the Control Center; an
        // icon with none does what a tap on it does.
        let whole = self.whole_on().is_some() && self.open.as_ref() == Some(&spot);
        if whole && items.is_empty() {
            self.activate(spot, item);
            self.menu_closed();
            return;
        }
        let behind = self.tray.behind(item);
        items.extend(self.tray.chevron_item(item));
        if whole {
            self.tray.menu = Some(OpenMenu {
                key,
                items,
                shown: Vec::new(),
            });
            self.open_tray_page();
            return;
        }
        if items.is_empty() {
            return;
        }
        let in_card = behind && self.tray.behind_shown && self.open.as_ref() == Some(&spot);
        if !in_card {
            self.open(spot);
        }
        self.tray.menu = Some(OpenMenu {
            key,
            items,
            shown: Vec::new(),
        });
    }

    fn icon_menu_chose(&mut self, id: &str) {
        let Some(menu) = self.tray.menu.as_ref() else {
            return;
        };
        let Some(item) = self.tray.item(&menu.key) else {
            return;
        };
        if id == CHEVRON_ITEM {
            self.tray.keep_behind(item, !self.tray.behind(item));
            // Over a whole display, back to the card, where it went.
            if self.whole_on().is_some() {
                self.tray.menu = None;
                self.close_tray_page();
                return;
            }
        } else if let (Ok(id), Some(path), Some(connection)) = (
            id.parse::<i32>(),
            item.described.menu.as_deref(),
            &self.tray.connection,
        ) {
            self.hand_token(item);
            connection.call(
                Some(&item.service),
                path,
                DBUSMENU,
                "Event",
                Some(&glib::Variant::tuple_from_iter([
                    id.to_variant(),
                    "clicked".to_variant(),
                    glib::Variant::from_variant(&0i32.to_variant()),
                    0u32.to_variant(),
                ])),
                None,
                gio::DBusCallFlags::NONE,
                TIMEOUT_MSEC,
                gio::Cancellable::NONE,
                |_| {},
            );
        }
        self.menu_closed();
    }

    pub(super) fn tray_view(
        &self,
        style: &Style,
        on_glass: bool,
        spot: &Spot,
    ) -> Option<View<Message>> {
        let tray = &self.tray;
        let (behind, shown): (Vec<&Item>, Vec<&Item>) = tray
            .items
            .iter()
            .filter(|item| item.face.is_some())
            .partition(|item| tray.behind(item));
        if behind.is_empty() && shown.is_empty() {
            return None;
        }
        let open = self.open.as_ref() == Some(spot);
        let mut buttons = Vec::new();
        if !behind.is_empty() {
            let showing = open && tray.behind_shown;
            let mut chevron = bar_button(
                style,
                on_glass,
                icon("pan-down-symbolic", ICON).align(Align::Center, Align::Center),
                SIDES,
                showing,
                self.button_height(&spot.output),
            )
            .on_press(Message::Tray(Event::Chevron(spot.clone())))
            .opens_menu()
            .tooltip(gettext("More Icons"));
            if showing {
                let icons = behind
                    .iter()
                    .map(|item| self.icon_button(style, true, spot, item, true));
                chevron = chevron
                    .popover(
                        Side::Bottom,
                        menu_card(style, row(icons).spacing(BEHIND_SPACING)),
                    )
                    .popover_offset(0.0, self.menu_gap(spot))
                    .on_popover_dismissed(Message::MenuClosed);
            }
            buttons.push(chevron.key(CHEVRON_ITEM));
        }
        buttons.extend(
            shown
                .iter()
                .map(|item| self.icon_button(style, on_glass, spot, item, false)),
        );
        Some(row(buttons))
    }

    fn icon_button(
        &self,
        style: &Style,
        on_glass: bool,
        spot: &Spot,
        item: &Item,
        behind: bool,
    ) -> View<Message> {
        let key = item.key();
        let menu = self
            .tray
            .menu
            .as_ref()
            .filter(|menu| menu.key == key && self.open.as_ref() == Some(spot));
        let face = item
            .face
            .as_ref()
            .map_or_else(meridian_toolkit::empty, |face| face.view(ICON))
            .align(Align::Center, Align::Center);
        let pressed = |button| Message::Tray(Event::Pressed(spot.clone(), key.clone(), button));
        let secondary = pressed(3);
        let scrolled = key.clone();
        let tall = if behind {
            BEHIND_BUTTON
        } else {
            self.button_height(&spot.output)
        };
        let mut button = bar_button(style, on_glass, face, SIDES, menu.is_some(), tall)
            .on_press(pressed(1))
            .on_middle_press(pressed(2))
            .on_finger_held(pressed(3))
            .on_secondary_press(move |_, _| secondary.clone())
            .on_wheel(move |_, dy| {
                // A notch is 120, as the wheel counts.
                #[expect(clippy::cast_possible_truncation, reason = "notches of a wheel")]
                let delta = (-dy * 120.0).round() as i32;
                Message::Tray(Event::Scrolled(scrolled.clone(), delta))
            })
            .opens_menu()
            .key(key);
        if !item.described.tooltip.is_empty() {
            button = button.tooltip(item.described.tooltip.clone());
        }
        let Some(menu) = menu else {
            return button;
        };
        let card = described_menu(
            style,
            &menu.items,
            &menu.shown,
            Some(MENU_WIDTH),
            &|picked| Message::Tray(Event::Menu(picked)),
        );
        let below = if behind || self.is_left_out(spot) {
            MENU_PADDING + MENU_GAP
        } else {
            MENU_GAP
        };
        button
            .popover(Side::Bottom, card)
            .popover_offset(0.0, below)
            .on_popover_dismissed(Message::Tray(Event::MenuClosed))
    }
}

fn serve(
    connection: &gio::DBusConnection,
    sender: &Sender<Message>,
    registered: &Rc<RefCell<Vec<String>>>,
) -> Option<gio::RegistrationId> {
    let interface = gio::DBusNodeInfo::for_xml(INTROSPECTION)
        .ok()
        .and_then(|node| node.lookup_interface(WATCHER))
        .expect("the watcher interface");
    let (told, registered) = (sender.clone(), Rc::clone(registered));
    connection
        .register_object(WATCHER_PATH, &interface)
        .method_call(
            move |_, sender, _, _, method, parameters, invocation| match method {
                "RegisterStatusNotifierItem" => {
                    if let (Some((registered,)), Some(sender)) =
                        (parameters.get::<(String,)>(), sender)
                    {
                        told.send(Message::Tray(Event::Registered(
                            sender.to_owned(),
                            registered,
                        )));
                    }
                    invocation.return_value(None);
                }
                "RegisterStatusNotifierHost" => invocation.return_value(None),
                _ => {
                    invocation
                        .return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method);
                }
            },
        )
        .property(move |_, _, _, _, name| match name {
            "RegisteredStatusNotifierItems" => registered.borrow().to_variant(),
            "IsStatusNotifierHostRegistered" => true.to_variant(),
            _ => 0i32.to_variant(),
        })
        .build()
        .inspect_err(|error| tracing::warn!("the tray cannot be served: {error}"))
        .ok()
}

async fn app_owning(connection: &gio::DBusConnection, service: &str) -> Option<String> {
    let owner = connection
        .call_future(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            Some(&(service,).to_variant()),
            glib::VariantTy::new("(u)").ok(),
            gio::DBusCallFlags::NONE,
            TIMEOUT_MSEC,
        )
        .await;
    let (pid,) = owner.ok()?.get::<(u32,)>()?;
    gio::spawn_blocking(move || crate::apps::app_of(pid))
        .await
        .ok()
        .flatten()
}

async fn describe(properties: &glib::VariantDict, theme: String) -> Described {
    let text = |name: &str| {
        properties
            .lookup::<String>(name)
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    let status = text("Status");
    let attention = status == "NeedsAttention";
    let name = Some(text("AttentionIconName"))
        .filter(|name| attention && !name.is_empty())
        .unwrap_or_else(|| text("IconName"));
    let pixmaps = |name: &str| {
        properties
            .lookup::<Vec<Pixmap>>(name)
            .ok()
            .flatten()
            .unwrap_or_default()
    };
    let pixmaps = Some(pixmaps("AttentionIconPixmap"))
        .filter(|pixmaps| attention && !pixmaps.is_empty())
        .unwrap_or_else(|| pixmaps("IconPixmap"));
    let folder = text("IconThemePath");
    let icon = gio::spawn_blocking(move || icon_of(&name, &folder, &theme, &pixmaps))
        .await
        .unwrap_or_default();
    let tooltip = properties
        .lookup::<(String, Vec<Pixmap>, String, String)>("ToolTip")
        .ok()
        .flatten()
        .map(|(_, _, title, _)| title)
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| text("Title"));
    Described {
        id: text("Id"),
        passive: status == "Passive",
        menu: properties
            .lookup::<glib::variant::ObjectPath>("Menu")
            .ok()
            .flatten()
            .map(|path| path.to_string())
            .filter(|path| path != "/"),
        is_menu: properties
            .lookup::<bool>("ItemIsMenu")
            .ok()
            .flatten()
            .unwrap_or(false),
        icon,
        tooltip,
    }
}

fn icon_of(name: &str, folder: &str, theme: &str, pixmaps: &[Pixmap]) -> Icon {
    let size = LOOKED_UP;
    if name.starts_with('/') {
        return Icon::File(PathBuf::from(name));
    }
    if !name.is_empty() {
        if meridian_icons::IconTheme::load(theme)
            .find(name, size, 1)
            .is_some()
        {
            return Icon::Named(name.to_owned());
        }
        if let Some(file) = Some(folder)
            .filter(|folder| !folder.is_empty())
            .and_then(|folder| meridian_icons::in_folder(Path::new(folder), name, size, 1))
        {
            return Icon::File(file);
        }
    }
    pixels_of(pixmaps, size).unwrap_or_else(|| {
        if name.is_empty() {
            Icon::None
        } else {
            Icon::Named(name.to_owned())
        }
    })
}

fn pixels_of(pixmaps: &[Pixmap], size: u32) -> Option<Icon> {
    let size = i32::try_from(size).ok()?;
    let (width, height, pixels) = pixmaps
        .iter()
        .filter(|(width, height, pixels)| {
            (1..=LARGEST_PIXMAP).contains(width)
                && (1..=LARGEST_PIXMAP).contains(height)
                && usize::try_from(width * height * 4).is_ok_and(|needed| pixels.len() >= needed)
        })
        .min_by_key(|(width, _, _)| {
            if *width >= size {
                *width - size
            } else {
                // Scaling up blurs more than scaling down.
                (size - *width) * 4
            }
        })?;
    let count = usize::try_from(width * height).ok()?;
    let premultiplied = pixels
        .chunks_exact(4)
        .take(count)
        .flat_map(|argb| {
            let [alpha, red, green, blue] = [argb[0], argb[1], argb[2], argb[3]];
            let times = |channel: u8| {
                u8::try_from(u16::from(channel) * u16::from(alpha) / 255).unwrap_or(u8::MAX)
            };
            [times(blue), times(green), times(red), alpha]
        })
        .collect();
    Some(Icon::Pixels(
        width.unsigned_abs(),
        height.unsigned_abs(),
        premultiplied,
    ))
}

async fn menu_items(connection: &gio::DBusConnection, service: &str, path: &str) -> Vec<Value> {
    let ask = |method: &str, parameters: glib::Variant, reply: Option<&str>| {
        connection.call_future(
            Some(service),
            path,
            DBUSMENU,
            method,
            Some(&parameters),
            reply.and_then(|reply| glib::VariantTy::new(reply).ok()),
            gio::DBusCallFlags::NONE,
            TIMEOUT_MSEC,
        )
    };
    let _ = ask("AboutToShow", (0i32,).to_variant(), None).await;
    let layout = ask(
        "GetLayout",
        (0i32, -1i32, Vec::<String>::new()).to_variant(),
        Some("(u(ia{sv}av))"),
    )
    .await;
    layout
        .ok()
        .and_then(|layout| layout.get::<(u32, (i32, glib::VariantDict, Vec<glib::Variant>))>())
        .map(|(_, (_, _, children))| described_items(&children))
        .unwrap_or_default()
}

fn described_items(children: &[glib::Variant]) -> Vec<Value> {
    let mut items = Vec::new();
    for child in children.iter().take(MOST_MENU_ITEMS) {
        let child = if child.type_() == glib::VariantTy::VARIANT {
            child.as_variant().unwrap_or_else(|| child.clone())
        } else {
            child.clone()
        };
        let Some((id, properties, grandchildren)) =
            child.get::<(i32, glib::VariantDict, Vec<glib::Variant>)>()
        else {
            continue;
        };
        let flag = |name: &str, fallback: bool| {
            properties
                .lookup::<bool>(name)
                .ok()
                .flatten()
                .unwrap_or(fallback)
        };
        let text = |name: &str| {
            properties
                .lookup::<String>(name)
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        if !flag("visible", true) {
            continue;
        }
        if text("type") == "separator" {
            items.push(json!({"separator": true}));
            continue;
        }
        let label = without_mnemonics(&text("label"));
        let mut item = if text("children-display") == "submenu" || !grandchildren.is_empty() {
            json!({"label": label, "submenu": described_items(&grandchildren)})
        } else {
            json!({"id": id.to_string(), "label": label})
        };
        if !text("toggle-type").is_empty() {
            item["checked"] =
                json!(properties.lookup::<i32>("toggle-state").ok().flatten() == Some(1));
        }
        if !flag("enabled", true) {
            item["enabled"] = json!(false);
        }
        items.push(item);
    }
    items
}

fn without_mnemonics(label: &str) -> String {
    let mut plain = String::with_capacity(label.len());
    let mut characters = label.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '_' {
            if characters.peek() == Some(&'_') {
                characters.next();
                plain.push('_');
            }
            continue;
        }
        plain.push(character);
    }
    plain
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use glib::prelude::*;

    use super::{
        Icon, LARGEST_PIXMAP, MOST_MENU_ITEMS, described_items, pixels_of, without_mnemonics,
    };

    #[test]
    fn a_picture_too_large_to_hand_over_is_passed_over() {
        let small = (16, 16, vec![0xff; 16 * 16 * 4]);
        for (width, height) in [
            (70_000, 70_000),
            ((1 << 30) + 1, 1),
            (LARGEST_PIXMAP + 1, 1),
        ] {
            assert!(
                pixels_of(&[(width, height, vec![0xff; 4])], 32).is_none(),
                "{width}x{height}"
            );
            assert!(matches!(
                pixels_of(&[(width, height, vec![0xff; 4]), small.clone()], 32),
                Some(Icon::Pixels(16, 16, _))
            ));
        }
    }

    #[test]
    fn a_menu_shows_no_more_than_its_most_items() {
        let item = |id: i32| {
            glib::Variant::from_variant(
                &(
                    id,
                    HashMap::from([("label".to_owned(), "Item".to_variant())]),
                    Vec::<glib::Variant>::new(),
                )
                    .to_variant(),
            )
        };
        let children: Vec<glib::Variant> = (0..).take(MOST_MENU_ITEMS + 100).map(item).collect();
        assert_eq!(described_items(&children).len(), MOST_MENU_ITEMS);
    }

    #[test]
    fn a_label_shows_without_its_access_keys() {
        assert_eq!(without_mnemonics("_Quit"), "Quit");
        assert_eq!(without_mnemonics("Save __as_ file"), "Save _as file");
    }
}
