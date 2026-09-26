//! Wired and Wi-Fi in the Control Center and the bar, from `NetworkManager`
//! over D-Bus: one tile, for Wi-Fi when there is a Wi-Fi device and for the
//! wired one otherwise, whose page has the wired connection and the
//! networks in reach to join, and an icon for the connection in use. What
//! `NetworkManager` says is read in the background, once for any number of
//! changes close together.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
    time::Duration,
};

use adw::prelude::*;
use glib::variant::ObjectPath;

use super::{ControlCenter, parts::Tile};

const SERVICE: &str = "org.freedesktop.NetworkManager";
const PATH: &str = "/org/freedesktop/NetworkManager";
const MANAGER: &str = "org.freedesktop.NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const ETHERNET: u32 = 1;
const WIFI: u32 = 2;
const ACTIVATED: u32 = 100;
const PREPARING: u32 = 40;
const SETTLE_MSEC: u64 = 100;

#[derive(Debug, Clone, PartialEq)]
struct AccessPoint {
    path: String,
    ssid: String,
    strength: u8,
    secured: bool,
}

#[derive(Debug, Default)]
struct Snapshot {
    running: bool,
    wired_device: Option<String>,
    wired_on: bool,
    wired_state: String,
    wifi_device: Option<String>,
    wifi_on: bool,
    primary: String,
    points: Vec<AccessPoint>,
    active_point: String,
}

type Properties = HashMap<String, glib::Variant>;

pub struct Network {
    center: Weak<ControlCenter>,
    tile: Tile,
    indicator: gtk::Image,
    connection: RefCell<Option<gio::DBusConnection>>,
    snapshot: RefCell<Snapshot>,
    pending: RefCell<Option<glib::SourceId>>,
    reading: RefCell<Option<glib::JoinHandle<()>>>,
    starting: RefCell<Option<glib::JoinHandle<()>>>,
    subscriptions: RefCell<Vec<gio::SignalSubscription>>,
    unwatch: RefCell<Option<Box<dyn FnOnce()>>>,
}

impl Network {
    pub fn new(center: &Rc<ControlCenter>) -> Rc<Self> {
        let network = Rc::new(Self {
            center: Rc::downgrade(center),
            tile: center.add_tile("network-wireless-symbolic", "Wi-Fi"),
            indicator: center.add_indicator(),
            connection: RefCell::default(),
            snapshot: RefCell::default(),
            pending: RefCell::default(),
            reading: RefCell::default(),
            starting: RefCell::default(),
            subscriptions: RefCell::default(),
            unwatch: RefCell::default(),
        });
        let weak = Rc::downgrade(&network);
        network.tile.connect_switched(move |on| {
            if let Some(network) = weak.upgrade() {
                if network.snapshot.borrow().wifi_device.is_some() {
                    network.set_wifi_on(on);
                } else {
                    network.set_wired_on(on);
                }
            }
        });
        // Opening the list looks for networks again.
        let weak = Rc::downgrade(&network);
        network.tile.opener.connect_clicked(move |_| {
            if let Some(network) = weak.upgrade()
                && let Some(device) = network.snapshot.borrow().wifi_device.clone()
            {
                network.call(
                    &device,
                    WIRELESS,
                    "RequestScan",
                    Some((HashMap::<String, glib::Variant>::new(),).to_variant()),
                );
            }
        });
        network.start();
        network
    }

    fn start(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let starting = glib::spawn_future_local(async move {
            let Ok(connection) = gio::bus_get_future(gio::BusType::System).await else {
                return;
            };
            let Some(network) = weak.upgrade() else {
                return;
            };
            // Anything NetworkManager says changed, and devices and networks
            // coming and going.
            let subscriptions = [
                "PropertiesChanged",
                "DeviceAdded",
                "DeviceRemoved",
                "AccessPointAdded",
                "AccessPointRemoved",
                "StateChanged",
            ]
            .into_iter()
            .map(|member| {
                let weak = Rc::downgrade(&network);
                connection.subscribe_to_signal(
                    Some(SERVICE),
                    None,
                    Some(member),
                    None,
                    None,
                    gio::DBusSignalFlags::NONE,
                    move |_| {
                        if let Some(network) = weak.upgrade() {
                            network.read_soon();
                        }
                    },
                )
            })
            .collect();
            network.subscriptions.replace(subscriptions);
            let (appeared, vanished) = (Rc::downgrade(&network), Rc::downgrade(&network));
            let watch = gio::bus_watch_name_on_connection(
                &connection,
                SERVICE,
                gio::BusNameWatcherFlags::NONE,
                move |_, _, _| {
                    if let Some(network) = appeared.upgrade() {
                        network.snapshot.borrow_mut().running = true;
                        network.read_soon();
                    }
                },
                move |_, _| {
                    if let Some(network) = vanished.upgrade() {
                        network.snapshot.borrow_mut().running = false;
                        network.read_soon();
                    }
                },
            );
            network
                .unwatch
                .replace(Some(Box::new(move || gio::bus_unwatch_name(watch))));
            network.connection.replace(Some(connection));
        });
        self.starting.replace(Some(starting));
    }

    fn read_soon(self: &Rc<Self>) {
        if self.pending.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let pending = glib::timeout_add_local_once(Duration::from_millis(SETTLE_MSEC), move || {
            if let Some(network) = weak.upgrade() {
                network.pending.replace(None);
                network.read();
            }
        });
        self.pending.replace(Some(pending));
    }

    fn read(self: &Rc<Self>) {
        let Some(connection) = self.connection.borrow().clone() else {
            return;
        };
        let running = self.snapshot.borrow().running;
        let weak = Rc::downgrade(self);
        // A later read replaces one still going.
        if let Some(reading) = self.reading.take() {
            reading.abort();
        }
        let reading = glib::spawn_future_local(async move {
            let snapshot = if running {
                snapshot(&connection).await
            } else {
                Snapshot::default()
            };
            if let Some(network) = weak.upgrade() {
                network.reading.replace(None);
                network.show(Snapshot {
                    running,
                    ..snapshot
                });
            }
        });
        self.reading.replace(Some(reading));
    }

    fn show(self: &Rc<Self>, snapshot: Snapshot) {
        let wifi = snapshot.wifi_device.is_some();
        let wired = snapshot.wired_device.is_some();
        self.tile.widget.set_visible(wifi || wired);
        self.tile.set_title(if wifi { "Wi-Fi" } else { "Wired" });
        self.tile.set_active(if wifi {
            snapshot.wifi_on
        } else {
            snapshot.wired_on
        });
        let active = snapshot
            .points
            .iter()
            .find(|point| point.path == snapshot.active_point);
        let subtitle = if !wifi {
            snapshot.wired_state.as_str()
        } else if snapshot.primary == "802-3-ethernet" {
            "Wired"
        } else if !snapshot.wifi_on {
            "Off"
        } else {
            active.map_or("Not Connected", |point| point.ssid.as_str())
        };
        self.tile.subtitle.set_text(subtitle);
        self.tile.icon.set_icon_name(Some(if !wifi {
            "network-wired-symbolic"
        } else if snapshot.wifi_on {
            "network-wireless-symbolic"
        } else {
            "network-wireless-disabled-symbolic"
        }));

        let page = &self.tile.page;
        page.clear_choices();
        // The wired connection first, which a click connects or
        // disconnects.
        if wired {
            let choice = page.add_choice(
                Some("network-wired-symbolic"),
                if snapshot.wired_on {
                    &snapshot.wired_state
                } else {
                    "Wired"
                },
                snapshot.wired_on,
            );
            let (weak, on) = (Rc::downgrade(self), snapshot.wired_on);
            choice.connect_clicked(move |_| {
                if let Some(network) = weak.upgrade() {
                    network.set_wired_on(!on);
                }
            });
        }
        if snapshot.wifi_on {
            for point in &snapshot.points {
                let choice = page.add_choice(
                    Some(signal_icon(point.strength)),
                    &point.ssid,
                    point.path == snapshot.active_point,
                );
                let (weak, point) = (Rc::downgrade(self), point.clone());
                choice.connect_clicked(move |_| {
                    if let Some(network) = weak.upgrade() {
                        network.join(point.clone());
                    }
                });
            }
        }

        let icon = if snapshot.primary == "802-3-ethernet" {
            Some("network-wired-symbolic")
        } else if let (true, Some(active)) = (snapshot.primary == "802-11-wireless", active) {
            Some(signal_icon(active.strength))
        } else if snapshot.wifi_on && wifi {
            Some("network-wireless-offline-symbolic")
        } else if wired {
            Some("network-wired-disconnected-symbolic")
        } else {
            None
        };
        if let Some(icon) = icon {
            self.indicator.set_icon_name(Some(icon));
        }
        self.indicator.set_visible(icon.is_some());
        self.snapshot.replace(snapshot);
    }

    fn call(&self, path: &str, interface: &str, method: &str, parameters: Option<glib::Variant>) {
        let Some(connection) = self.connection.borrow().clone() else {
            return;
        };
        let (path, interface, method) = (path.to_owned(), interface.to_owned(), method.to_owned());
        glib::spawn_future_local(async move {
            if let Err(error) = connection
                .call_future(
                    Some(SERVICE),
                    &path,
                    &interface,
                    &method,
                    parameters.as_ref(),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await
            {
                glib::g_warning!(crate::LOG_DOMAIN, "NetworkManager refused: {error}");
            }
        });
    }

    fn set_wired_on(&self, on: bool) {
        let Some(device) = self.snapshot.borrow().wired_device.clone() else {
            return;
        };
        if on {
            self.call(
                PATH,
                MANAGER,
                "ActivateConnection",
                Some((object_path("/"), object_path(&device), object_path("/")).to_variant()),
            );
        } else {
            self.call(&device, DEVICE, "Disconnect", None);
        }
    }

    fn set_wifi_on(&self, on: bool) {
        self.call(
            PATH,
            "org.freedesktop.DBus.Properties",
            "Set",
            Some((MANAGER, "WirelessEnabled", on.to_variant()).to_variant()),
        );
    }

    fn join(self: &Rc<Self>, point: AccessPoint) {
        let (Some(connection), Some(device)) = (
            self.connection.borrow().clone(),
            self.snapshot.borrow().wifi_device.clone(),
        ) else {
            return;
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let saved = saved_connection(&connection, &point.ssid).await;
            let Some(network) = weak.upgrade() else {
                return;
            };
            if let Some(saved) = saved {
                network.call(
                    PATH,
                    MANAGER,
                    "ActivateConnection",
                    Some(
                        (
                            object_path(&saved),
                            object_path(&device),
                            object_path(&point.path),
                        )
                            .to_variant(),
                    ),
                );
            } else if point.secured {
                // Asked once the menu is gone, which would otherwise take the
                // focus back.
                if let Some(center) = network.center.upgrade() {
                    let weak = Rc::downgrade(&network);
                    center.close_then(move || {
                        if let Some(network) = weak.upgrade() {
                            network.ask_password(point);
                        }
                    });
                }
            } else {
                network.add_and_activate(&point, None);
            }
        });
    }

    fn ask_password(self: &Rc<Self>, point: AccessPoint) {
        let dialog = adw::AlertDialog::new(
            Some("Wi-Fi Password"),
            Some(&format!("“{}” needs a password to join.", point.ssid)),
        );
        let entry = gtk::PasswordEntry::builder()
            .show_peek_icon(true)
            .hexpand(true)
            .activates_default(true)
            .build();
        dialog.set_extra_child(Some(&entry));
        dialog.add_responses(&[("cancel", "_Cancel"), ("join", "_Join")]);
        dialog.set_response_appearance("join", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("join"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(self);
        let password = entry.clone();
        dialog.connect_response(Some("join"), move |_, _| {
            if let Some(network) = weak.upgrade() {
                network.add_and_activate(&point, Some(&password.text()));
            }
        });
        dialog.present(None::<&gtk::Widget>);
        dialog.set_focus(Some(&entry));
    }

    fn add_and_activate(&self, point: &AccessPoint, password: Option<&str>) {
        let Some(device) = self.snapshot.borrow().wifi_device.clone() else {
            return;
        };
        let mut connection: HashMap<String, HashMap<String, glib::Variant>> = HashMap::new();
        if let Some(password) = password {
            connection.insert(
                "802-11-wireless-security".to_owned(),
                HashMap::from([
                    ("key-mgmt".to_owned(), "wpa-psk".to_variant()),
                    ("psk".to_owned(), password.to_variant()),
                ]),
            );
        }
        self.call(
            PATH,
            MANAGER,
            "AddAndActivateConnection",
            Some((connection, object_path(&device), object_path(&point.path)).to_variant()),
        );
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.remove();
        }
        for task in [self.reading.take(), self.starting.take()]
            .into_iter()
            .flatten()
        {
            task.abort();
        }
        if let Some(unwatch) = self.unwatch.take() {
            unwatch();
        }
    }
}

fn object_path(path: &str) -> ObjectPath {
    ObjectPath::try_from(path.to_owned()).unwrap_or_else(|_| {
        ObjectPath::try_from("/".to_owned()).expect("the root is an object path")
    })
}

fn signal_icon(strength: u8) -> &'static str {
    match strength {
        81.. => "network-wireless-signal-excellent-symbolic",
        56..=80 => "network-wireless-signal-good-symbolic",
        31..=55 => "network-wireless-signal-ok-symbolic",
        6..=30 => "network-wireless-signal-weak-symbolic",
        _ => "network-wireless-signal-none-symbolic",
    }
}

async fn properties(connection: &gio::DBusConnection, path: &str, interface: &str) -> Properties {
    connection
        .call_future(
            Some(SERVICE),
            path,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&(interface,).to_variant()),
            Some(glib::VariantTy::new("(a{sv})").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
        .ok()
        .and_then(|reply| reply.get::<(Properties,)>())
        .map(|(properties,)| properties)
        .unwrap_or_default()
}

fn get<T: glib::variant::FromVariant>(properties: &Properties, key: &str) -> Option<T> {
    properties.get(key)?.get()
}

fn path_of(properties: &Properties, key: &str) -> String {
    get::<ObjectPath>(properties, key)
        .map_or_else(|| "/".to_owned(), |path| path.as_str().to_owned())
}

fn paths_of(properties: &Properties, key: &str) -> Vec<String> {
    get::<Vec<ObjectPath>>(properties, key)
        .unwrap_or_default()
        .iter()
        .map(|path| path.as_str().to_owned())
        .collect()
}

async fn snapshot(connection: &gio::DBusConnection) -> Snapshot {
    let manager = properties(connection, PATH, MANAGER).await;
    let mut snapshot = Snapshot {
        wired_state: "Disconnected".to_owned(),
        wifi_on: get(&manager, "WirelessEnabled").unwrap_or(false),
        primary: get(&manager, "PrimaryConnectionType").unwrap_or_default(),
        ..Snapshot::default()
    };
    let mut points = Vec::new();
    for path in paths_of(&manager, "Devices") {
        let device = properties(connection, &path, DEVICE).await;
        let kind: u32 = get(&device, "DeviceType").unwrap_or(0);
        let state: u32 = get(&device, "State").unwrap_or(0);
        if kind == ETHERNET
            && snapshot.wired_device.is_none()
            && get(&device, "Managed").unwrap_or(false)
        {
            snapshot.wired_on = state == ACTIVATED;
            if state == ACTIVATED {
                let active =
                    properties(connection, &path_of(&device, "ActiveConnection"), ACTIVE).await;
                snapshot.wired_state = get(&active, "Id").unwrap_or_default();
            } else if state >= PREPARING {
                "Connecting".clone_into(&mut snapshot.wired_state);
            }
            snapshot.wired_device = Some(path);
        } else if kind == WIFI && snapshot.wifi_device.is_none() {
            let wireless = properties(connection, &path, WIRELESS).await;
            snapshot.active_point = path_of(&wireless, "ActiveAccessPoint");
            for point_path in paths_of(&wireless, "AccessPoints") {
                let point = properties(connection, &point_path, ACCESS_POINT).await;
                let Some(ssid) = get::<Vec<u8>>(&point, "Ssid") else {
                    continue;
                };
                let flag = |key: &str| get::<u32>(&point, key).unwrap_or(0);
                points.push(AccessPoint {
                    path: point_path,
                    ssid: String::from_utf8_lossy(&ssid).into_owned(),
                    strength: get(&point, "Strength").unwrap_or(0),
                    secured: flag("Flags") & 1 != 0
                        || flag("WpaFlags") != 0
                        || flag("RsnFlags") != 0,
                });
            }
            snapshot.wifi_device = Some(path);
        }
    }
    points.sort_by(|a, b| {
        let active = |point: &AccessPoint| point.path == snapshot.active_point;
        active(b).cmp(&active(a)).then(b.strength.cmp(&a.strength))
    });
    for point in points {
        if !point.ssid.is_empty() && !snapshot.points.iter().any(|seen| seen.ssid == point.ssid) {
            snapshot.points.push(point);
        }
    }
    snapshot
}

async fn saved_connection(connection: &gio::DBusConnection, ssid: &str) -> Option<String> {
    let (paths,) = connection
        .call_future(
            Some(SERVICE),
            SETTINGS_PATH,
            SETTINGS,
            "ListConnections",
            None,
            Some(glib::VariantTy::new("(ao)").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
        .ok()?
        .get::<(Vec<ObjectPath>,)>()?;
    for path in paths {
        let Ok(reply) = connection
            .call_future(
                Some(SERVICE),
                path.as_str(),
                CONNECTION,
                "GetSettings",
                None,
                Some(glib::VariantTy::new("(a{sa{sv}})").expect("a type")),
                gio::DBusCallFlags::NONE,
                -1,
            )
            .await
        else {
            continue;
        };
        let saved = reply
            .get::<(HashMap<String, Properties>,)>()
            .and_then(|(settings,)| get::<Vec<u8>>(settings.get("802-11-wireless")?, "ssid"));
        if saved.as_deref() == Some(ssid.as_bytes()) {
            return Some(path.as_str().to_owned());
        }
    }
    None
}
