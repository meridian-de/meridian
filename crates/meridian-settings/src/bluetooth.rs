//! Bluetooth, from `BlueZ`: the adapter switched on and off and named; the
//! devices paired, with their battery, connected, renamed, trusted and
//! forgotten; and, while the page is shown, the computer visible to others
//! and the devices nearby, looked for and paired.

use std::{collections::HashMap, rc::Rc};

use meridian_i18n::{gettext, gettext_f};
use meridian_toolkit::{
    Align, Sender, View, Widget, WidgetAccess, WidgetInput, WidgetLayout, card_list, dialog, icon,
    list_row, section, sections, switch, switch_row,
};
use serde::Serialize;
use zbus::{
    Connection,
    zvariant::{DynamicType, OwnedObjectPath, OwnedValue},
};

use crate::{
    bus::{self, Properties, get, object_path, owned},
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
    Read(Connection, Rc<Snapshot>),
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
    connection: Option<Connection>,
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
                    self.set(&adapter, ADAPTER, "Powered", owned(on));
                }
            }
            Message::Name(name) => {
                if let Some(adapter) = self.snapshot.adapter.clone() {
                    self.set(&adapter, ADAPTER, "Alias", owned(name.trim()));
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
                self.call(path, DEVICE, method, ());
            }
            Message::Pair(path) => {
                self.doing.insert(path.clone(), gettext("Pairing…"));
                self.pair(path);
            }
            Message::Details(path) => self.details = Some(path.clone()),
            Message::CloseDetails => self.details = None,
            Message::Rename(path, name) => {
                self.set(path, DEVICE, "Alias", owned(name.trim()));
            }
            Message::Trust(path, on) => self.set(path, DEVICE, "Trusted", owned(on)),
            Message::Forget(path) => {
                self.details = None;
                if let Some(adapter) = self.snapshot.adapter.clone() {
                    self.call(&adapter, ADAPTER, "RemoveDevice", (object_path(path),));
                }
            }
        }
    }

    fn showing(&mut self, shown: bool) {
        self.shown = shown;
        self.look_around();
    }

    fn view(&self, ui: &Ui) -> View<Shown> {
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
        let header = switch(snapshot.powered)
            .accessible_name(gettext("Bluetooth"))
            .enabled(present)
            .on_press(told(Message::Powered(!snapshot.powered)))
            .align(Align::Center, Align::Center)
            .key("switch");
        let (paired, nearby): (Vec<&Device>, Vec<&Device>) = snapshot
            .devices
            .iter()
            .filter(|_| snapshot.powered)
            .partition(|device| device.paired);
        let mut groups: Vec<View<_>> = vec![
            section(gettext("Bluetooth"))
                .description(described)
                .suffix(header)
                .contents(
                    (!paired.is_empty())
                        .then(|| card_list(paired.iter().map(|device| self.paired_row(device)))),
                )
                .key("bluetooth")
                .into(),
        ];
        if present {
            groups.push(
                group(
                    "",
                    "",
                    [text_row(
                        ui,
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
                    gettext("Nearby Devices"),
                    gettext("Looked for while this page is open"),
                    nearby.iter().map(|device| self.nearby_row(device)),
                )
                .key("nearby"),
            );
        }
        sections(groups).into()
    }

    fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        let path = self.details.as_ref()?;
        let device = self
            .snapshot
            .devices
            .iter()
            .find(|device| &device.path == path)?;
        let mut about = vec![
            text_row(
                ui,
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
        let content = sections([
            group("", "", about).key("about"),
            group(
                "",
                "",
                [
                    switch_row(
                        gettext("Connected"),
                        device.connected,
                        told(Message::Connect(path.clone(), !device.connected)),
                    )
                    .key("connected"),
                    switch_row(
                        gettext("Connect Automatically"),
                        device.trusted,
                        told(Message::Trust(path.clone(), !device.trusted)),
                    )
                    .subtitle(gettext("Without being asked, whenever it is in reach"))
                    .key("trusted"),
                ],
            )
            .key("joining"),
            pill(gettext("Forget This Device"), Pill::Destructive)
                .on_press(told(Message::Forget(path.clone())))
                .align(Align::Center, Align::Center)
                .key("forget"),
        ])
        .scrolled()
        .max_content_size(ui.dialog_room());
        Some(dialog(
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
            bus::call(connection, SERVICE, adapter, ADAPTER, method, ());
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
                owned(wanted),
            );
        }
    }

    fn call(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        body: impl Serialize + DynamicType + Send + Sync + 'static,
    ) {
        if let Some(connection) = &self.connection {
            bus::call(connection, SERVICE, path, interface, method, body);
        }
    }

    fn set(&self, path: &str, interface: &str, name: &str, value: OwnedValue) {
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
            if let Err((method, error)) = pair(&connection, &path).await {
                tracing::warn!("BlueZ refused {method}: {error}");
            }
        });
    }

    fn paired_row(&self, device: &Device) -> View<Shown> {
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
        list_row(device.name.clone())
            .subtitle(subtitle)
            .prefix(device_icon(device))
            .suffix(row_button(
                "view-more-symbolic",
                &gettext("Details"),
                told(Message::Details(device.path.clone())),
            ))
            .on_press(told(Message::Connect(
                device.path.clone(),
                !device.connected,
            )))
            .key(device.path.clone())
            .into()
    }

    fn nearby_row(&self, device: &Device) -> View<Shown> {
        list_row(device.name.clone())
            .subtitle(self.doing.get(&device.path).cloned().unwrap_or_default())
            .prefix(device_icon(device))
            .on_press(told(Message::Pair(device.path.clone())))
            .key(device.path.clone())
            .into()
    }
}

fn device_icon(device: &Device) -> View<Shown> {
    let name = device.icon.as_ref().map_or_else(
        || "bluetooth-symbolic".to_owned(),
        |icon| format!("{icon}-symbolic"),
    );
    icon(&name, 16.0).into()
}

/// Pairs the device at `path`, trusts it, so that it connects again by
/// itself from then on, and connects it; pairing waits on a PIN typed,
/// however long that takes, until `BlueZ`'s own timeout ends it.
async fn pair(connection: &Connection, path: &str) -> Result<(), (&'static str, zbus::Error)> {
    connection
        .call_method(Some(SERVICE), path, Some(DEVICE), "Pair", &())
        .await
        .map_err(|error| ("Pair", error))?;
    connection
        .call_method(
            Some(SERVICE),
            path,
            Some("org.freedesktop.DBus.Properties"),
            "Set",
            &(DEVICE, "Trusted", owned(true)),
        )
        .await
        .map_err(|error| ("Set", error))?;
    connection
        .call_method(Some(SERVICE), path, Some(DEVICE), "Connect", &())
        .await
        .map_err(|error| ("Connect", error))?;
    Ok(())
}

async fn snapshot(connection: &Connection) -> Snapshot {
    let objects = connection
        .call_method(
            Some(SERVICE),
            "/",
            Some("org.freedesktop.DBus.ObjectManager"),
            "GetManagedObjects",
            &(),
        )
        .await
        .and_then(|reply| {
            reply
                .body()
                .deserialize::<(HashMap<OwnedObjectPath, HashMap<String, Properties>>,)>()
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
