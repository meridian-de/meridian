//! Bluetooth in the Control Center and the bar, from `BlueZ` over D-Bus: a
//! toggle for the adapter, the paired devices to connect and disconnect,
//! with their battery when they tell it, and an icon while one is
//! connected. Pairing new devices is left to Settings.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_i18n::{gettext, gettext_f, ngettext_f};

use super::{ControlCenter, bus, parts::Tile};
use crate::symbol;

const SERVICE: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";

struct Device {
    proxy: gio::DBusProxy,
    name: String,
    icon: String,
    connected: bool,
    battery: Option<u8>,
}

pub struct Bluetooth {
    tile: Tile,
    indicator: symbol::Symbol,
    objects: RefCell<Option<gio::DBusObjectManagerClient>>,
    adapter: RefCell<Option<gio::DBusProxy>>,
    starting: RefCell<Option<glib::JoinHandle<()>>>,
}

fn interface(object: &gio::DBusObject, name: &str) -> Option<gio::DBusProxy> {
    DBusObjectExt::interface(object, name).and_downcast()
}

impl Bluetooth {
    pub fn new(center: &Rc<ControlCenter>) -> Rc<Self> {
        let bluetooth = Rc::new(Self {
            tile: center.add_tile(
                "bluetooth",
                "bluetooth-active-symbolic",
                &gettext("Bluetooth"),
                || "bluetooth",
            ),
            indicator: center.add_indicator(),
            objects: RefCell::default(),
            adapter: RefCell::default(),
            starting: RefCell::default(),
        });
        let weak = Rc::downgrade(&bluetooth);
        bluetooth.tile.connect_switched(move |on| {
            if let Some(bluetooth) = weak.upgrade()
                && let Some(adapter) = bluetooth.adapter.borrow().as_ref()
            {
                bus::set_property(adapter, "Powered", on.to_variant());
            }
        });
        let weak = Rc::downgrade(&bluetooth);
        let starting = glib::spawn_future_local(async move {
            let objects = match gio::DBusObjectManagerClient::new_for_bus_future(
                gio::BusType::System,
                gio::DBusObjectManagerClientFlags::DO_NOT_AUTO_START,
                SERVICE,
                "/",
            )
            .await
            {
                Ok(objects) => objects,
                Err(error) => {
                    tracing::warn!("cannot watch {SERVICE}: {error}");
                    return;
                }
            };
            let Some(bluetooth) = weak.upgrade() else {
                return;
            };
            for signal in [
                "object-added",
                "object-removed",
                "interface-added",
                "interface-removed",
                "interface-proxy-properties-changed",
                "notify::name-owner",
            ] {
                let weak = Rc::downgrade(&bluetooth);
                objects.connect_local(signal, false, move |_| {
                    if let Some(bluetooth) = weak.upgrade() {
                        bluetooth.show();
                    }
                    None
                });
            }
            bluetooth.objects.replace(Some(objects));
            bluetooth.show();
        });
        bluetooth.starting.replace(Some(starting));
        bluetooth
    }

    fn show(self: &Rc<Self>) {
        let objects = self
            .objects
            .borrow()
            .as_ref()
            .map(DBusObjectManagerExt::objects)
            .unwrap_or_default();
        let adapter = objects.iter().find_map(|object| interface(object, ADAPTER));
        let powered = bus::flag(adapter.as_ref(), "Powered");
        let mut devices: Vec<Device> = objects
            .iter()
            .filter_map(|object| Some((interface(object, DEVICE)?, object)))
            .filter(|(device, _)| bus::flag(Some(device), "Paired"))
            .map(|(device, object)| {
                let icon: Option<String> = bus::cached(Some(&device), "Icon");
                Device {
                    battery: bus::cached(interface(object, BATTERY).as_ref(), "Percentage"),
                    name: bus::cached(Some(&device), "Alias").unwrap_or_default(),
                    icon: icon.filter(|icon| !icon.is_empty()).map_or_else(
                        || "bluetooth-active-symbolic".to_owned(),
                        |icon| format!("{icon}-symbolic"),
                    ),
                    connected: bus::flag(Some(&device), "Connected"),
                    proxy: device,
                }
            })
            .collect();
        devices.sort_by(|a, b| a.name.cmp(&b.name));

        self.tile.widget.set_visible(adapter.is_some());
        self.tile.set_active(powered);
        let connected: Vec<&Device> = devices.iter().filter(|device| device.connected).collect();
        let subtitle = match (powered, connected.as_slice()) {
            (false, _) => gettext("Off"),
            (true, [one]) => one.name.clone(),
            (true, []) => gettext("On"),
            (true, many) => ngettext_f(
                "{count} Connected",
                "{count} Connected",
                u32::try_from(many.len()).unwrap_or(u32::MAX),
                &[("count", &many.len().to_string())],
            ),
        };
        self.tile.subtitle.set_text(&subtitle);
        symbol::replace(
            &self.tile.icon,
            if powered {
                "bluetooth-active-symbolic"
            } else {
                "bluetooth-disabled-symbolic"
            },
        );
        let page = &self.tile.page;
        page.clear_choices();
        if powered {
            for device in &devices {
                let label = match device.battery {
                    Some(level) if device.connected => gettext_f(
                        "{device} · {level}%",
                        &[("device", &device.name), ("level", &level.to_string())],
                    ),
                    _ => device.name.clone(),
                };
                let choice = page.add_choice(Some(&device.icon), &label, device.connected);
                let (proxy, connected) = (device.proxy.clone(), device.connected);
                // Connecting can take a while; the list follows once BlueZ
                // says.
                choice.connect_clicked(move |_| {
                    bus::call(
                        &proxy,
                        if connected { "Disconnect" } else { "Connect" },
                        None,
                    );
                });
            }
        }
        symbol::replace(&self.indicator, "bluetooth-active-symbolic");
        self.indicator.set_visible(powered && !connected.is_empty());
        self.adapter.replace(adapter);
    }
}

impl Drop for Bluetooth {
    fn drop(&mut self) {
        if let Some(starting) = self.starting.take() {
            starting.abort();
        }
    }
}
