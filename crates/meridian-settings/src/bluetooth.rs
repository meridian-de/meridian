//! Bluetooth, from `BlueZ`: the adapter switched on and off and named; the
//! devices paired, with their battery, connected, renamed, trusted and
//! forgotten; and, while the page is shown, the computer visible to others
//! and the devices nearby, looked for and paired.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f};

use crate::{
    bus::{self, Properties, get, object_path},
    rows::{builder, object},
};

const SERVICE: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";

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
struct Snapshot {
    adapter: Option<String>,
    name: String,
    powered: bool,
    discovering: bool,
    discoverable: bool,
    devices: Vec<Device>,
}

struct Bluetooth {
    connection: RefCell<Option<gio::DBusConnection>>,
    snapshot: RefCell<Snapshot>,
    page: gtk::Widget,
    group: adw::PreferencesGroup,
    switch: gtk::Switch,
    devices: gtk::ListBox,
    nearby_group: adw::PreferencesGroup,
    nearby: gtk::ListBox,
    name_group: adw::PreferencesGroup,
    name: adw::EntryRow,
    /// Whether the computer was last asked to be visible or not, so that
    /// a refusal is not asked again.
    asked_visible: Cell<Option<bool>>,
    showing: Cell<bool>,
}

pub fn page() -> gtk::Widget {
    let builder = &builder("bluetooth");
    let bluetooth = Rc::new(Bluetooth {
        connection: RefCell::default(),
        snapshot: RefCell::default(),
        page: object(builder, "page"),
        group: object(builder, "bluetooth_group"),
        switch: object(builder, "bluetooth_switch"),
        devices: object(builder, "devices"),
        nearby_group: object(builder, "nearby_group"),
        nearby: object(builder, "nearby"),
        name_group: object(builder, "name_group"),
        name: object(builder, "name"),
        asked_visible: Cell::default(),
        showing: Cell::new(false),
    });
    let weak = Rc::downgrade(&bluetooth);
    bluetooth.name.connect_apply(move |row| {
        if let Some(bluetooth) = weak.upgrade() {
            let adapter = bluetooth.snapshot.borrow().adapter.clone();
            if let Some(adapter) = adapter {
                bluetooth.set(&adapter, ADAPTER, "Alias", row.text().trim().to_variant());
            }
        }
    });
    // The switch keeps the page's state, for as long as Settings runs.
    let held = Rc::clone(&bluetooth);
    bluetooth.switch.connect_active_notify(move |switch| {
        let adapter = held.snapshot.borrow().adapter.clone();
        if let (false, Some(adapter), Some(connection)) = (
            held.showing.get(),
            adapter,
            held.connection.borrow().as_ref(),
        ) {
            bus::set_property(
                connection,
                SERVICE,
                &adapter,
                ADAPTER,
                "Powered",
                switch.is_active().to_variant(),
            );
        }
    });
    for signal in ["map", "unmap"] {
        let weak = Rc::downgrade(&bluetooth);
        bluetooth.page.connect_local(signal, false, move |_| {
            if let Some(bluetooth) = weak.upgrade() {
                bluetooth.look_around();
            }
            None
        });
    }
    let weak = Rc::downgrade(&bluetooth);
    bus::follow(SERVICE, move |connection, running| {
        let Some(bluetooth) = weak.upgrade() else {
            return;
        };
        bluetooth.connection.replace(Some(connection.clone()));
        let (connection, weak) = (connection.clone(), Rc::downgrade(&bluetooth));
        glib::spawn_future_local(async move {
            let snapshot = if running {
                snapshot(&connection).await
            } else {
                Snapshot::default()
            };
            if let Some(bluetooth) = weak.upgrade() {
                bluetooth.show(snapshot);
            }
        });
    });
    bluetooth.page.clone()
}

impl Bluetooth {
    fn show(self: &Rc<Self>, snapshot: Snapshot) {
        self.showing.set(true);
        let present = snapshot.adapter.is_some();
        self.switch.set_active(snapshot.powered);
        self.switch.set_sensitive(present);
        let described = match (present, snapshot.powered) {
            (false, _) => gettext("No Bluetooth adapter"),
            (true, false) => gettext("Bluetooth is off"),
            (true, true) => gettext_f(
                "Visible as “{name}” while this page is open",
                &[("name", &snapshot.name)],
            ),
        };
        self.group.set_description(Some(&described));
        self.name_group.set_visible(present);
        if !self.name.has_focus() {
            self.name.set_text(&snapshot.name);
        }
        self.showing.set(false);
        self.devices.remove_all();
        self.nearby.remove_all();
        let (mut paired, mut nearby) = (0, 0);
        if snapshot.powered {
            for device in &snapshot.devices {
                if device.paired {
                    paired += 1;
                    self.devices.append(&self.paired_row(device));
                } else {
                    nearby += 1;
                    self.nearby.append(&self.nearby_row(device));
                }
            }
        }
        self.devices.set_visible(paired > 0);
        self.nearby_group
            .set_visible(snapshot.powered && nearby > 0);
        self.snapshot.replace(snapshot);
        self.look_around();
    }

    fn look_around(&self) {
        let (Some(connection), Some(adapter)) = (
            self.connection.borrow().clone(),
            self.snapshot.borrow().adapter.clone(),
        ) else {
            return;
        };
        let snapshot = self.snapshot.borrow();
        let wanted = self.page.is_mapped() && snapshot.powered;
        if wanted != snapshot.discovering {
            let method = if wanted {
                "StartDiscovery"
            } else {
                "StopDiscovery"
            };
            bus::call(&connection, SERVICE, &adapter, ADAPTER, method, None);
        }
        // Once visible, asked again when BlueZ's own timeout hides it.
        if wanted == snapshot.discoverable {
            self.asked_visible.set(None);
        } else if self.asked_visible.replace(Some(wanted)) != Some(wanted) {
            self.set(&adapter, ADAPTER, "Discoverable", wanted.to_variant());
        }
    }

    fn call(&self, path: &str, interface: &str, method: &str, parameters: Option<glib::Variant>) {
        if let Some(connection) = self.connection.borrow().as_ref() {
            bus::call(connection, SERVICE, path, interface, method, parameters);
        }
    }

    fn set(&self, path: &str, interface: &str, name: &str, value: glib::Variant) {
        if let Some(connection) = self.connection.borrow().as_ref() {
            bus::set_property(connection, SERVICE, path, interface, name, value);
        }
    }

    fn forget(&self, path: &str) {
        let adapter = self.snapshot.borrow().adapter.clone();
        if let Some(adapter) = adapter {
            self.call(
                &adapter,
                ADAPTER,
                "RemoveDevice",
                Some((object_path(path),).to_variant()),
            );
        }
    }

    fn paired_row(self: &Rc<Self>, device: &Device) -> adw::ActionRow {
        let row = Self::device_row(device);
        row.set_subtitle(&match (device.connected, device.battery) {
            (true, Some(level)) => gettext_f(
                "Connected · Battery {level}%",
                &[("level", &level.to_string())],
            ),
            (true, None) => gettext("Connected"),
            (false, _) => gettext("Not Connected"),
        });
        row.set_activatable(true);
        let (weak, path, connected) = (Rc::downgrade(self), device.path.clone(), device.connected);
        row.connect_activated(move |row| {
            if let Some(connection) = weak.upgrade().and_then(|b| b.connection.borrow().clone()) {
                row.set_subtitle(&if connected {
                    gettext("Disconnecting…")
                } else {
                    gettext("Connecting…")
                });
                let method = if connected { "Disconnect" } else { "Connect" };
                bus::call(&connection, SERVICE, &path, DEVICE, method, None);
            }
        });
        let details = gtk::Button::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(gettext("Details"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let (weak, device) = (Rc::downgrade(self), device.clone());
        details.connect_clicked(move |button| {
            if let Some(bluetooth) = weak.upgrade() {
                bluetooth.show_details(&device, button);
            }
        });
        row.add_suffix(&details);
        row
    }

    fn show_details(self: &Rc<Self>, device: &Device, parent: &gtk::Button) {
        let builder = builder("bluetooth-device");
        let dialog: adw::Dialog = object(&builder, "dialog");
        dialog.set_title(&device.name);
        let name: adw::EntryRow = object(&builder, "name");
        name.set_text(&device.name);
        object::<adw::ActionRow>(&builder, "kind").set_subtitle(&device.kind());
        object::<adw::ActionRow>(&builder, "address").set_subtitle(&device.address);
        let battery: adw::ActionRow = object(&builder, "battery");
        battery.set_visible(device.battery.is_some());
        if let Some(level) = device.battery {
            battery.set_subtitle(&format!("{level}%"));
        }
        let connected: adw::SwitchRow = object(&builder, "connected");
        connected.set_active(device.connected);
        let trusted: adw::SwitchRow = object(&builder, "trusted");
        trusted.set_active(device.trusted);
        let (weak, path) = (Rc::downgrade(self), device.path.clone());
        name.connect_apply(move |row| {
            if let Some(bluetooth) = weak.upgrade() {
                bluetooth.set(&path, DEVICE, "Alias", row.text().trim().to_variant());
            }
        });
        let (weak, path) = (Rc::downgrade(self), device.path.clone());
        connected.connect_active_notify(move |row| {
            if let Some(bluetooth) = weak.upgrade() {
                let method = if row.is_active() {
                    "Connect"
                } else {
                    "Disconnect"
                };
                bluetooth.call(&path, DEVICE, method, None);
            }
        });
        let (weak, path) = (Rc::downgrade(self), device.path.clone());
        trusted.connect_active_notify(move |row| {
            if let Some(bluetooth) = weak.upgrade() {
                bluetooth.set(&path, DEVICE, "Trusted", row.is_active().to_variant());
            }
        });
        let (weak, path, closed) = (Rc::downgrade(self), device.path.clone(), dialog.downgrade());
        object::<gtk::Button>(&builder, "forget").connect_clicked(move |_| {
            if let Some(bluetooth) = weak.upgrade() {
                bluetooth.forget(&path);
            }
            if let Some(dialog) = closed.upgrade() {
                dialog.close();
            }
        });
        dialog.present(Some(parent));
    }

    fn nearby_row(self: &Rc<Self>, device: &Device) -> adw::ActionRow {
        let row = Self::device_row(device);
        row.set_activatable(true);
        let (weak, path) = (Rc::downgrade(self), device.path.clone());
        row.connect_activated(move |row| {
            let Some(connection) = weak.upgrade().and_then(|b| b.connection.borrow().clone())
            else {
                return;
            };
            row.set_subtitle(&gettext("Pairing…"));
            let path = path.clone();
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
        });
        row
    }

    fn device_row(device: &Device) -> adw::ActionRow {
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&device.name))
            .build();
        let icon = device.icon.as_ref().map_or_else(
            || "bluetooth-symbolic".to_owned(),
            |icon| format!("{icon}-symbolic"),
        );
        row.add_prefix(&gtk::Image::from_icon_name(&icon));
        row
    }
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
