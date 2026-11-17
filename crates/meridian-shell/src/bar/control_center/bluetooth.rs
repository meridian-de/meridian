//! Bluetooth on the card and the bar, from `BlueZ` over D-Bus: a tile
//! switching the adapter, a page of the paired devices to connect and
//! disconnect, with their battery when they tell it, and an icon while one
//! is connected. Pairing new devices is left to Settings.

use std::rc::Rc;

use futures_util::StreamExt;
use meridian_i18n::{gettext, gettext_f, ngettext_f};
use meridian_loop::bus::{Objects, Properties, get};
use meridian_toolkit::{
    Align, Sender, View, WidgetInput, WidgetLayout, style::Style, switch, symbol,
};
use zbus::Connection;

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
    Connected(Connection, Rc<Objects>),
    Changed(Rc<Objects>),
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
    adapter: String,
    powered: bool,
    devices: Vec<Device>,
}

impl Shown {
    fn connected(&self) -> impl Iterator<Item = &Device> {
        self.devices.iter().filter(|device| device.connected)
    }
}

pub(super) struct Bluetooth {
    connection: Option<Connection>,
    objects: Rc<Objects>,
    switched: Option<bool>,
    shown: Option<Shown>,
    following: glib::JoinHandle<()>,
}

fn heard(heard: Heard) -> Message {
    Message::Center(Event::Bluetooth(heard))
}

impl Bluetooth {
    pub(super) fn new(sender: &Sender<Message>) -> Self {
        let sender = sender.clone();
        let following = glib::spawn_future_local(async move {
            let followed = async {
                let connection = meridian_loop::bus::system().await?;
                let objects = meridian_loop::bus::watch_objects(&connection, SERVICE, "/").await?;
                zbus::Result::Ok((connection, objects))
            };
            let (connection, objects) = match followed.await {
                Ok(followed) => followed,
                Err(error) => {
                    tracing::warn!("cannot watch {SERVICE}: {error}");
                    return;
                }
            };
            let mut objects = Box::pin(objects);
            let Some(now) = objects.next().await else {
                return;
            };
            sender.send(heard(Heard::Connected(connection, Rc::new(now))));
            while let Some(now) = objects.next().await {
                sender.send(heard(Heard::Changed(Rc::new(now))));
            }
        });
        Self {
            connection: None,
            objects: Rc::default(),
            switched: None,
            shown: None,
            following,
        }
    }

    fn shown(&self) -> Option<&Shown> {
        self.shown.as_ref()
    }

    fn interface(&self, path: &str, name: &str) -> Option<&Properties> {
        let (_, interfaces) = self
            .objects
            .iter()
            .find(|(object, _)| object.as_str() == path)?;
        interfaces.get(name)
    }

    fn read(&self) -> Option<Shown> {
        let (adapter, powered) = self.objects.iter().find_map(|(path, interfaces)| {
            let adapter = interfaces.get(ADAPTER)?;
            Some((
                path.to_string(),
                get::<bool>(adapter, "Powered").unwrap_or(false),
            ))
        })?;
        let mut devices: Vec<Device> = self
            .objects
            .iter()
            .filter_map(|(path, interfaces)| Some((path, interfaces.get(DEVICE)?, interfaces)))
            .filter(|(_, device, _)| get::<bool>(device, "Paired").unwrap_or(false))
            .map(|(path, device, interfaces)| {
                let icon: Option<String> = get(device, "Icon");
                Device {
                    path: path.to_string(),
                    battery: interfaces
                        .get(BATTERY)
                        .and_then(|battery| get(battery, "Percentage")),
                    name: get(device, "Alias").unwrap_or_default(),
                    icon: icon.filter(|icon| !icon.is_empty()).map_or_else(
                        || "bluetooth-active-symbolic".to_owned(),
                        |icon| format!("{icon}-symbolic"),
                    ),
                    connected: get::<bool>(device, "Connected").unwrap_or(false),
                }
            })
            .collect();
        devices.sort_by(|a, b| a.name.cmp(&b.name));
        Some(Shown {
            powered: self.switched.unwrap_or(powered),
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
        if let (Some(shown), Some(connection)) = (&self.shown, &self.connection) {
            bus::set_property_at(
                connection,
                (SERVICE, &shown.adapter, ADAPTER),
                "Powered",
                meridian_loop::bus::owned(on),
            );
            self.switched = Some(on);
        }
        self.shown = self.read();
    }
}

impl Drop for Bluetooth {
    fn drop(&mut self) {
        self.following.abort();
    }
}

impl Bars {
    pub(super) fn bluetooth_heard(&mut self, event: Heard) {
        let bluetooth = &mut self.center.bluetooth;
        match event {
            Heard::Connected(connection, objects) => {
                bluetooth.connection = Some(connection);
                bluetooth.objects = objects;
                bluetooth.shown = bluetooth.read();
                // `BlueZ` switches its adapters on as the computer starts.
                if self.center.airplane && bluetooth.powered() {
                    bluetooth.set_powered(false);
                }
            }
            Heard::Changed(objects) => {
                bluetooth.objects = objects;
                bluetooth.switched = None;
                bluetooth.shown = bluetooth.read();
            }
            Heard::Switch => bluetooth.set_powered(!bluetooth.powered()),
            // Connecting can take a while; the list follows once `BlueZ`
            // says.
            Heard::Device(path) => {
                let device = bluetooth.interface(&path, DEVICE);
                if let (Some(device), Some(connection)) = (device, &bluetooth.connection) {
                    let connected = get::<bool>(device, "Connected").unwrap_or(false);
                    bus::call_at(
                        connection,
                        (SERVICE, &path, DEVICE),
                        if connected { "Disconnect" } else { "Connect" },
                        (),
                    );
                }
            }
            Heard::Open => self.turn_to(Page::Bluetooth),
        }
    }

    pub(super) fn bluetooth_view(&self, size: Size) -> View<Message> {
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
            self.tiles(),
            &Switchable {
                tinted: super::Center::tints(),
                icon: if shown.powered {
                    "bluetooth-symbolic"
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
            &gettext("Bluetooth"),
            Some(
                switch(powered)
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
