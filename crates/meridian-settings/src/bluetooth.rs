//! Bluetooth, from `BlueZ`: the adapter switched on and off; the devices
//! paired, connected and forgotten; and, while the page is shown, the ones
//! nearby, looked for and paired.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use adw::prelude::*;
use meridian_i18n::gettext;

use crate::{
    bus::{self, Properties, get, object_path},
    rows::{builder, object},
};

const SERVICE: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";

#[derive(Debug, Clone)]
struct Device {
    path: String,
    name: String,
    icon: Option<String>,
    paired: bool,
    connected: bool,
}

#[derive(Debug, Default)]
struct Snapshot {
    adapter: Option<String>,
    powered: bool,
    discovering: bool,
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
        showing: Cell::new(false),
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
        let off = if present {
            gettext("Bluetooth is off")
        } else {
            gettext("No Bluetooth adapter")
        };
        self.group
            .set_description((!present || !snapshot.powered).then_some(off.as_str()));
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
    }

    fn paired_row(self: &Rc<Self>, device: &Device) -> adw::ActionRow {
        let row = Self::device_row(device);
        row.set_subtitle(&if device.connected {
            gettext("Connected")
        } else {
            gettext("Not Connected")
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
        let forget = gtk::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text(gettext("Forget"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let (weak, path) = (Rc::downgrade(self), device.path.clone());
        forget.connect_clicked(move |_| {
            let Some(bluetooth) = weak.upgrade() else {
                return;
            };
            let adapter = bluetooth.snapshot.borrow().adapter.clone();
            if let (Some(adapter), Some(connection)) =
                (adapter, bluetooth.connection.borrow().as_ref())
            {
                bus::call(
                    connection,
                    SERVICE,
                    &adapter,
                    ADAPTER,
                    "RemoveDevice",
                    Some((object_path(&path),).to_variant()),
                );
            }
        });
        row.add_suffix(&forget);
        row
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
                for method in ["Pair", "Connect"] {
                    if let Err(error) = connection
                        .call_future(
                            Some(SERVICE),
                            &path,
                            DEVICE,
                            method,
                            None,
                            None,
                            gio::DBusCallFlags::NONE,
                            -1,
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
        snapshot.powered = get(adapter, "Powered").unwrap_or(false);
        snapshot.discovering = get(adapter, "Discovering").unwrap_or(false);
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
            paired,
            connected: get(device, "Connected").unwrap_or(false),
        });
    }
    snapshot
        .devices
        .sort_by_cached_key(|device| (!device.connected, device.name.to_lowercase()));
    snapshot
}
