//! Bluetooth, from `BlueZ`: the adapter switched on and off and named; the
//! devices paired, with their battery, connected, renamed, trusted and
//! forgotten; and, while the page is shown, the computer visible to others
//! and the devices nearby, looked for and paired.

use std::{collections::HashMap, rc::Rc};

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::{
    Align, Sender, View, action_row, boxed_list, dialog, icon, preferences_group, preferences_page,
    style::Style, switch, switch_row,
};

use crate::{
    bus::{self, Properties, get, object_path},
    rows::{Pill, group, pill, property_row, row_button, text_row},
    window::{Message as Shown, Page, Ui},
};

const SERVICE: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";
const DIALOG_WIDTH: f32 = 420.0;
const NAME: &str = "bluetooth:name";

#[derive(Debug, Clone)]
struct Device {
    path: String,
    name: String,
    icon: Option<String>,
    address: String,
    paired: bool,
    connected: bool,
    trusted: bool,
    battery: Option<u8>,
}

impl Device {
    fn kind(&self) -> String {
        match self.icon.as_deref().unwrap_or_default() {
            "audio-headphones" => gettext("Headphones"),
            "audio-headset" => gettext("Headset"),
            "audio-card" => gettext("Speaker"),
            "input-keyboard" => gettext("Keyboard"),
            "input-mouse" => gettext("Mouse"),
            "input-gaming" => gettext("Game Controller"),
            "input-tablet" => gettext("Tablet"),
            "phone" => gettext("Phone"),
            "computer" => gettext("Computer"),
            "camera-photo" | "camera-video" => gettext("Camera"),
            "printer" => gettext("Printer"),
            _ => gettext("Device"),
        }
    }
}

#[derive(Debug, Default)]
pub struct Snapshot {
    adapter: Option<String>,
    name: String,
    powered: bool,
    discovering: bool,
    discoverable: bool,
    devices: Vec<Device>,
}

#[derive(Clone)]
pub enum Message {
    Read(gio::DBusConnection, Rc<Snapshot>),
    Powered(bool),
    /// The computer renamed, as typed.
    Name(String),
    /// A paired device connected, or disconnected, by its path.
    Connect(String, bool),
    Pair(String),
    Details(String),
    CloseDetails,
    /// A device renamed, by its path, as typed.
    Rename(String, String),
    Trust(String, bool),
    Forget(String),
}

struct Bluetooth {
    connection: Option<gio::DBusConnection>,
    snapshot: Rc<Snapshot>,
    shown: bool,
    doing: HashMap<String, String>,
    details: Option<String>,
    /// Whether the computer was last asked to be visible or not, so that
    /// a refusal is not asked again.
    asked_visible: Option<bool>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let told = sender.clone();
    bus::follow(SERVICE, move |connection, running| {
        let (connection, told) = (connection.clone(), told.clone());
        glib::spawn_future_local(async move {
            let snapshot = if running {
                snapshot(&connection).await
            } else {
                Snapshot::default()
            };
            told.send(Shown::Bluetooth(Message::Read(
                connection,
                Rc::new(snapshot),
            )));
        });
    });
    Box::new(Bluetooth {
        connection: None,
        snapshot: Rc::default(),
        shown: false,
        doing: HashMap::new(),
        details: None,
        asked_visible: None,
    })
}

fn told(message: Message) -> Shown {
    Shown::Bluetooth(message)
}

impl Page for Bluetooth {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::Bluetooth(message) => message,
            Shown::Escape if self.details.is_some() => &Message::CloseDetails,
            _ => return,
        };
        match message {
            Message::Read(connection, snapshot) => {
                self.connection = Some(connection.clone());
                self.snapshot = Rc::clone(snapshot);
                self.doing.clear();
                if self.details.as_ref().is_some_and(|path| {
                    !snapshot
                        .devices
                        .iter()
                        .any(|device| device.paired && &device.path == path)
                }) {
                    self.details = None;
                }
                self.look_around();
            }
            &Message::Powered(on) => {
                if let Some(adapter) = self.snapshot.adapter.clone() {
                    self.set(&adapter, ADAPTER, "Powered", on.to_variant());
                }
            }
            Message::Name(name) => {
                if let Some(adapter) = self.snapshot.adapter.clone() {
                    self.set(&adapter, ADAPTER, "Alias", name.trim().to_variant());
                }
            }
            Message::Connect(path, on) => {
                self.doing.insert(
                    path.clone(),
                    if *on {
                        gettext("Connecting…")
                    } else {
                        gettext("Disconnecting…")
                    },
                );
                let method = if *on { "Connect" } else { "Disconnect" };
                self.call(path, DEVICE, method, None);
            }
            Message::Pair(path) => {
                self.doing.insert(path.clone(), gettext("Pairing…"));
                self.pair(path);
            }
            Message::Details(path) => self.details = Some(path.clone()),
            Message::CloseDetails => self.details = None,
            Message::Rename(path, name) => {
                self.set(path, DEVICE, "Alias", name.trim().to_variant());
            }
            Message::Trust(path, on) => self.set(path, DEVICE, "Trusted", on.to_variant()),
            Message::Forget(path) => {
                self.details = None;
                if let Some(adapter) = self.snapshot.adapter.clone() {
                    self.call(
                        &adapter,
                        ADAPTER,
                        "RemoveDevice",
                        Some((object_path(path),).to_variant()),
                    );
                }
            }
        }
    }

    fn showing(&mut self, shown: bool) {
        self.shown = shown;
        self.look_around();
    }

    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let snapshot = &self.snapshot;
        let present = snapshot.adapter.is_some();
        let described = match (present, snapshot.powered) {
            (false, _) => gettext("No Bluetooth adapter"),
            (true, false) => gettext("Bluetooth is off"),
            (true, true) => gettext_f(
                "Visible as “{name}” while this page is open",
                &[("name", &snapshot.name)],
            ),
        };
        let header = switch(style, snapshot.powered)
            .accessible_name(gettext("Bluetooth"))
            .sensitive(present)
            .on_press(told(Message::Powered(!snapshot.powered)))
            .align(Align::Center, Align::Center)
            .key("switch");
        let (paired, nearby): (Vec<&Device>, Vec<&Device>) = snapshot
            .devices
            .iter()
            .filter(|_| snapshot.powered)
            .partition(|device| device.paired);
        let mut groups = vec![
            preferences_group(
                gettext("Bluetooth"),
                described,
                Some(header),
                (!paired.is_empty()).then(|| {
                    boxed_list(
                        style,
                        false,
                        None,
                        paired.iter().map(|device| self.paired_row(style, device)),
                    )
                }),
            )
            .key("bluetooth"),
        ];
        if present {
            groups.push(
                group(
                    style,
                    "",
                    "",
                    [text_row(
                        ui,
                        style,
                        NAME,
                        gettext("Name"),
                        &snapshot.name,
                        |name| told(Message::Name(name)),
                    )],
                )
                .key("name"),
            );
        }
        if !nearby.is_empty() {
            groups.push(
                group(
                    style,
                    gettext("Nearby Devices"),
                    gettext("Looked for while this page is open"),
                    nearby.iter().map(|device| self.nearby_row(style, device)),
                )
                .key("nearby"),
            );
        }
        preferences_page(groups)
    }

    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        let path = self.details.as_ref()?;
        let device = self
            .snapshot
            .devices
            .iter()
            .find(|device| &device.path == path)?;
        let mut about = vec![
            text_row(
                ui,
                style,
                &format!("bluetooth:device:{path}"),
                gettext("Name"),
                &device.name,
                {
                    let path = path.clone();
                    move |name| told(Message::Rename(path.clone(), name))
                },
            ),
            property_row(gettext("Type"), device.kind()).key("kind"),
            property_row(gettext("Address"), device.address.clone()).key("address"),
        ];
        if let Some(level) = device.battery {
            about.push(property_row(gettext("Battery"), format!("{level}%")).key("battery"));
        }
        let content = preferences_page([
            group(style, "", "", about).key("about"),
            group(
                style,
                "",
                "",
                [
                    switch_row(
                        style,
                        gettext("Connected"),
                        "",
                        device.connected,
                        told(Message::Connect(path.clone(), !device.connected)),
                    )
                    .key("connected"),
                    switch_row(
                        style,
                        gettext("Connect Automatically"),
                        gettext("Without being asked, whenever it is in reach"),
                        device.trusted,
                        told(Message::Trust(path.clone(), !device.trusted)),
                    )
                    .key("trusted"),
                ],
            )
            .key("joining"),
            pill(style, gettext("Forget This Device"), Pill::Destructive)
                .on_press(told(Message::Forget(path.clone())))
                .align(Align::Center, Align::Center)
                .key("forget"),
        ])
        .grows_to(ui.dialog_room());
        Some(dialog(
            style,
            device.name.clone(),
            DIALOG_WIDTH,
            told(Message::CloseDetails),
            content,
        ))
    }
}

impl Bluetooth {
    fn look_around(&mut self) {
        let (Some(connection), Some(adapter)) = (&self.connection, &self.snapshot.adapter) else {
            return;
        };
        let wanted = self.shown && self.snapshot.powered;
        if wanted != self.snapshot.discovering {
            let method = if wanted {
                "StartDiscovery"
            } else {
                "StopDiscovery"
            };
            bus::call(connection, SERVICE, adapter, ADAPTER, method, None);
        }
        // Once visible, asked again when BlueZ's own timeout hides it.
        if wanted == self.snapshot.discoverable {
            self.asked_visible = None;
        } else if self.asked_visible.replace(wanted) != Some(wanted) {
            bus::set_property(
                connection,
                SERVICE,
                adapter,
                ADAPTER,
                "Discoverable",
                wanted.to_variant(),
            );
        }
    }

    fn call(&self, path: &str, interface: &str, method: &str, parameters: Option<glib::Variant>) {
        if let Some(connection) = &self.connection {
            bus::call(connection, SERVICE, path, interface, method, parameters);
        }
    }

    fn set(&self, path: &str, interface: &str, name: &str, value: glib::Variant) {
        if let Some(connection) = &self.connection {
            bus::set_property(connection, SERVICE, path, interface, name, value);
        }
    }

    fn pair(&self, path: &str) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let path = path.to_owned();
        glib::spawn_future_local(async move {
            // Trusted, it connects again by itself from then on.
            for (interface, method, parameters) in [
                (DEVICE, "Pair", None),
                (
                    "org.freedesktop.DBus.Properties",
                    "Set",
                    Some((DEVICE, "Trusted", true.to_variant()).to_variant()),
                ),
                (DEVICE, "Connect", None),
            ] {
                if let Err(error) = connection
                    .call_future(
                        Some(SERVICE),
                        &path,
                        interface,
                        method,
                        parameters.as_ref(),
                        None,
                        gio::DBusCallFlags::NONE,
                        // Pairing waits on a PIN typed, however long
                        // that takes; BlueZ ends it by its own timeout.
                        i32::MAX,
                    )
                    .await
                {
                    tracing::warn!("BlueZ refused {method}: {error}");
                    return;
                }
            }
        });
    }

    fn paired_row(&self, style: &Style, device: &Device) -> View<Shown> {
        let subtitle = self.doing.get(&device.path).cloned().unwrap_or_else(|| {
            match (device.connected, device.battery) {
                (true, Some(level)) => gettext_f(
                    "Connected · Battery {level}%",
                    &[("level", &level.to_string())],
                ),
                (true, None) => gettext("Connected"),
                (false, _) => gettext("Not Connected"),
            }
        });
        action_row(
            style,
            device.name.clone(),
            subtitle,
            [device_icon(device)],
            [row_button(
                "view-more-symbolic",
                &gettext("Details"),
                told(Message::Details(device.path.clone())),
            )],
            Some(told(Message::Connect(
                device.path.clone(),
                !device.connected,
            ))),
        )
        .key(device.path.clone())
    }

    fn nearby_row(&self, style: &Style, device: &Device) -> View<Shown> {
        action_row(
            style,
            device.name.clone(),
            self.doing.get(&device.path).cloned().unwrap_or_default(),
            [device_icon(device)],
            [],
            Some(told(Message::Pair(device.path.clone()))),
        )
        .key(device.path.clone())
    }
}

fn device_icon(device: &Device) -> View<Shown> {
    let name = device.icon.as_ref().map_or_else(
        || "bluetooth-symbolic".to_owned(),
        |icon| format!("{icon}-symbolic"),
    );
    icon(&name, 16.0)
}

async fn snapshot(connection: &gio::DBusConnection) -> Snapshot {
    let objects = connection
        .call_future(
            Some(SERVICE),
            "/",
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
            None,
            Some(glib::VariantTy::new("(a{oa{sa{sv}}})").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
        .ok()
        .and_then(|reply| {
            reply.get::<(HashMap<glib::variant::ObjectPath, HashMap<String, Properties>>,)>()
        })
        .map(|(objects,)| objects)
        .unwrap_or_default();
    let mut snapshot = Snapshot::default();
    let mut adapters: Vec<(String, &Properties)> = objects
        .iter()
        .filter_map(|(path, interfaces)| Some((path.to_string(), interfaces.get(ADAPTER)?)))
        .collect();
    adapters.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some((path, adapter)) = adapters.first() {
        snapshot.name = get(adapter, "Alias").unwrap_or_default();
        snapshot.powered = get(adapter, "Powered").unwrap_or(false);
        snapshot.discovering = get(adapter, "Discovering").unwrap_or(false);
        snapshot.discoverable = get(adapter, "Discoverable").unwrap_or(false);
        snapshot.adapter = Some(path.clone());
    }
    for (path, interfaces) in &objects {
        let Some(device) = interfaces.get(DEVICE) else {
            continue;
        };
        let paired: bool = get(device, "Paired").unwrap_or(false);
        // Those nearby that give no name are left out, known only by their
        // address.
        let name = get::<String>(device, "Alias").filter(|_| paired || device.contains_key("Name"));
        let Some(name) = name else {
            continue;
        };
        snapshot.devices.push(Device {
            path: path.to_string(),
            name,
            icon: get(device, "Icon"),
            address: get(device, "Address").unwrap_or_default(),
            paired,
            connected: get(device, "Connected").unwrap_or(false),
            trusted: get(device, "Trusted").unwrap_or(false),
            battery: interfaces
                .get(BATTERY)
                .and_then(|battery| get(battery, "Percentage")),
        });
    }
    snapshot
        .devices
        .sort_by_cached_key(|device| (!device.connected, device.name.to_lowercase()));
    snapshot
}
