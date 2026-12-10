//! The tray: the icons apps show in the bar through `StatusNotifierItem`,
//! served the `org.kde.StatusNotifierWatcher` they register with. An icon's
//! menu, com.canonical.dbusmenu, shows as the bar's other menus do, and
//! puts the icon behind the chevron or brings it back; icons their app says
//! are passive stay behind it too. An icon is kept behind the chevron by
//! its app, found from the process that owns it, as some apps give their
//! icon another id each time they run.

use meridian_locale::tr;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use futures_util::StreamExt;
use meridian_config::groups;
use meridian_loop::bus::{self, Outbox, Properties, Return, get};
use meridian_toolkit::{
    Align, MENU_PADDING, Sender, Side, Task, View, Widget, WidgetAccess, WidgetInput, WidgetLayout,
    icon, menu_card, row,
};
use serde::Serialize;
use serde_json::{Value, json};
use zbus::{
    Connection, MessageStream,
    zvariant::{self, DynamicType, OwnedObjectPath, OwnedValue},
};

use super::{
    Bars, Message, Spot,
    applets::{ICON, MENU_GAP, bar_button},
};
use crate::{
    apps::Face,
    config,
    notifications::cut,
    program::{Picked, described_menu},
};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const DBUSMENU: &str = "com.canonical.dbusmenu";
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
const TIMEOUT: Duration = Duration::from_secs(2);
/// The widest an icon's menu gets before long labels are cut short.
const MENU_WIDTH: f32 = 260.0;
const CHEVRON_ITEM: &str = "chevron";
/// How large icons are looked for: large enough for a display at twice the
/// scale.
const LOOKED_UP: u32 = 32;
const LARGEST_PIXMAP: i32 = 512;
const MAX_MENU_ITEMS: usize = 500;
/// How many levels of submenus an app's menu may nest before deeper items
/// are left out.
const MAX_MENU_DEPTH: usize = 8;
/// The largest dbusmenu `GetLayout` reply body deserialized; a real menu is a
/// few kilobytes, whereas deeply nested variants expand far past wire size.
const MAX_MENU_BYTES: usize = 1024 * 1024;
const MAX_ITEMS: usize = 64;
/// Caps tray icons per D-Bus sender so one app cannot occupy every slot in the
/// tray.
const MAX_ITEMS_PER_SENDER: usize = 8;
/// The most of a tooltip or a label shown, past which it is cut: a label
/// is shaped whole before it is laid out.
const MAX_TEXT_BYTES: usize = 1024;
const SIDES: f32 = 6.0;
const BEHIND_SPACING: f32 = 2.0;
const BEHIND_BUTTON: f32 = 24.0;

type Pixmap = (i32, i32, Vec<u8>);

#[derive(Debug, Clone)]
pub(super) enum Event {
    Registered(String, String),
    Read(String, Caller, Described),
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Icon {
    #[default]
    None,
    Named(String),
    File(PathBuf),
    Pixels(u32, u32, Vec<u8>),
}

#[derive(Debug, Clone)]
pub(super) struct Caller {
    app: Option<String>,
    allow_host_paths: bool,
}

#[derive(Clone)]
enum Owner {
    Unasked,
    Asked(Caller),
}

struct Item {
    sender: String,
    service: String,
    path: String,
    app: Owner,
    described: Described,
    face: Option<Face>,
    _following: Task,
}

impl Item {
    fn key(&self) -> String {
        key(&self.service, &self.path)
    }

    fn kept_as(&self) -> String {
        match &self.app {
            Owner::Asked(Caller { app: Some(app), .. }) => app.clone(),
            Owner::Unasked | Owner::Asked(Caller { app: None, .. }) => self.described.id.clone(),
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
    served: Rc<RefCell<Option<(Connection, Outbox)>>>,
    _serving: meridian_loop::Task,
    registered: Rc<RefCell<Vec<(String, String)>>>,
    items: Vec<Item>,
    behind_shown: bool,
    menu: Option<OpenMenu>,
}

impl Tray {
    /// Takes the watcher's name, unless another tray has it. The watcher is
    /// served before the name is asked for: apps already running register
    /// the moment the name is had again, as when the shell starts again.
    pub fn new(sender: &Sender<Message>) -> Self {
        let registered: Rc<RefCell<Vec<(String, String)>>> = Rc::default();
        let served: Rc<RefCell<Option<_>>> = Rc::default();
        let (told, read, kept) = (sender.clone(), Rc::clone(&registered), Rc::clone(&served));
        let serving = meridian_loop::Task::start(async move {
            if let Err(error) = serve(&told, &read, &kept).await {
                tracing::warn!("the tray cannot be served: {error}");
            }
        });
        Self {
            served,
            _serving: serving,
            registered,
            items: Vec::new(),
            behind_shown: false,
            menu: None,
        }
    }

    fn connection(&self) -> Option<Connection> {
        self.served
            .borrow()
            .as_ref()
            .map(|(connection, _)| connection.clone())
    }

    /// Lets go of what shows of it.
    pub fn closed(&mut self) {
        self.behind_shown = false;
        self.menu = None;
    }

    fn item(&self, key: &str) -> Option<&Item> {
        self.items.iter().find(|item| item.key() == key)
    }

    fn behind(item: &Item) -> bool {
        if item.described.passive {
            return true;
        }
        let (app, id) = (item.kept_as(), &item.described.id);
        config::get::<groups::Panel>()
            .hidden_tray_items
            .iter()
            .any(|kept| kept.as_str() == app || kept == id)
    }

    fn emit(&self, signal: &str, key: &str) {
        if let Some((_, outbox)) = &*self.served.borrow() {
            outbox.signal(WATCHER_PATH, WATCHER, signal, &(key,));
        }
    }

    fn call(&self, item: &Item, method: &str, body: impl Serialize + DynamicType + 'static) {
        if let Some(connection) = self.connection() {
            let (service, path, method) =
                (item.service.clone(), item.path.clone(), method.to_owned());
            meridian_loop::spawn(async move {
                let _ = connection
                    .call_method(
                        Some(service.as_str()),
                        path.as_str(),
                        Some(ITEM),
                        method.as_str(),
                        &body,
                    )
                    .await;
            });
        }
    }

    fn chevron_item(item: &Item) -> Option<Value> {
        if item.described.passive || item.kept_as().is_empty() {
            return None;
        }
        let label = if Self::behind(item) {
            tr!("show")
        } else {
            tr!("hide")
        };
        Some(json!({"id": CHEVRON_ITEM, "label": label}))
    }

    fn keep_behind(item: &Item, behind: bool) {
        let (app, id) = (item.kept_as(), item.described.id.clone());
        config::change::<groups::Panel>(move |panel| {
            panel
                .hidden_tray_items
                .retain(|kept| *kept != app && *kept != id);
            if behind {
                panel.hidden_tray_items.push(app);
            }
        });
    }
}

impl Bars {
    pub(super) fn tray_heard(&mut self, event: Event) {
        match event {
            Event::Registered(sender, registered) => self.register(&sender, &registered),
            Event::Read(key, caller, described) => self.described(&key, caller, described),
            Event::Changed(key) => self.read_icon(&key),
            Event::Gone(key) => self.icon_gone(&key),
            Event::Pressed(spot, key, button) => self.icon_pressed(spot, &key, button),
            Event::Scrolled(key, delta) => {
                if let Some(item) = self.tray.item(&key) {
                    self.tray.call(item, "Scroll", (delta, "vertical"));
                }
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
        let Some(connection) = self.tray.connection() else {
            return;
        };
        if self.tray.item(&key).is_some() {
            return;
        }
        // Registrations answered before the first of them is taken.
        if self.tray.items.len() >= MAX_ITEMS {
            tracing::debug!("{key} is not shown: the tray holds {MAX_ITEMS} icons");
            return;
        }
        if self
            .tray
            .items
            .iter()
            .filter(|item| item.sender == sender)
            .count()
            >= MAX_ITEMS_PER_SENDER
        {
            tracing::debug!(
                "{key} is not shown: {sender} holds {MAX_ITEMS_PER_SENDER} icons already"
            );
            return;
        }
        let told = self.sender.clone();
        let (followed, gone) = ((service.clone(), path.clone()), key.clone());
        let following = self.sender.spawn(async move {
            follow_item(&connection, followed, &told, &gone).await;
            Message::Tray(Event::Gone(gone))
        });
        self.tray.items.push(Item {
            sender: sender.to_owned(),
            service,
            path,
            app: Owner::Unasked,
            described: Described::default(),
            face: None,
            _following: following,
        });
        self.tray
            .registered
            .borrow_mut()
            .push((key.clone(), sender.to_owned()));
        self.tray.emit("StatusNotifierItemRegistered", &key);
        self.read_icon(&key);
    }

    fn read_icon(&self, key: &str) {
        let (Some(connection), Some(item)) = (self.tray.connection(), self.tray.item(key)) else {
            return;
        };
        let (service, path, known) = (item.service.clone(), item.path.clone(), item.app.clone());
        let theme = config::get::<groups::Themes>().icons;
        let (told, key) = (self.sender.clone(), key.to_owned());
        meridian_loop::spawn(async move {
            let caller = match known {
                Owner::Asked(caller) if service.starts_with(':') => caller,
                _ => caller_of(&connection, &service).await,
            };
            let reply = connection
                .call_method(
                    Some(service.as_str()),
                    path.as_str(),
                    Some(bus::PROPERTIES),
                    "GetAll",
                    &(ITEM,),
                )
                .await
                .and_then(|reply| reply.body().deserialize::<(Properties,)>());
            match reply {
                Ok((properties,)) => {
                    let described = describe(&properties, theme, caller.allow_host_paths).await;
                    told.send(Message::Tray(Event::Read(key, caller, described)));
                }
                // Gone before the tray heard it go.
                Err(zbus::Error::MethodError(name, _, _))
                    if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown" =>
                {
                    told.send(Message::Tray(Event::Gone(key)));
                }
                Err(_) => {}
            }
        });
    }

    fn described(&mut self, key: &str, caller: Caller, described: Described) {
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
        item.app = Owner::Asked(caller);
        item.described = described;
        item.face = face;
    }

    fn icon_gone(&mut self, key: &str) {
        let Some(at) = self.tray.items.iter().position(|item| item.key() == key) else {
            return;
        };
        self.tray.items.remove(at);
        self.tray
            .registered
            .borrow_mut()
            .retain(|(kept, _)| kept != key);
        self.tray.emit("StatusNotifierItemUnregistered", key);
        if self.tray.menu.as_ref().is_some_and(|menu| menu.key == key) {
            self.tray.menu = None;
            if !self.tray.behind_shown {
                self.menu_closed();
            }
        }
        if self.tray.behind_shown && !self.tray.items.iter().any(Tray::behind) {
            self.menu_closed();
        }
    }

    fn icon_pressed(&self, spot: Spot, key: &str, button: u32) {
        let Some(item) = self.tray.item(key) else {
            return;
        };
        match button {
            1 if !item.described.is_menu => self.activate(spot, item),
            2 => self.secondary_activate(item),
            _ => self.read_icon_menu(spot, key),
        }
    }

    fn secondary_activate(&self, item: &Item) {
        let Some(connection) = self.tray.connection() else {
            return;
        };
        let (service, path) = (item.service.clone(), item.path.clone());
        let token = self.shell.display.activation_token(None);
        meridian_loop::spawn(async move {
            send_token(&connection, &service, &path, token).await;
            let _ = connection
                .call_method(
                    Some(service.as_str()),
                    path.as_str(),
                    Some(ITEM),
                    "SecondaryActivate",
                    &(0i32, 0i32),
                )
                .await;
        });
    }

    fn activate(&self, spot: Spot, item: &Item) {
        let Some(connection) = self.tray.connection() else {
            return;
        };
        let (told, key, has_menu) = (
            self.sender.clone(),
            item.key(),
            item.described.menu.is_some(),
        );
        let (service, path) = (item.service.clone(), item.path.clone());
        let token = self.shell.display.activation_token(None);
        meridian_loop::spawn(async move {
            send_token(&connection, &service, &path, token).await;
            let reply = connection
                .call_method(
                    Some(service.as_str()),
                    path.as_str(),
                    Some(ITEM),
                    "Activate",
                    &(0i32, 0i32),
                )
                .await;
            if reply.is_err() && has_menu {
                told.send(Message::Tray(Event::Pressed(spot, key, 3)));
            }
        });
    }

    fn read_icon_menu(&self, spot: Spot, key: &str) {
        let (Some(connection), Some(item)) = (self.tray.connection(), self.tray.item(key)) else {
            return;
        };
        let (service, menu) = (item.service.clone(), item.described.menu.clone());
        let (told, key) = (self.sender.clone(), key.to_owned());
        meridian_loop::spawn(async move {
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
        let behind = Tray::behind(item);
        items.extend(Tray::chevron_item(item));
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
            Tray::keep_behind(item, !Tray::behind(item));
        } else if let (Ok(id), Some(menu_path), Some(connection)) = (
            id.parse::<i32>(),
            item.described.menu.clone(),
            self.tray.connection(),
        ) {
            let (service, item_path) = (item.service.clone(), item.path.clone());
            let token = self.shell.display.activation_token(None);
            meridian_loop::spawn(async move {
                send_token(&connection, &service, &item_path, token).await;
                let clicked = (id, "clicked", zvariant::Value::from(0i32), 0u32);
                let _ = connection
                    .call_method(
                        Some(service.as_str()),
                        menu_path.as_str(),
                        Some(DBUSMENU),
                        "Event",
                        &clicked,
                    )
                    .await;
            });
        }
        self.menu_closed();
    }

    pub(super) fn tray_view(&self, on_glass: bool, spot: &Spot) -> Option<View<Message>> {
        let tray = &self.tray;
        let (behind, shown): (Vec<&Item>, Vec<&Item>) = tray
            .items
            .iter()
            .filter(|item| item.face.is_some())
            .partition(|item| Tray::behind(item));
        if behind.is_empty() && shown.is_empty() {
            return None;
        }
        let open = self.open.as_ref() == Some(spot);
        let mut buttons = Vec::new();
        if !behind.is_empty() {
            let showing = open && tray.behind_shown;
            let mut chevron = bar_button(
                on_glass,
                icon("pan-down-symbolic", ICON)
                    .align(Align::Center, Align::Center)
                    .into(),
                SIDES,
                showing,
                Self::button_height(),
            )
            .on_press(Message::Tray(Event::Chevron(spot.clone())))
            .opens_menu()
            .tooltip(tr!("more-icons"));
            if showing {
                let icons = behind
                    .iter()
                    .map(|item| self.icon_button(true, spot, item, true));
                chevron = chevron
                    .popover(Side::Bottom, menu_card(row(icons).spacing(BEHIND_SPACING)))
                    .popover_offset(0.0, self.menu_gap(spot))
                    .on_popover_dismissed(Message::MenuClosed);
            }
            buttons.push(chevron.key(CHEVRON_ITEM));
        }
        buttons.extend(
            shown
                .iter()
                .map(|item| self.icon_button(on_glass, spot, item, false)),
        );
        Some(row(buttons).into())
    }

    fn icon_button(&self, on_glass: bool, spot: &Spot, item: &Item, behind: bool) -> View<Message> {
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
            Self::button_height()
        };
        let mut button = bar_button(on_glass, face, SIDES, menu.is_some(), tall)
            .on_press(pressed(1))
            .on_middle_press(pressed(2))
            .on_touch_long_press(pressed(3))
            .on_secondary_press(move |_, _| secondary.clone())
            .on_wheel(move |_, dy| {
                // A notch is 120, as the wheel counts.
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
        let card = described_menu(&menu.items, &menu.shown, Some(MENU_WIDTH), &|picked| {
            Message::Tray(Event::Menu(picked))
        });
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

/// Hands an icon's app the activation token before the click or menu event
/// that triggered it, so the app sees the token before handling the event.
async fn send_token(connection: &Connection, service: &str, path: &str, token: Option<String>) {
    if let Some(token) = token {
        let _ = connection
            .call_method(
                Some(service),
                path,
                Some(ITEM),
                "ProvideXdgActivationToken",
                &(token,),
            )
            .await;
    }
}

async fn serve(
    sender: &Sender<Message>,
    registered: &Rc<RefCell<Vec<(String, String)>>>,
    served: &Rc<RefCell<Option<(Connection, Outbox)>>>,
) -> zbus::Result<()> {
    let connection = zbus::connection::Builder::session()?
        .method_timeout(TIMEOUT)
        .build()
        .await?;
    // Read from now on, so that no app registering once the name is taken
    // is missed.
    let mut calls = MessageStream::from(&connection);
    // Ends once the tray lets go of the outbox.
    let (outbox, sending) = Outbox::sending(&connection);
    meridian_loop::spawn(sending);
    served.replace(Some((connection.clone(), outbox.clone())));
    // Asked of the bus itself: the connection's own asking expects an
    // object server, and the calls here are read without one.
    #[expect(
        clippy::default_trait_access,
        reason = "zbus does not export the type of no flags"
    )]
    let reply = zbus::fdo::DBusProxy::new(&connection)
        .await?
        .request_name(
            zbus::names::WellKnownName::try_from(WATCHER)?,
            // Queued while another tray has it, as it may leave.
            Default::default(),
        )
        .await?;
    if reply == zbus::fdo::RequestNameReply::InQueue {
        tracing::warn!("another tray has {WATCHER}; no tray icons are shown");
    }
    while let Some(call) = calls.next().await {
        let Ok(call) = call else {
            continue;
        };
        if call.message_type() == zbus::message::Type::MethodCall {
            let answer = watcher_answer(&call, sender, &registered.borrow());
            outbox.reply(&call, answer);
        }
    }
    Ok(())
}

fn watcher_answer(
    call: &zbus::Message,
    sender: &Sender<Message>,
    registered: &[(String, String)],
) -> Result<Return, bus::Refusal> {
    let header = call.header();
    let member = header.member().map_or("", |member| member.as_str());
    let interface = header.interface().map_or("", |name| name.as_str());
    let at_watcher = header
        .path()
        .is_some_and(|path| path.as_str() == WATCHER_PATH);
    if at_watcher && interface == bus::PROPERTIES {
        let property = |name: &str| match name {
            "RegisteredStatusNotifierItems" => {
                let keys: Vec<String> = registered.iter().map(|(key, _)| key.clone()).collect();
                Some(zvariant::Value::from(keys))
            }
            "IsStatusNotifierHostRegistered" => Some(zvariant::Value::from(true)),
            "ProtocolVersion" => Some(zvariant::Value::from(0i32)),
            _ => None,
        };
        return match member {
            "Get" => {
                let (_, name) = bus::args::<(String, String)>(call)?;
                property(&name)
                    .map(|value| Return::with((value,)))
                    .ok_or((bus::error::UNKNOWN_PROPERTY, format!("no property {name}")))
            }
            "GetAll" => Ok(Return::with((std::collections::HashMap::from(
                [
                    "RegisteredStatusNotifierItems",
                    "IsStatusNotifierHostRegistered",
                    "ProtocolVersion",
                ]
                .map(|name| (name, property(name).expect("a property of the watcher"))),
            ),))),
            _ => Err((
                bus::error::ACCESS_DENIED,
                "the watcher's properties are read only".to_owned(),
            )),
        };
    }
    if let Some(answer) = bus::standard(call, WATCHER_PATH, INTROSPECTION) {
        return answer;
    }
    match member {
        "RegisterStatusNotifierItem" => {
            let (item,) = bus::args::<(String,)>(call)?;
            let caller = header.sender().map_or("", |caller| caller.as_str());
            if let Some(refused) = refusal(registered, caller, &item) {
                return Err(refused);
            }
            if !caller.is_empty() {
                sender.send(Message::Tray(Event::Registered(caller.to_owned(), item)));
            }
            Ok(Return::empty())
        }
        "RegisterStatusNotifierHost" => Ok(Return::empty()),
        member => Err((bus::error::UNKNOWN_METHOD, format!("no method {member}"))),
    }
}

fn refusal(registered: &[(String, String)], caller: &str, item: &str) -> Option<bus::Refusal> {
    let key = if item.starts_with('/') {
        key(caller, item)
    } else {
        key(item, ITEM_PATH)
    };
    if registered.iter().any(|(existing, _)| existing == &key) {
        return None;
    }
    if registered.len() >= MAX_ITEMS {
        return Some((
            bus::error::FAILED,
            format!("the tray holds {MAX_ITEMS} icons already"),
        ));
    }
    if !caller.is_empty()
        && registered
            .iter()
            .filter(|(_, owner)| owner == caller)
            .count()
            >= MAX_ITEMS_PER_SENDER
    {
        return Some((
            bus::error::LIMITS_EXCEEDED,
            format!("one sender may register at most {MAX_ITEMS_PER_SENDER} tray icons"),
        ));
    }
    None
}

async fn follow_item(
    connection: &Connection,
    (service, path): (String, String),
    sender: &Sender<Message>,
    key: &str,
) {
    enum ItemEvent {
        Owner(Option<String>),
        Said(zbus::Message),
    }
    // The app can say as much as it likes while who owns its name is asked;
    // the icon is read again if it said anything then.
    let mut missed = false;
    let followed = async {
        let mut said = Box::pin(
            bus::signals_of(connection, &service)
                .await?
                .map(ItemEvent::Said),
        );
        let owners = bus::draining(bus::owners(connection, &service), &mut said, |_| {
            missed = true;
        });
        let owners = owners.await?.map(ItemEvent::Owner);
        zbus::Result::Ok(futures_util::stream::select(owners, said))
    };
    let Ok(told) = followed.await else {
        return;
    };
    if missed {
        sender.send(Message::Tray(Event::Changed(key.to_owned())));
    }
    let mut told = std::pin::pin!(told);
    while let Some(told) = told.next().await {
        match told {
            ItemEvent::Owner(None) => return,
            ItemEvent::Owner(Some(_)) => {}
            ItemEvent::Said(signal) => {
                let header = signal.header();
                let news = header.path().is_some_and(|said| said.as_str() == path)
                    && header
                        .interface()
                        .is_some_and(|interface| interface.as_str() == ITEM)
                    && header
                        .member()
                        .is_some_and(|member| member.as_str().starts_with("New"));
                if news {
                    sender.send(Message::Tray(Event::Changed(key.to_owned())));
                }
            }
        }
    }
}

async fn caller_of(connection: &Connection, service: &str) -> Caller {
    let denied = Caller {
        app: None,
        allow_host_paths: false,
    };
    let Ok(name) = zbus::names::BusName::try_from(service) else {
        return denied;
    };
    let Ok(proxy) = zbus::fdo::DBusProxy::new(connection).await else {
        return denied;
    };
    let Ok(pid) = proxy.get_connection_unix_process_id(name).await else {
        return denied;
    };
    meridian_loop::off_thread(move || Caller {
        app: crate::apps::app_of(pid),
        allow_host_paths: !meridian_desktop::access::sandboxed(pid),
    })
    .await
    .unwrap_or(denied)
}

fn tooltip_of(properties: &Properties) -> String {
    let tooltip = get::<(String, Vec<Pixmap>, String, String)>(properties, "ToolTip")
        .map(|(_, _, title, _)| title)
        .filter(|title| !title.is_empty())
        .or_else(|| get::<String>(properties, "Title"))
        .unwrap_or_default();
    cut(tooltip, MAX_TEXT_BYTES)
}

async fn describe(properties: &Properties, theme: String, allow_host_paths: bool) -> Described {
    let text = |name: &str| get::<String>(properties, name).unwrap_or_default();
    let status = text("Status");
    let attention = status == "NeedsAttention";
    let name = Some(text("AttentionIconName"))
        .filter(|name| attention && !name.is_empty())
        .unwrap_or_else(|| text("IconName"));
    let pixmaps = |name: &str| get::<Vec<Pixmap>>(properties, name).unwrap_or_default();
    let pixmaps = Some(pixmaps("AttentionIconPixmap"))
        .filter(|pixmaps| attention && !pixmaps.is_empty())
        .unwrap_or_else(|| pixmaps("IconPixmap"));
    let folder = text("IconThemePath");
    let icon = meridian_loop::off_thread(move || {
        icon_of(&name, &folder, &theme, &pixmaps, allow_host_paths)
    })
    .await
    .unwrap_or_default();
    let tooltip = tooltip_of(properties);
    Described {
        id: text("Id"),
        passive: status == "Passive",
        menu: get::<OwnedObjectPath>(properties, "Menu")
            .map(|path| path.to_string())
            .filter(|path| path != "/"),
        is_menu: get::<bool>(properties, "ItemIsMenu").unwrap_or(false),
        icon,
        tooltip,
    }
}

fn icon_of(
    name: &str,
    folder: &str,
    theme: &str,
    pixmaps: &[Pixmap],
    allow_host_paths: bool,
) -> Icon {
    let size = LOOKED_UP;
    if name.starts_with('/') {
        if allow_host_paths {
            return Icon::File(PathBuf::from(name));
        }
        tracing::debug!("dropped tray icon path from sandboxed sender: {name}");
        return pixels_of(pixmaps, size).unwrap_or(Icon::None);
    }
    let themed_name = if allow_host_paths || crate::sounds::is_valid_name(name) {
        name
    } else {
        if !name.is_empty() {
            tracing::debug!("dropped invalid tray icon name from sandboxed sender: {name}");
        }
        ""
    };
    if !themed_name.is_empty() {
        if meridian_icons::IconTheme::cached(theme)
            .find(themed_name, size, 1)
            .is_some()
        {
            return Icon::Named(themed_name.to_owned());
        }
        if allow_host_paths
            && !folder.is_empty()
            && let Some(file) = meridian_icons::in_folder(Path::new(folder), themed_name, size, 1)
        {
            return Icon::File(file);
        }
    }
    pixels_of(pixmaps, size).unwrap_or_else(|| {
        if themed_name.is_empty() {
            Icon::None
        } else {
            Icon::Named(themed_name.to_owned())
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
        .as_chunks::<4>()
        .0
        .iter()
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

async fn menu_items(connection: &Connection, service: &str, path: &str) -> Vec<Value> {
    let _ = connection
        .call_method(Some(service), path, Some(DBUSMENU), "AboutToShow", &(0i32,))
        .await;
    let layout = (0i32, -1i32, Vec::<&str>::new());
    let Ok(reply) = connection
        .call_method(Some(service), path, Some(DBUSMENU), "GetLayout", &layout)
        .await
    else {
        return Vec::new();
    };
    let body = reply.body();
    if body.len() > MAX_MENU_BYTES {
        tracing::debug!(
            "tray menu from {service} is {} bytes, past the {MAX_MENU_BYTES}-byte limit",
            body.len()
        );
        return Vec::new();
    }
    body.deserialize::<(u32, (i32, Properties, Vec<OwnedValue>))>()
        .map(|(_, (_, _, children))| described_items(&children))
        .unwrap_or_default()
}

fn menu_item(child: &OwnedValue) -> Option<(i32, Properties, Vec<OwnedValue>)> {
    let child = child.try_clone().ok()?;
    let child = match zvariant::Value::from(child) {
        zvariant::Value::Value(inner) => OwnedValue::try_from(*inner).ok()?,
        value => OwnedValue::try_from(value).ok()?,
    };
    child.try_into().ok()
}

fn described_items(children: &[OwnedValue]) -> Vec<Value> {
    let mut remaining = MAX_MENU_ITEMS;
    described_items_within(children, &mut remaining, 0)
}

fn described_items_within(
    children: &[OwnedValue],
    remaining: &mut usize,
    depth: usize,
) -> Vec<Value> {
    if depth >= MAX_MENU_DEPTH || *remaining == 0 {
        return Vec::new();
    }
    let mut items = Vec::new();
    for child in children {
        if *remaining == 0 {
            break;
        }
        let Some((id, properties, grandchildren)) = menu_item(child) else {
            continue;
        };
        let flag = |name: &str, fallback: bool| get::<bool>(&properties, name).unwrap_or(fallback);
        let text = |name: &str| get::<String>(&properties, name).unwrap_or_default();
        if !flag("visible", true) {
            continue;
        }
        *remaining -= 1;
        if text("type") == "separator" {
            items.push(json!({"separator": true}));
            continue;
        }
        let label = without_mnemonics(&cut(text("label"), MAX_TEXT_BYTES));
        let mut item = if text("children-display") == "submenu" || !grandchildren.is_empty() {
            let submenu = described_items_within(&grandchildren, remaining, depth + 1);
            json!({"label": label, "submenu": submenu})
        } else {
            json!({"id": id.to_string(), "label": label})
        };
        if !text("toggle-type").is_empty() {
            item["checked"] = json!(get::<i32>(&properties, "toggle-state") == Some(1));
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
    use std::{collections::HashMap, path::PathBuf};

    use zbus::zvariant::{OwnedValue, Value};

    use super::{
        Icon, LARGEST_PIXMAP, MAX_ITEMS, MAX_ITEMS_PER_SENDER, MAX_MENU_DEPTH, MAX_MENU_ITEMS,
        MAX_TEXT_BYTES, described_items, icon_of, pixels_of, refusal, tooltip_of,
        without_mnemonics,
    };

    #[test]
    fn icon_of_blocks_host_paths_and_theme_folders_for_sandboxed_callers() {
        let theme_dir = tempfile::tempdir().expect("theme dir");
        let icon_file = theme_dir.path().join("custom-tray-icon.png");
        std::fs::write(&icon_file, b"png").expect("icon file");
        let theme_path = theme_dir.path().to_string_lossy();
        let sample_pixmap = [(16, 16, vec![0xff; 16 * 16 * 4])];

        assert_eq!(
            icon_of("/etc/hostname", "", "hicolor", &[], false),
            Icon::None
        );
        assert!(matches!(
            icon_of("/etc/hostname", "", "hicolor", &sample_pixmap, false),
            Icon::Pixels(16, 16, _)
        ));
        assert_eq!(
            icon_of("../secret", &theme_path, "hicolor", &[], false),
            Icon::None
        );
        assert_eq!(
            icon_of("file:///etc/hostname", "", "hicolor", &[], false),
            Icon::None
        );
        assert_eq!(
            icon_of("custom-tray-icon", &theme_path, "hicolor", &[], false),
            Icon::Named("custom-tray-icon".to_owned())
        );
        assert!(matches!(
            icon_of(
                "custom-tray-icon",
                &theme_path,
                "hicolor",
                &sample_pixmap,
                false
            ),
            Icon::Pixels(16, 16, _)
        ));

        assert_eq!(
            icon_of("/tmp/host-icon.png", "", "hicolor", &[], true),
            Icon::File(PathBuf::from("/tmp/host-icon.png"))
        );
        assert_eq!(
            icon_of("custom-tray-icon", &theme_path, "hicolor", &[], true),
            Icon::File(icon_file)
        );
    }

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
            let label = HashMap::from([("label".to_owned(), Value::from("Item"))]);
            let child = Value::from((id, label, Vec::<Value>::new()));
            OwnedValue::try_from(Value::Value(Box::new(child))).expect("an item")
        };
        let children: Vec<OwnedValue> = (0..).take(MAX_MENU_ITEMS + 100).map(item).collect();
        assert_eq!(described_items(&children).len(), MAX_MENU_ITEMS);
    }

    fn count_items(items: &[serde_json::Value]) -> usize {
        items
            .iter()
            .map(|item| {
                1 + item
                    .get("submenu")
                    .and_then(serde_json::Value::as_array)
                    .map_or(0, |sub| count_items(sub))
            })
            .sum()
    }

    fn menu_depth(items: &[serde_json::Value]) -> usize {
        items
            .iter()
            .map(|item| {
                1 + item
                    .get("submenu")
                    .and_then(serde_json::Value::as_array)
                    .map_or(0, |sub| menu_depth(sub))
            })
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn a_menu_bounds_total_items_across_submenus_and_nesting_depth() {
        let leaf = |id: i32| -> Value<'static> {
            let label = HashMap::from([("label".to_owned(), Value::from("Item"))]);
            let child = Value::from((id, label, Vec::<Value<'static>>::new()));
            Value::Value(Box::new(child))
        };
        let branch = |id: i32, children: Vec<Value<'static>>| -> Value<'static> {
            let props = HashMap::from([
                ("label".to_owned(), Value::from("Sub")),
                ("children-display".to_owned(), Value::from("submenu")),
            ]);
            let child = Value::from((id, props, children));
            Value::Value(Box::new(child))
        };

        // 10 submenus with 60 leaves each = 610 items total -> capped at MAX_MENU_ITEMS.
        let spread: Vec<OwnedValue> = (0..10)
            .map(|group| {
                let leaves: Vec<Value> = (0..60).map(|i| leaf(group * 100 + i + 1)).collect();
                OwnedValue::try_from(branch(group * 100, leaves)).expect("a submenu")
            })
            .collect();
        assert_eq!(count_items(&described_items(&spread)), MAX_MENU_ITEMS);

        // A chain nested deeper than MAX_MENU_DEPTH is cut at MAX_MENU_DEPTH.
        let mut nested = leaf(100);
        for level in 0..(MAX_MENU_DEPTH + 4) {
            nested = branch(i32::try_from(level).unwrap(), vec![nested]);
        }
        let deep = [OwnedValue::try_from(nested).expect("a nested menu")];
        assert_eq!(menu_depth(&described_items(&deep)), MAX_MENU_DEPTH);
    }

    #[test]
    fn a_label_shows_without_its_access_keys() {
        assert_eq!(without_mnemonics("_Quit"), "Quit");
        assert_eq!(without_mnemonics("Save __as_ file"), "Save _as file");
    }

    #[test]
    fn a_tooltip_or_a_label_too_long_to_lay_out_is_cut() {
        let long = "é".repeat(512 * 1024);
        let tooltip = HashMap::from([(
            "ToolTip".to_owned(),
            OwnedValue::try_from(Value::from((
                String::new(),
                Vec::<(i32, i32, Vec<u8>)>::new(),
                long.clone(),
                String::new(),
            )))
            .expect("a tooltip"),
        )]);
        let shown = tooltip_of(&tooltip);
        assert!(
            shown.len() <= MAX_TEXT_BYTES && shown.len() > 1000,
            "{}",
            shown.len()
        );
        let title = HashMap::from([(
            "Title".to_owned(),
            OwnedValue::try_from(Value::from(long.clone())).expect("a title"),
        )]);
        assert!(tooltip_of(&title).len() <= MAX_TEXT_BYTES);

        let label = HashMap::from([("label".to_owned(), Value::from(long))]);
        let child = Value::from((1, label, Vec::<Value>::new()));
        let children = [OwnedValue::try_from(Value::Value(Box::new(child))).expect("an item")];
        let items = described_items(&children);
        let shown = items[0]["label"].as_str().expect("a label");
        assert!(shown.len() <= MAX_TEXT_BYTES, "{}", shown.len());
    }

    #[test]
    fn no_more_icons_are_taken_than_the_tray_holds() {
        let registered: Vec<(String, String)> = (0..MAX_ITEMS)
            .map(|at| (format!(":1.{at}/item"), format!(":1.{at}")))
            .collect();
        assert!(refusal(&registered[..MAX_ITEMS - 1], ":1.999", "/item").is_none());
        assert!(refusal(&registered, ":1.999", "/item").is_some());
    }

    #[test]
    fn one_sender_cannot_register_more_than_its_tray_icon_cap() {
        let sender = ":1.42";
        let registered: Vec<(String, String)> = (0..MAX_ITEMS_PER_SENDER)
            .map(|at| (format!("{sender}/item/{at}"), sender.to_owned()))
            .collect();
        assert!(refusal(&registered[..MAX_ITEMS_PER_SENDER - 1], sender, "/item/new").is_none());
        assert!(refusal(&registered, sender, "/item/extra").is_some());
        assert!(refusal(&registered, sender, "/item/0").is_none());
        assert!(refusal(&registered, ":1.43", "/item/0").is_none());
    }
}
