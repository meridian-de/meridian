//! The tray: the icons apps show in the bar through `StatusNotifierItem`,
//! served the `org.kde.StatusNotifierWatcher` they register with. An icon's
//! menu, com.canonical.dbusmenu, shows on a card as the bar's other menus
//! do, and puts the icon behind the chevron or brings it back; icons their
//! app says are passive stay behind it too. An icon is kept behind the
//! chevron by its app, found from the process that owns it, as some apps
//! give their icon another id each time they run.

use std::{
    cell::{Cell, OnceCell, RefCell},
    ffi::OsStr,
    fs,
    os::unix::ffi::OsStrExt,
    path::Path,
    rc::Rc,
};

use adw::prelude::*;
use gtk::gdk;

use crate::{
    Shell,
    menu::{self, Opens},
    motion::{has_key, settings_if_installed},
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
/// How large icons show, in pixels.
const ICON_SIZE: i32 = 16;
const TIMEOUT_MSEC: i32 = 2000;
const INTERPRETERS: [&str; 7] = ["python", "perl", "ruby", "node", "java", "bash", "sh"];
const MENU_WIDTH: i32 = 260;
/// How many characters of an item show before the rest is cut off, few
/// enough to leave the menu as wide as it is.
const MENU_CHARS: i32 = 22;

type Pixmap = (i32, i32, Vec<u8>);

pub struct Tray {
    shell: Rc<Shell>,
    settings: Option<gio::Settings>,
    /// In the bar: the chevron, then the icons shown there.
    pub widget: gtk::Box,
    chevron: gtk::MenuButton,
    behind: gtk::Box,
    items: RefCell<Vec<Rc<Item>>>,
    connection: RefCell<Option<gio::DBusConnection>>,
    owner: RefCell<Option<gio::OwnerId>>,
    registration: RefCell<Option<gio::RegistrationId>>,
}

struct Item {
    service: String,
    path: String,
    button: gtk::Button,
    image: gtk::Image,
    id: RefCell<String>,
    app: OnceCell<Option<String>>,
    passive: Cell<bool>,
    menu: RefCell<Option<String>>,
    is_menu: Cell<bool>,
    subscriptions: RefCell<Vec<gio::SignalSubscription>>,
}

impl Item {
    fn key(&self) -> String {
        format!("{}{}", self.service, self.path)
    }

    fn kept_as(&self) -> String {
        self.app
            .get()
            .cloned()
            .flatten()
            .unwrap_or_else(|| self.id.borrow().clone())
    }
}

impl Tray {
    pub fn new(shell: &Rc<Shell>) -> Rc<Self> {
        let behind = gtk::Box::builder()
            .spacing(2)
            .css_classes(["tray-behind"])
            .build();
        let popover = gtk::Popover::builder().child(&behind).build();
        let chevron = gtk::MenuButton::builder()
            .icon_name("pan-down-symbolic")
            .tooltip_text("More Icons")
            .popover(&popover)
            .visible(false)
            .build();
        menu::dress(shell, &popover, Opens::Downward);
        let widget = gtk::Box::builder().css_classes(["tray"]).build();
        widget.append(&chevron);
        let tray = Rc::new(Self {
            shell: Rc::clone(shell),
            settings: settings_if_installed("org.meridian.panel")
                .filter(|settings| has_key(settings, HIDDEN)),
            widget,
            chevron,
            behind,
            items: RefCell::default(),
            connection: RefCell::default(),
            owner: RefCell::default(),
            registration: RefCell::default(),
        });
        if let Some(settings) = &tray.settings {
            let weak = Rc::downgrade(&tray);
            settings.connect_changed(Some(HIDDEN), move |_, _| {
                if let Some(tray) = weak.upgrade() {
                    for item in tray.items.borrow().iter() {
                        tray.place(item);
                    }
                }
            });
        }
        tray.serve();
        tray
    }

    fn serve(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let owner = gio::bus_own_name(
            gio::BusType::Session,
            WATCHER,
            gio::BusNameOwnerFlags::NONE,
            move |connection, _| {
                if let Some(tray) = weak.upgrade() {
                    tray.register(&connection);
                }
            },
            |_, _| {},
            |_, name| {
                glib::g_warning!(
                    crate::LOG_DOMAIN,
                    "another tray has {name}; no tray icons are shown"
                );
            },
        );
        self.owner.replace(Some(owner));
    }

    fn register(self: &Rc<Self>, connection: &gio::DBusConnection) {
        let interface = gio::DBusNodeInfo::for_xml(INTROSPECTION)
            .ok()
            .and_then(|node| node.lookup_interface(WATCHER))
            .expect("the watcher interface");
        let (weak, told) = (Rc::downgrade(self), Rc::downgrade(self));
        let registration = connection
            .register_object(WATCHER_PATH, &interface)
            .method_call(move |_, sender, _, _, method, parameters, invocation| {
                match (method, weak.upgrade()) {
                    ("RegisterStatusNotifierItem", Some(tray)) => {
                        if let (Some((registered,)), Some(sender)) =
                            (parameters.get::<(String,)>(), sender)
                        {
                            tray.add(sender, &registered);
                        }
                        invocation.return_value(None);
                    }
                    ("RegisterStatusNotifierHost", _) => invocation.return_value(None),
                    _ => invocation
                        .return_dbus_error("org.freedesktop.DBus.Error.UnknownMethod", method),
                }
            })
            .property(move |_, _, _, _, name| match name {
                "RegisteredStatusNotifierItems" => told
                    .upgrade()
                    .map_or_else(Vec::<String>::new, |tray| {
                        tray.items.borrow().iter().map(|item| item.key()).collect()
                    })
                    .to_variant(),
                "IsStatusNotifierHostRegistered" => true.to_variant(),
                _ => 0i32.to_variant(),
            })
            .build();
        match registration {
            Ok(registration) => {
                self.registration.replace(Some(registration));
                self.connection.replace(Some(connection.clone()));
            }
            Err(error) => {
                glib::g_warning!(crate::LOG_DOMAIN, "the tray cannot be served: {error}");
            }
        }
    }

    fn add(self: &Rc<Self>, sender: &str, registered: &str) {
        let (service, path) = if registered.starts_with('/') {
            (sender.to_owned(), registered.to_owned())
        } else {
            (registered.to_owned(), ITEM_PATH.to_owned())
        };
        if self
            .items
            .borrow()
            .iter()
            .any(|item| item.service == service && item.path == path)
        {
            return;
        }
        let Some(connection) = self.connection.borrow().clone() else {
            return;
        };
        let image = gtk::Image::builder().pixel_size(ICON_SIZE).build();
        let item = Rc::new(Item {
            service,
            path,
            button: gtk::Button::builder()
                .child(&image)
                .css_classes(["tray-item"])
                .build(),
            image,
            id: RefCell::default(),
            app: OnceCell::new(),
            passive: Cell::new(false),
            menu: RefCell::default(),
            is_menu: Cell::new(false),
            subscriptions: RefCell::default(),
        });
        menu::glass_tooltips(&self.shell.glass, item.button.upcast_ref());
        self.follow(&connection, &item);
        self.items.borrow_mut().push(Rc::clone(&item));
        self.emit("StatusNotifierItemRegistered", &item.key());
        self.read(&item);
    }

    fn follow(self: &Rc<Self>, connection: &gio::DBusConnection, item: &Rc<Item>) {
        let (weak, key) = (Rc::downgrade(self), item.key());
        let gone = connection.subscribe_to_signal(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(&item.service),
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let owner = signal.parameters.get::<(String, String, String)>();
                if let (Some((_, _, owner)), Some(tray)) = (owner, weak.upgrade())
                    && owner.is_empty()
                {
                    tray.remove(&key);
                }
            },
        );
        let (weak, changed) = (Rc::downgrade(self), Rc::downgrade(item));
        let news = connection.subscribe_to_signal(
            Some(&item.service),
            Some(ITEM),
            None,
            Some(&item.path),
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                if let (true, Some(tray), Some(item)) = (
                    signal.signal_name.starts_with("New"),
                    weak.upgrade(),
                    changed.upgrade(),
                ) {
                    tray.read(&item);
                }
            },
        );
        item.subscriptions.replace(vec![gone, news]);

        let (weak, clicked) = (Rc::downgrade(self), Rc::downgrade(item));
        item.button.connect_clicked(move |_| {
            if let (Some(tray), Some(item)) = (weak.upgrade(), clicked.upgrade()) {
                if item.is_menu.get() {
                    tray.show_menu(&item);
                } else {
                    tray.activate(&item);
                }
            }
        });
        let others = gtk::GestureClick::builder().button(0).build();
        let (weak, clicked) = (Rc::downgrade(self), Rc::downgrade(item));
        others.connect_pressed(move |gesture, _, _, _| {
            let (Some(tray), Some(item)) = (weak.upgrade(), clicked.upgrade()) else {
                return;
            };
            match gesture.current_button() {
                gdk::BUTTON_MIDDLE => tray.call(&item, "SecondaryActivate", &(0i32, 0i32)),
                gdk::BUTTON_SECONDARY => tray.show_menu(&item),
                _ => return,
            }
            gesture.set_state(gtk::EventSequenceState::Claimed);
        });
        item.button.add_controller(others);
        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
        );
        let (weak, scrolled) = (Rc::downgrade(self), Rc::downgrade(item));
        scroll.connect_scroll(move |_, _, dy| {
            if let (Some(tray), Some(item)) = (weak.upgrade(), scrolled.upgrade()) {
                // A notch up is 120, as the wheel counts.
                let delta = (-dy * 120.0).round() as i32;
                tray.call(&item, "Scroll", &(delta, "vertical"));
            }
            glib::Propagation::Stop
        });
        item.button.add_controller(scroll);
    }

    fn remove(&self, key: &str) {
        let gone: Vec<Rc<Item>> = {
            let mut items = self.items.borrow_mut();
            let (gone, kept) = items.drain(..).partition(|item| item.key() == key);
            *items = kept;
            gone
        };
        for item in gone {
            item.subscriptions.take();
            if let Some(parent) = item.button.parent().and_downcast::<gtk::Box>() {
                parent.remove(&item.button);
            }
            self.emit("StatusNotifierItemUnregistered", key);
        }
        self.show_chevron();
    }

    fn emit(&self, signal: &str, key: &str) {
        if let Some(connection) = self.connection.borrow().as_ref()
            && let Err(error) = connection.emit_signal(
                None,
                WATCHER_PATH,
                WATCHER,
                signal,
                Some(&(key,).to_variant()),
            )
        {
            glib::g_warning!(crate::LOG_DOMAIN, "{signal} was not sent: {error}");
        }
    }

    fn read(self: &Rc<Self>, item: &Rc<Item>) {
        let Some(connection) = self.connection.borrow().clone() else {
            return;
        };
        let (weak, item) = (Rc::downgrade(self), Rc::clone(item));
        glib::spawn_future_local(async move {
            if item.app.get().is_none() {
                let owner = connection
                    .call_future(
                        Some("org.freedesktop.DBus"),
                        "/org/freedesktop/DBus",
                        "org.freedesktop.DBus",
                        "GetConnectionUnixProcessID",
                        Some(&(item.service.as_str(),).to_variant()),
                        glib::VariantTy::new("(u)").ok(),
                        gio::DBusCallFlags::NONE,
                        TIMEOUT_MSEC,
                    )
                    .await;
                let app = owner
                    .ok()
                    .and_then(|owner| owner.get::<(u32,)>())
                    .and_then(|(pid,)| app_of(pid));
                let _ = item.app.set(app);
            }
            let reply = connection
                .call_future(
                    Some(&item.service),
                    &item.path,
                    "org.freedesktop.DBus.Properties",
                    "GetAll",
                    Some(&(ITEM,).to_variant()),
                    glib::VariantTy::new("(a{sv})").ok(),
                    gio::DBusCallFlags::NONE,
                    TIMEOUT_MSEC,
                )
                .await;
            let Some(tray) = weak.upgrade() else {
                return;
            };
            match reply {
                Ok(reply) => {
                    if let Some((properties,)) = reply.get::<(glib::VariantDict,)>() {
                        tray.show(&item, &properties);
                    }
                }
                // Gone before the tray heard it go.
                Err(error) if error.matches(gio::DBusError::ServiceUnknown) => {
                    tray.remove(&item.key());
                }
                Err(_) => {}
            }
        });
    }

    fn show(&self, item: &Item, properties: &glib::VariantDict) {
        let text = |name: &str| {
            properties
                .lookup::<String>(name)
                .ok()
                .flatten()
                .unwrap_or_default()
        };
        item.id.replace(text("Id"));
        let status = text("Status");
        item.passive.set(status == "Passive");
        item.menu.replace(
            properties
                .lookup::<glib::variant::ObjectPath>("Menu")
                .ok()
                .flatten()
                .map(|path| path.to_string())
                .filter(|path| path != "/"),
        );
        item.is_menu.set(
            properties
                .lookup::<bool>("ItemIsMenu")
                .ok()
                .flatten()
                .unwrap_or(false),
        );

        let search = text("IconThemePath");
        let theme = gdk::Display::default().map(|display| gtk::IconTheme::for_display(&display));
        if let Some(theme) = &theme
            && !search.is_empty()
            && !theme.search_path().iter().any(|path| *path == search)
        {
            theme.add_search_path(&search);
        }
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
        let themed = theme.is_some_and(|theme| theme.has_icon(&name));
        if name.starts_with('/') {
            item.image.set_from_file(Some(&name));
        } else if let Some(texture) = (!themed)
            .then(|| texture_of(&pixmaps, ICON_SIZE * item.button.scale_factor()))
            .flatten()
        {
            item.image.set_paintable(Some(&texture));
        } else {
            item.image.set_icon_name(Some(&name));
        }

        let tooltip = properties
            .lookup::<(String, Vec<Pixmap>, String, String)>("ToolTip")
            .ok()
            .flatten()
            .map(|(_, _, title, _)| title)
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| text("Title"));
        item.button.set_tooltip_text(
            Some(&tooltip)
                .filter(|tooltip| !tooltip.is_empty())
                .map(String::as_str),
        );
        self.place(item);
    }

    fn kept_behind(&self, item: &Item) -> bool {
        let (app, id) = (item.kept_as(), item.id.borrow());
        self.settings.as_ref().is_some_and(|settings| {
            settings
                .strv(HIDDEN)
                .iter()
                .any(|kept| kept.as_str() == app || kept.as_str() == id.as_str())
        })
    }

    fn place(&self, item: &Item) {
        let to = if item.passive.get() || self.kept_behind(item) {
            &self.behind
        } else {
            &self.widget
        };
        let from = item.button.parent();
        if from.as_ref() != Some(to.upcast_ref()) {
            if let Some(from) = from.and_downcast::<gtk::Box>() {
                from.remove(&item.button);
            }
            to.append(&item.button);
        }
        self.show_chevron();
    }

    fn show_chevron(&self) {
        let any = self.behind.first_child().is_some();
        self.chevron.set_visible(any);
        if !any {
            self.chevron.popdown();
        }
    }

    fn call(&self, item: &Item, method: &str, parameters: &impl ToVariant) {
        if let Some(connection) = self.connection.borrow().as_ref() {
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

    fn activate(self: &Rc<Self>, item: &Rc<Item>) {
        let Some(connection) = self.connection.borrow().clone() else {
            return;
        };
        let (weak, item) = (Rc::downgrade(self), Rc::clone(item));
        connection.call(
            Some(&item.service.clone()),
            &item.path.clone(),
            ITEM,
            "Activate",
            Some(&(0i32, 0i32).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            TIMEOUT_MSEC,
            gio::Cancellable::NONE,
            move |reply| {
                if let (Err(_), Some(tray)) = (reply, weak.upgrade())
                    && item.menu.borrow().is_some()
                {
                    tray.show_menu(&item);
                }
            },
        );
    }

    /// A click on an icon whose press closed another menu of the bar: the
    /// icon's own menu opens, when that click would open it.
    pub fn open_through(self: &Rc<Self>, picked: &gtk::Widget, button: u32) {
        let item = self
            .items
            .borrow()
            .iter()
            .find(|item| {
                picked == item.button.upcast_ref::<gtk::Widget>()
                    || picked.is_ancestor(&item.button)
            })
            .cloned();
        if let Some(item) = item
            && (button == gdk::BUTTON_SECONDARY
                || button == gdk::BUTTON_PRIMARY && item.is_menu.get())
        {
            self.show_menu(&item);
        }
    }

    fn show_menu(self: &Rc<Self>, item: &Rc<Item>) {
        let Some(connection) = self.connection.borrow().clone() else {
            return;
        };
        let (weak, item) = (Rc::downgrade(self), Rc::clone(item));
        glib::spawn_future_local(async move {
            let model = gio::Menu::new();
            let actions = gio::SimpleActionGroup::new();
            let menu = item.menu.borrow().clone();
            if let Some(path) = menu {
                let ask = |method: &str, parameters: glib::Variant, reply: Option<&str>| {
                    connection.call_future(
                        Some(&item.service),
                        &path,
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
                if let Some((_, (_, _, children))) = layout.ok().and_then(|layout| {
                    layout.get::<(u32, (i32, glib::VariantDict, Vec<glib::Variant>))>()
                }) {
                    let (connection, service) = (connection.clone(), item.service.clone());
                    let clicked: Rc<dyn Fn(i32)> = Rc::new(move |id| {
                        connection.call(
                            Some(&service),
                            &path,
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
                    });
                    fill(&model, &children, &actions, &clicked);
                }
            }
            let Some(tray) = weak.upgrade() else {
                return;
            };
            tray.add_hide(&item, &model, &actions);
            if model.n_items() == 0 {
                return;
            }
            tray.pop_up(&item, &model, &actions);
        });
    }

    fn add_hide(
        self: &Rc<Self>,
        item: &Rc<Item>,
        model: &gio::Menu,
        actions: &gio::SimpleActionGroup,
    ) {
        if self.settings.is_none() || item.passive.get() || item.kept_as().is_empty() {
            return;
        }
        let behind = self.kept_behind(item);
        let chevron = gio::SimpleAction::new("chevron", None);
        let (weak, kept) = (Rc::downgrade(self), Rc::downgrade(item));
        chevron.connect_activate(move |_, _| {
            if let (Some(tray), Some(item)) = (weak.upgrade(), kept.upgrade()) {
                tray.keep_behind(&item, !behind);
            }
        });
        actions.add_action(&chevron);
        let last = model
            .n_items()
            .checked_sub(1)
            .and_then(|last| model.item_link(last, gio::MENU_LINK_SECTION))
            .and_downcast::<gio::Menu>();
        let own = last.unwrap_or_else(|| {
            let own = gio::Menu::new();
            model.append_section(None, &own);
            own
        });
        own.append(
            Some(if behind { "Show" } else { "Hide" }),
            Some("tray.chevron"),
        );
    }

    fn pop_up(&self, item: &Item, model: &gio::Menu, actions: &gio::SimpleActionGroup) {
        let popover = gtk::PopoverMenu::from_model(Some(model));
        popover.insert_action_group("tray", Some(actions));
        // Behind the chevron, it hangs from the chevron's card rather
        // than over it.
        match self.chevron_card(&item.button) {
            Some((card, column)) => {
                popover.set_parent(&card);
                popover.set_pointing_to(Some(&column));
            }
            None => popover.set_parent(&item.button),
        }
        menu::cut_short(popover.upcast_ref(), MENU_CHARS);
        // Unparented once closed, after the item it chose has run,
        // unless its icon went away first.
        popover.connect_closed(|popover| {
            let popover = popover.clone();
            glib::idle_add_local_once(move || {
                if popover.parent().is_some() {
                    popover.unparent();
                }
            });
        });
        if let Some(card) = menu::dress(&self.shell, popover.upcast_ref(), Opens::Downward) {
            card.set_size_request(MENU_WIDTH, -1);
        }
        popover.popup();
    }

    fn chevron_card(&self, button: &gtk::Button) -> Option<(gtk::Widget, gdk::Rectangle)> {
        let card = self.behind.parent()?;
        if button.parent().as_ref() != Some(self.behind.upcast_ref()) {
            return None;
        }
        let left = button
            .compute_point(&card, &gtk::graphene::Point::zero())?
            .x();
        // Down to the card's edge, past its padding.
        let bounds = card.compute_bounds(&card)?;
        let column = gdk::Rectangle::new(
            left.round() as i32,
            bounds.y().round() as i32,
            button.width(),
            bounds.height().round() as i32,
        );
        Some((card, column))
    }

    fn keep_behind(&self, item: &Item, behind: bool) {
        let Some(settings) = &self.settings else {
            return;
        };
        let (app, id) = (item.kept_as(), item.id.borrow().clone());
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
            glib::g_warning!(crate::LOG_DOMAIN, "cannot keep the tray icon: {error}");
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        for item in self.items.take() {
            item.subscriptions.take();
        }
        if let (Some(connection), Some(registration)) =
            (self.connection.take(), self.registration.take())
        {
            let _ = connection.unregister_object(registration);
        }
        if let Some(owner) = self.owner.take() {
            gio::bus_unown_name(owner);
        }
    }
}

fn app_of(pid: u32) -> Option<String> {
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

fn flatpak_of(cgroup: &str) -> Option<String> {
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

fn fill(
    menu: &gio::Menu,
    children: &[glib::Variant],
    actions: &gio::SimpleActionGroup,
    clicked: &Rc<dyn Fn(i32)>,
) {
    let mut section = gio::Menu::new();
    for child in children {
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
            if section.n_items() > 0 {
                menu.append_section(None, &section);
                section = gio::Menu::new();
            }
            continue;
        }
        let label = text("label");
        if text("children-display") == "submenu" || !grandchildren.is_empty() {
            let submenu = gio::Menu::new();
            fill(&submenu, &grandchildren, actions, clicked);
            section.append_submenu(Some(&label), &submenu);
            continue;
        }
        let name = format!("item-{id}");
        let action = if text("toggle-type").is_empty() {
            gio::SimpleAction::new(&name, None)
        } else {
            let on = properties.lookup::<i32>("toggle-state").ok().flatten() == Some(1);
            gio::SimpleAction::new_stateful(&name, None, &on.to_variant())
        };
        action.set_enabled(flag("enabled", true));
        let clicked = Rc::clone(clicked);
        action.connect_activate(move |_, _| clicked(id));
        actions.add_action(&action);
        section.append(Some(&label), Some(&format!("tray.{name}")));
    }
    if section.n_items() > 0 {
        menu.append_section(None, &section);
    }
}

fn texture_of(pixmaps: &[Pixmap], size: i32) -> Option<gdk::Texture> {
    let (width, height, pixels) = pixmaps
        .iter()
        .filter(|(width, height, pixels)| {
            *width > 0
                && *height > 0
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
    let stride = usize::try_from(*width).ok()? * 4;
    Some(
        gdk::MemoryTexture::new(
            *width,
            *height,
            gdk::MemoryFormat::A8r8g8b8,
            &glib::Bytes::from(pixels),
            stride,
        )
        .upcast(),
    )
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
