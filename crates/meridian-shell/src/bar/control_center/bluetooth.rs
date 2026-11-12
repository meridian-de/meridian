//! Bluetooth on the card and the bar, from `BlueZ` over D-Bus: a tile
//! switching the adapter, a page of the paired devices to connect and
//! disconnect, with their battery when they tell it, and an icon while one
//! is connected. Pairing new devices is left to Settings.

use gio::prelude::*;
use meridian_i18n::{gettext, gettext_f, ngettext_f};
use meridian_toolkit::{Align, Sender, View, style::Style, switch, symbol};

use super::{
    Event, Page,
    controls::{Switchable, switch_tile},
    parts::{choice, page},
};
use crate::{
    bar::{Bars, Message, applets::ICON},
    control_center::{bus, layout::Size},
};

const SERVICE: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";

#[derive(Clone)]
pub(in crate::bar) enum Heard {
    Connected(gio::DBusObjectManagerClient),
    Changed,
    Switch,
    Device(String),
    Open,
}

struct Device {
    path: String,
    name: String,
    icon: String,
    connected: bool,
    battery: Option<u8>,
}

struct Shown {
    adapter: gio::DBusProxy,
    powered: bool,
    devices: Vec<Device>,
}

impl Shown {
    fn connected(&self) -> impl Iterator<Item = &Device> {
        self.devices.iter().filter(|device| device.connected)
    }
}

pub(super) struct Bluetooth {
    objects: Option<gio::DBusObjectManagerClient>,
    switched: Option<bool>,
    shown: Option<Shown>,
    starting: glib::JoinHandle<()>,
}

fn heard(heard: Heard) -> Message {
    Message::Center(Event::Bluetooth(heard))
}

fn interface(object: &gio::DBusObject, name: &str) -> Option<gio::DBusProxy> {
    DBusObjectExt::interface(object, name).and_downcast()
}

impl Bluetooth {
    pub(super) fn new(sender: &Sender<Message>) -> Self {
        let sender = sender.clone();
        let starting = glib::spawn_future_local(async move {
            match gio::DBusObjectManagerClient::new_for_bus_future(
                gio::BusType::System,
                gio::DBusObjectManagerClientFlags::DO_NOT_AUTO_START,
                SERVICE,
                "/",
            )
            .await
            {
                Ok(objects) => sender.send(heard(Heard::Connected(objects))),
                Err(error) => tracing::warn!("cannot watch {SERVICE}: {error}"),
            }
        });
        Self {
            objects: None,
            switched: None,
            shown: None,
            starting,
        }
    }

    fn shown(&self) -> Option<&Shown> {
        self.shown.as_ref()
    }

    fn read(&self) -> Option<Shown> {
        let objects = self
            .objects
            .as_ref()
            .map(DBusObjectManagerExt::objects)
            .unwrap_or_default();
        let adapter = objects
            .iter()
            .find_map(|object| interface(object, ADAPTER))?;
        let mut devices: Vec<Device> = objects
            .iter()
            .filter_map(|object| Some((interface(object, DEVICE)?, object)))
            .filter(|(device, _)| bus::flag(Some(device), "Paired"))
            .map(|(device, object)| {
                let icon: Option<String> = bus::cached(Some(&device), "Icon");
                Device {
                    path: object.object_path().to_string(),
                    battery: bus::cached(interface(object, BATTERY).as_ref(), "Percentage"),
                    name: bus::cached(Some(&device), "Alias").unwrap_or_default(),
                    icon: icon.filter(|icon| !icon.is_empty()).map_or_else(
                        || "bluetooth-active-symbolic".to_owned(),
                        |icon| format!("{icon}-symbolic"),
                    ),
                    connected: bus::flag(Some(&device), "Connected"),
                }
            })
            .collect();
        devices.sort_by(|a, b| a.name.cmp(&b.name));
        Some(Shown {
            powered: self
                .switched
                .unwrap_or_else(|| bus::flag(Some(&adapter), "Powered")),
            adapter,
            devices,
        })
    }

    pub(super) fn shows(&self) -> bool {
        self.shown().is_some()
    }

    pub(super) fn powered(&self) -> bool {
        self.shown().is_some_and(|shown| shown.powered)
    }

    pub(super) fn set_powered(&mut self, on: bool) {
        if let Some(shown) = &self.shown {
            bus::set_property(&shown.adapter, "Powered", on.to_variant());
            self.switched = Some(on);
        }
        self.shown = self.read();
    }
}

impl Drop for Bluetooth {
    fn drop(&mut self) {
        self.starting.abort();
    }
}

impl Bars {
    pub(super) fn bluetooth_heard(&mut self, event: Heard) {
        let bluetooth = &mut self.center.bluetooth;
        match event {
            Heard::Connected(objects) => {
                for signal in [
                    "object-added",
                    "object-removed",
                    "interface-added",
                    "interface-removed",
                    "interface-proxy-properties-changed",
                    "notify::name-owner",
                ] {
                    let sender = self.sender.clone();
                    objects.connect_local(signal, false, move |_| {
                        sender.send(heard(Heard::Changed));
                        None
                    });
                }
                bluetooth.objects = Some(objects);
                bluetooth.shown = bluetooth.read();
                // `BlueZ` switches its adapters on as the computer starts.
                if self.center.airplane && bluetooth.powered() {
                    bluetooth.set_powered(false);
                }
            }
            Heard::Changed => {
                bluetooth.switched = None;
                bluetooth.shown = bluetooth.read();
            }
            Heard::Switch => bluetooth.set_powered(!bluetooth.powered()),
            // Connecting can take a while; the list follows once `BlueZ`
            // says.
            Heard::Device(path) => {
                let device = (bluetooth.objects.as_ref())
                    .and_then(|objects| objects.object(&path))
                    .and_then(|object| interface(&object, DEVICE));
                if let Some(device) = device {
                    let connected = bus::flag(Some(&device), "Connected");
                    bus::call(
                        &device,
                        if connected { "Disconnect" } else { "Connect" },
                        None,
                    );
                }
            }
            Heard::Open => self.turn_to(Page::Bluetooth),
        }
    }

    pub(super) fn bluetooth_view(&self, style: &Style, size: Size) -> View<Message> {
        let Some(shown) = self.center.bluetooth.shown() else {
            return meridian_toolkit::empty();
        };
        let connected: Vec<&Device> = shown.connected().collect();
        let subtitle = match (shown.powered, connected.as_slice()) {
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
        switch_tile(
            style,
            self.tiles(),
            &Switchable {
                tinted: self.center.tints(),
                icon: if shown.powered {
                    "bluetooth-active-symbolic"
                } else {
                    "bluetooth-disabled-symbolic"
                },
                title: gettext("Bluetooth"),
                subtitle,
                on: shown.powered,
                waiting: false,
            },
            size,
            heard(Heard::Switch),
            heard(Heard::Open),
        )
    }

    pub(super) fn bluetooth_page(&self, style: &Style) -> View<Message> {
        let shown = self.center.bluetooth.shown();
        let powered = shown.as_ref().is_some_and(|shown| shown.powered);
        let list = shown
            .iter()
            .filter(|shown| shown.powered)
            .flat_map(|shown| &shown.devices)
            .map(|device| {
                let text = match device.battery {
                    Some(level) if device.connected => gettext_f(
                        "{device} · {level}%",
                        &[("device", &device.name), ("level", &level.to_string())],
                    ),
                    _ => device.name.clone(),
                };
                choice(
                    style,
                    Some(&device.icon),
                    &text,
                    device.connected,
                    heard(Heard::Device(device.path.clone())),
                )
            })
            .collect();
        page(
            style,
            &gettext("Bluetooth"),
            Some(
                switch(style, powered)
                    .on_press(heard(Heard::Switch))
                    .align(Align::End, Align::Center),
            ),
            Message::Center(Event::Back),
            list,
        )
    }

    pub(super) fn bluetooth_indicator(&self) -> Option<View<Message>> {
        let shown = self.center.bluetooth.shown()?;
        (shown.powered && shown.connected().next().is_some())
            .then(|| symbol("bluetooth-active-symbolic", ICON).align(Align::Center, Align::Center))
    }
}
