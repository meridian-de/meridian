//! The network in the Control Center and the bar, from `NetworkManager`
//! over D-Bus: one tile, for a link other than Wi-Fi (a cable, a phone's
//! over USB or Bluetooth, a mobile modem) while it is the one in use or
//! there is no Wi-Fi device, and for Wi-Fi otherwise, whose page has, in
//! sections, every such link, the VPNs set up, Tailscale and its exit
//! nodes, and Wi-Fi with the networks in reach to join, switched on and off
//! there while the tile is for a link; and an icon for the connection in
//! use, with another while the traffic leaves through a VPN or an exit
//! node. What `NetworkManager` says is read in the background, once
//! for any number of changes close together.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
    time::Duration,
};

use adw::prelude::*;
use glib::variant::ObjectPath;
use meridian_i18n::{gettext, gettext_f};
use meridian_tailscale::Tailnet;

use super::{ControlCenter, parts::Tile};
use crate::{
    menu,
    question::{Answer, Question},
    symbol,
};

const SERVICE: &str = "org.freedesktop.NetworkManager";
const PATH: &str = "/org/freedesktop/NetworkManager";
const MANAGER: &str = "org.freedesktop.NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const BLUETOOTH: &str = "org.freedesktop.NetworkManager.Device.Bluetooth";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const ETHERNET: u32 = 1;
const WIFI: u32 = 2;
const BLUETOOTH_DEVICE: u32 = 5;
const MODEM: u32 = 8;
const UNAVAILABLE: u32 = 20;
const PREPARING: u32 = 40;
const ACTIVATED: u32 = 100;
const DEACTIVATING: u32 = 110;
const WIRED_TYPES: [&str; 5] = ["802-3-ethernet", "bond", "bridge", "vlan", "pppoe"];
const VPN_TYPES: [&str; 2] = ["vpn", "wireguard"];
const CONNECTION_ACTIVATING: u32 = 1;
const CONNECTION_ACTIVATED: u32 = 2;
const SETTLE_MSEC: u64 = 100;

#[derive(Debug, Clone, PartialEq)]
struct AccessPoint {
    path: String,
    ssid: String,
    strength: u8,
    secured: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Link {
    path: String,
    kind: LinkKind,
    state: u32,
    connection: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum LinkKind {
    Ethernet,
    UsbEthernet,
    Bluetooth(String),
    Mobile,
}

impl Link {
    fn wired(&self) -> bool {
        matches!(self.kind, LinkKind::Ethernet | LinkKind::UsbEthernet)
    }

    fn on(&self) -> bool {
        self.state == ACTIVATED
    }

    fn coming_up(&self) -> bool {
        coming_up(self.state)
    }

    fn title(&self) -> String {
        match &self.kind {
            LinkKind::Ethernet => gettext("Wired"),
            LinkKind::UsbEthernet => gettext("USB Ethernet"),
            LinkKind::Bluetooth(name) => name.clone(),
            LinkKind::Mobile => gettext("Mobile Broadband"),
        }
    }

    fn icon(&self) -> &'static str {
        match self.kind {
            LinkKind::Ethernet | LinkKind::UsbEthernet => "network-wired-symbolic",
            LinkKind::Bluetooth(_) => "bluetooth-active-symbolic",
            LinkKind::Mobile => "network-cellular-connected-symbolic",
        }
    }

    fn status(&self) -> String {
        match (self.state, &self.connection) {
            (ACTIVATED, Some(connection)) => connection.clone(),
            (ACTIVATED, None) => gettext("Connected"),
            _ if self.coming_up() => gettext("Connecting"),
            (DEACTIVATING, _) => gettext("Disconnecting"),
            (..=UNAVAILABLE, _) if self.kind == LinkKind::Ethernet => gettext("Cable Unplugged"),
            (..=UNAVAILABLE, _) => gettext("Unavailable"),
            _ => gettext("Disconnected"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Vpn {
    path: String,
    name: String,
    active: Option<(String, u32)>,
}

impl Vpn {
    fn up(&self) -> bool {
        matches!(self.active, Some((_, CONNECTION_ACTIVATED)))
    }
}

fn coming_up(state: u32) -> bool {
    (PREPARING..ACTIVATED).contains(&state)
}

fn rank(state: u32) -> u8 {
    match state {
        ACTIVATED => 3,
        _ if coming_up(state) => 2,
        _ if state > UNAVAILABLE => 1,
        _ => 0,
    }
}

fn chosen(links: &[Link]) -> Option<&Link> {
    links.iter().rev().max_by_key(|link| rank(link.state))
}

#[derive(Debug, Default)]
struct Snapshot {
    running: bool,
    links: Vec<Link>,
    wifi_device: Option<String>,
    wifi_on: bool,
    wifi_coming_up: bool,
    primary: String,
    points: Vec<AccessPoint>,
    active_point: String,
    vpns: Vec<Vpn>,
    tunnel_up: bool,
    tailnet: Option<Tailnet>,
}

type Properties = HashMap<String, glib::Variant>;

pub struct Network {
    center: Weak<ControlCenter>,
    tile: Tile,
    indicator: symbol::Symbol,
    vpn_indicator: symbol::Symbol,
    settings_page: Rc<Cell<&'static str>>,
    connection: RefCell<Option<gio::DBusConnection>>,
    snapshot: RefCell<Snapshot>,
    vpn_asked: Cell<(bool, bool)>,
    pending: RefCell<Option<glib::SourceId>>,
    reading: RefCell<Option<glib::JoinHandle<()>>>,
    starting: RefCell<Option<glib::JoinHandle<()>>>,
    tailscale: RefCell<Option<Rc<meridian_tailscale::Watch>>>,
    subscriptions: RefCell<Vec<gio::SignalSubscription>>,
    unwatch: RefCell<Option<Box<dyn FnOnce()>>>,
}

impl Network {
    pub fn new(center: &Rc<ControlCenter>) -> Rc<Self> {
        let settings_page = Rc::new(Cell::new("wifi"));
        let held = Rc::clone(&settings_page);
        let network = Rc::new(Self {
            center: Rc::downgrade(center),
            tile: center.add_tile(
                "network",
                "network-wireless-symbolic",
                &gettext("Wi-Fi"),
                move || held.get(),
            ),
            indicator: center.add_indicator(),
            vpn_indicator: center.add_indicator(),
            settings_page,
            connection: RefCell::default(),
            snapshot: RefCell::default(),
            vpn_asked: Cell::new((false, false)),
            pending: RefCell::default(),
            reading: RefCell::default(),
            starting: RefCell::default(),
            tailscale: RefCell::default(),
            subscriptions: RefCell::default(),
            unwatch: RefCell::default(),
        });
        let weak = Rc::downgrade(&network);
        network.tile.connect_switched(move |on| {
            if let Some(network) = weak.upgrade() {
                let link = link_shown(&network.snapshot.borrow()).cloned();
                match link {
                    Some(link) => network.set_link_on(&link, on),
                    None => network.set_wifi_on(on),
                }
            }
        });
        network.tile.page.title.set_text(&gettext("Network"));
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
        let weak = Rc::downgrade(&network);
        network
            .tailscale
            .replace(Some(meridian_tailscale::Watch::start(move || {
                if let Some(network) = weak.upgrade() {
                    network.read_soon();
                }
            })));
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
                "NewConnection",
                "ConnectionRemoved",
                "Updated",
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
            let tailnet = meridian_tailscale::read().await;
            if let Some(network) = weak.upgrade() {
                network.reading.replace(None);
                network.show(Snapshot {
                    running,
                    tailnet,
                    ..snapshot
                });
            }
        });
        self.reading.replace(Some(reading));
    }

    fn show(self: &Rc<Self>, snapshot: Snapshot) {
        let wifi = snapshot.wifi_device.is_some();
        let link_shown = link_shown(&snapshot);
        self.tile
            .widget
            .set_visible(wifi || !snapshot.links.is_empty());
        self.tile
            .title
            .set_text(&link_shown.map_or_else(|| gettext("Wi-Fi"), Link::title));
        self.tile
            .set_active(link_shown.map_or(snapshot.wifi_on, Link::on));
        self.settings_page.set(if link_shown.is_some() {
            "network"
        } else {
            "wifi"
        });
        let active = snapshot
            .points
            .iter()
            .find(|point| point.path == snapshot.active_point);
        let subtitle = if let Some(link) = link_shown {
            link.status()
        } else if !snapshot.wifi_on {
            gettext("Off")
        } else {
            active.map_or_else(|| gettext("Not Connected"), |point| point.ssid.clone())
        };
        let exiting = snapshot.tailnet.as_ref().is_some_and(Tailnet::exiting);
        if snapshot.tunnel_up {
            self.tile.subtitle.set_text(&format!("{subtitle} · VPN"));
        } else if exiting {
            self.tile
                .subtitle
                .set_text(&format!("{subtitle} · Tailscale"));
        } else {
            self.tile.subtitle.set_text(&subtitle);
        }
        symbol::replace(
            &self.tile.icon,
            if let Some(link) = link_shown {
                link.icon()
            } else if snapshot.wifi_on {
                "network-wireless-symbolic"
            } else {
                "network-wireless-disabled-symbolic"
            },
        );
        symbol::pulse(
            &self.tile.icon,
            link_shown.map_or(snapshot.wifi_coming_up, Link::coming_up),
        );

        self.tile.page.clear_choices();
        let (wired, mobile): (Vec<&Link>, Vec<&Link>) =
            snapshot.links.iter().partition(|link| link.wired());
        for (heading, links) in [(gettext("Wired"), wired), (gettext("Mobile"), mobile)] {
            self.show_links(&heading, &links);
        }
        self.show_vpns(&snapshot);
        if wifi {
            self.show_wifi(&snapshot, link_shown.is_some());
        }

        let icon = primary_icon(&snapshot.primary).or_else(|| {
            if let (true, Some(active)) = (snapshot.primary == "802-11-wireless", active) {
                Some(signal_icon(active.strength))
            } else if snapshot.wifi_on && wifi {
                Some("network-wireless-offline-symbolic")
            } else if !snapshot.links.is_empty() {
                Some("network-wired-disconnected-symbolic")
            } else {
                None
            }
        });
        if let Some(icon) = icon {
            symbol::replace(&self.indicator, icon);
        }
        self.indicator.set_visible(icon.is_some());
        // With nothing up yet, it stands for what is coming up.
        let up = primary_icon(&snapshot.primary).is_some()
            || (snapshot.primary == "802-11-wireless" && active.is_some());
        symbol::pulse(
            &self.indicator,
            !up && (snapshot.wifi_coming_up || snapshot.links.iter().any(Link::coming_up)),
        );
        self.snapshot.replace(snapshot);
    }

    fn show_links(self: &Rc<Self>, heading: &str, links: &[&Link]) {
        if links.is_empty() {
            return;
        }
        let page = &self.tile.page;
        page.add_heading(heading);
        for &link in links {
            let label = if link.on() {
                link.status()
            } else {
                link.title()
            };
            let choice = page.add_choice(Some(link.icon()), &label, link.on());
            let (weak, link) = (Rc::downgrade(self), link.clone());
            choice.connect_clicked(move |_| {
                if let Some(network) = weak.upgrade() {
                    network.set_link_on(&link, !link.on());
                }
            });
        }
    }

    fn show_wifi(self: &Rc<Self>, snapshot: &Snapshot, switched: bool) {
        let page = &self.tile.page;
        let heading = page.add_heading(&gettext("Wi-Fi"));
        if switched {
            let switch = gtk::Switch::builder()
                .active(snapshot.wifi_on)
                .valign(gtk::Align::Center)
                .tooltip_text(gettext("Wi-Fi"))
                .build();
            let weak = Rc::downgrade(self);
            switch.connect_active_notify(move |switch| {
                if let Some(network) = weak.upgrade() {
                    network.set_wifi_on(switch.is_active());
                }
            });
            if let Some(center) = self.center.upgrade() {
                menu::glass_tooltips(&center.shell.glass, switch.upcast_ref());
            }
            heading.append(&switch);
        }
        if !snapshot.wifi_on {
            return;
        }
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

    fn show_vpns(self: &Rc<Self>, snapshot: &Snapshot) {
        if !snapshot.vpns.is_empty() || snapshot.tailnet.is_some() {
            self.tile.page.add_heading(&gettext("VPN"));
        }
        for vpn in &snapshot.vpns {
            let choice = self.tile.page.add_choice(
                Some("network-vpn-symbolic"),
                &vpn.name,
                vpn.active.is_some(),
            );
            let (weak, path) = (Rc::downgrade(self), vpn.path.clone());
            choice.connect_clicked(move |_| {
                if let Some(network) = weak.upgrade() {
                    network.switch_vpn(&path);
                }
            });
        }
        if let Some(tailnet) = &snapshot.tailnet {
            self.show_tailnet(tailnet);
        }
        let exiting = snapshot.tailnet.as_ref().is_some_and(Tailnet::exiting);
        if snapshot.tunnel_up {
            symbol::replace(&self.vpn_indicator, "network-vpn-symbolic");
        } else if exiting {
            symbol::replace(&self.vpn_indicator, "network-mesh-symbolic");
        }
        self.vpn_indicator
            .set_visible(snapshot.tunnel_up || exiting);
    }

    fn show_tailnet(self: &Rc<Self>, tailnet: &Tailnet) {
        let page = &self.tile.page;
        let running = tailnet.running();
        let choice = page.add_choice(Some("network-mesh-symbolic"), "Tailscale", running);
        let weak = Rc::downgrade(self);
        let operator = tailnet.operator;
        choice.connect_clicked(move |_| {
            if let Some(network) = weak.upgrade() {
                network.switch_tailnet(operator, async move {
                    meridian_tailscale::set_running(!running).await
                });
            }
        });
        if !running {
            return;
        }
        let offered: Vec<_> = tailnet
            .exit_nodes
            .iter()
            .filter(|node| node.online || tailnet.exit_node.as_ref() == Some(&node.id))
            .collect();
        if offered.is_empty() {
            return;
        }
        page.add_heading(&gettext("Exit Node"));
        let choices = std::iter::once((None, gettext("None"))).chain(
            offered
                .iter()
                .map(|node| (Some(node.id.clone()), node.name.clone())),
        );
        for (id, name) in choices {
            let choice = page.add_choice(None, &name, tailnet.exit_node == id);
            let weak = Rc::downgrade(self);
            choice.connect_clicked(move |_| {
                if let Some(network) = weak.upgrade() {
                    let id = id.clone();
                    network.switch_tailnet(operator, async move {
                        meridian_tailscale::use_exit_node(id.as_deref()).await
                    });
                }
            });
        }
    }

    /// Asks `tailscaled` for `switched` as the operator, and opens the page
    /// of Settings that tells how to become it otherwise, or once refused.
    fn switch_tailnet(
        self: &Rc<Self>,
        operator: bool,
        switched: impl Future<Output = Result<(), meridian_tailscale::Error>> + 'static,
    ) {
        let weak = Rc::downgrade(self);
        let refused = move || {
            if let Some(center) = weak.upgrade().and_then(|network| network.center.upgrade()) {
                center.open_settings("network");
            }
        };
        if !operator {
            refused();
            return;
        }
        glib::spawn_future_local(async move {
            if let Err(error) = switched.await {
                tracing::warn!("{error}");
                if matches!(
                    error,
                    meridian_tailscale::Error::Refused { status: 403, .. }
                ) {
                    refused();
                }
            }
        });
    }

    fn switch_vpn(self: &Rc<Self>, path: &str) {
        let vpn = (self.snapshot.borrow().vpns.iter())
            .find(|vpn| vpn.path == path)
            .cloned();
        let Some(vpn) = vpn else {
            return;
        };
        let asked = self.vpn_asked.get().0;
        if vpn.active.is_none() && asked {
            self.vpn_asked.set((true, true));
        } else {
            self.set_vpn_on(&vpn, vpn.active.is_none());
        }
    }

    fn set_vpn_on(self: &Rc<Self>, vpn: &Vpn, on: bool) {
        if on {
            let Some(connection) = self.connection.borrow().clone() else {
                return;
            };
            let (weak, path) = (Rc::downgrade(self), vpn.path.clone());
            let parameters = (object_path(&path), object_path("/"), object_path("/")).to_variant();
            self.vpn_asked.set((true, false));
            glib::spawn_future_local(async move {
                let reply = connection
                    .call_future(
                        Some(SERVICE),
                        PATH,
                        MANAGER,
                        "ActivateConnection",
                        Some(&parameters),
                        None,
                        gio::DBusCallFlags::NONE,
                        -1,
                    )
                    .await;
                let Some(network) = weak.upgrade() else {
                    return;
                };
                let (_, turned_off) = network.vpn_asked.replace((false, false));
                let active = match reply {
                    Ok(reply) => reply.get::<(ObjectPath,)>(),
                    Err(error) => {
                        tracing::warn!("NetworkManager refused: {error}");
                        return;
                    }
                };
                let Some((active,)) = active else {
                    return;
                };
                // Turned off before NetworkManager answered, it goes down
                // again; else it is known as coming up at once, for turning
                // it off before NetworkManager tells of it.
                if turned_off {
                    network.call(
                        PATH,
                        MANAGER,
                        "DeactivateConnection",
                        Some((active,).to_variant()),
                    );
                } else if let Some(vpn) = network
                    .snapshot
                    .borrow_mut()
                    .vpns
                    .iter_mut()
                    .find(|vpn| vpn.path == path && vpn.active.is_none())
                {
                    vpn.active = Some((active.to_string(), CONNECTION_ACTIVATING));
                }
            });
        } else if let Some((active, _)) = &vpn.active {
            self.call(
                PATH,
                MANAGER,
                "DeactivateConnection",
                Some((object_path(active),).to_variant()),
            );
        }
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
                tracing::warn!("NetworkManager refused: {error}");
            }
        });
    }

    fn set_link_on(&self, link: &Link, on: bool) {
        if on {
            self.call(
                PATH,
                MANAGER,
                "ActivateConnection",
                Some((object_path("/"), object_path(&link.path), object_path("/")).to_variant()),
            );
        } else {
            self.call(&link.path, DEVICE, "Disconnect", None);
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
        let Some(center) = self.center.upgrade() else {
            return;
        };
        let entry = gtk::PasswordEntry::builder()
            .show_peek_icon(true)
            .hexpand(true)
            .activates_default(true)
            .build();
        let question = Question {
            heading: gettext("Wi-Fi Password"),
            body: gettext_f(
                "“{network}” needs a password to join.",
                &[("network", &point.ssid)],
            ),
            answer: gettext("_Join"),
            kind: Answer::Suggested,
            answer_by_default: true,
            extra: Some(entry.clone().upcast()),
        };
        let weak = Rc::downgrade(self);
        question.ask(&center.shell, move || {
            if let Some(network) = weak.upgrade() {
                network.add_and_activate(&point, Some(&entry.text()));
            }
        });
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

fn link_shown(snapshot: &Snapshot) -> Option<&Link> {
    let link = chosen(&snapshot.links)?;
    let in_use = link.on() && snapshot.primary != "802-11-wireless";
    (in_use || snapshot.wifi_device.is_none()).then_some(link)
}

fn primary_icon(primary: &str) -> Option<&'static str> {
    match primary {
        wired if WIRED_TYPES.contains(&wired) => Some("network-wired-symbolic"),
        "bluetooth" => Some("bluetooth-active-symbolic"),
        "gsm" | "cdma" => Some("network-cellular-connected-symbolic"),
        "vpn" | "wireguard" => Some("network-vpn-symbolic"),
        _ => None,
    }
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
        wifi_on: get(&manager, "WirelessEnabled").unwrap_or(false),
        primary: get(&manager, "PrimaryConnectionType").unwrap_or_default(),
        ..Snapshot::default()
    };
    // Of more than one Wi-Fi device, the one in use, else one that can be.
    let mut wifi: Option<(String, u32)> = None;
    for path in paths_of(&manager, "Devices") {
        let device = properties(connection, &path, DEVICE).await;
        if !get(&device, "Managed").unwrap_or(false) {
            continue;
        }
        let state: u32 = get(&device, "State").unwrap_or(0);
        let kind = match get::<u32>(&device, "DeviceType").unwrap_or(0) {
            WIFI => {
                if wifi
                    .as_ref()
                    .is_none_or(|&(_, best)| rank(state) > rank(best))
                {
                    wifi = Some((path, state));
                }
                continue;
            }
            ETHERNET if get::<String>(&device, "Udi").is_some_and(|udi| udi.contains("/usb")) => {
                LinkKind::UsbEthernet
            }
            ETHERNET => LinkKind::Ethernet,
            BLUETOOTH_DEVICE => {
                let bluetooth = properties(connection, &path, BLUETOOTH).await;
                LinkKind::Bluetooth(
                    get::<String>(&bluetooth, "Name")
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| gettext("Bluetooth Tethering")),
                )
            }
            MODEM => LinkKind::Mobile,
            _ => continue,
        };
        let connection = if state == ACTIVATED {
            let active =
                properties(connection, &path_of(&device, "ActiveConnection"), ACTIVE).await;
            get(&active, "Id")
        } else {
            None
        };
        snapshot.links.push(Link {
            path,
            kind,
            state,
            connection,
        });
    }
    let mut points = Vec::new();
    if let Some((path, state)) = wifi {
        snapshot.wifi_coming_up = coming_up(state);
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
                secured: flag("Flags") & 1 != 0 || flag("WpaFlags") != 0 || flag("RsnFlags") != 0,
            });
        }
        snapshot.wifi_device = Some(path);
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
    (snapshot.vpns, snapshot.tunnel_up) =
        vpns(connection, &paths_of(&manager, "ActiveConnections")).await;
    snapshot
}

async fn vpns(connection: &gio::DBusConnection, actives: &[String]) -> (Vec<Vpn>, bool) {
    let mut up = HashMap::new();
    let mut tunnel_up = false;
    for active in actives {
        let properties = properties(connection, active, ACTIVE).await;
        let kind: String = get(&properties, "Type").unwrap_or_default();
        tunnel_up |= get::<u32>(&properties, "State") == Some(CONNECTION_ACTIVATED)
            && (get(&properties, "Vpn").unwrap_or(false) || VPN_TYPES.contains(&kind.as_str()));
        up.insert(
            path_of(&properties, "Connection"),
            (
                active.clone(),
                get::<u32>(&properties, "State").unwrap_or(0),
            ),
        );
    }
    let mut vpns: Vec<Vpn> = saved_connections(connection)
        .await
        .into_iter()
        .filter_map(|(path, settings)| {
            let about = settings.get("connection")?;
            let kind: String = get(about, "type")?;
            VPN_TYPES.contains(&kind.as_str()).then(|| Vpn {
                name: get(about, "id").unwrap_or_else(|| "VPN".to_owned()),
                active: up.remove(&path),
                path,
            })
        })
        .collect();
    vpns.sort_by(|a, b| a.name.cmp(&b.name));
    tunnel_up |= vpns.iter().any(Vpn::up);
    (vpns, tunnel_up)
}

async fn saved_connections(
    connection: &gio::DBusConnection,
) -> Vec<(String, HashMap<String, Properties>)> {
    let Some((paths,)) = connection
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
        .ok()
        .and_then(|reply| reply.get::<(Vec<ObjectPath>,)>())
    else {
        return Vec::new();
    };
    let mut saved = Vec::new();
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
        if let Some((settings,)) = reply.get::<(HashMap<String, Properties>,)>() {
            saved.push((path.as_str().to_owned(), settings));
        }
    }
    saved
}

async fn saved_connection(connection: &gio::DBusConnection, ssid: &str) -> Option<String> {
    saved_connections(connection)
        .await
        .into_iter()
        .find(|(_, settings)| {
            settings
                .get("802-11-wireless")
                .and_then(|wireless| get::<Vec<u8>>(wireless, "ssid"))
                .as_deref()
                == Some(ssid.as_bytes())
        })
        .map(|(path, _)| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(path: &str, kind: LinkKind, state: u32) -> Link {
        Link {
            path: path.to_owned(),
            kind,
            state,
            connection: (state == ACTIVATED).then(|| format!("{path} connection")),
        }
    }

    #[test]
    fn a_phone_on_usb_is_shown_past_a_port_with_no_cable() {
        let links = [
            link("port", LinkKind::Ethernet, UNAVAILABLE),
            link("phone", LinkKind::UsbEthernet, ACTIVATED),
        ];
        assert_eq!(chosen(&links).map(|link| link.path.as_str()), Some("phone"));
        let snapshot = Snapshot {
            links: links.into(),
            wifi_device: Some("wifi".to_owned()),
            primary: "802-3-ethernet".to_owned(),
            ..Snapshot::default()
        };
        let shown = link_shown(&snapshot).expect("a link for the tile");
        assert_eq!(
            (shown.title(), shown.status()),
            ("USB Ethernet".to_owned(), "phone connection".to_owned())
        );
    }

    #[test]
    fn a_link_coming_up_goes_before_one_that_only_could() {
        let links = [
            link("first", LinkKind::Ethernet, 30),
            link("second", LinkKind::Mobile, 70),
        ];
        assert_eq!(
            chosen(&links).map(|link| link.path.as_str()),
            Some("second")
        );
        let links = [
            link("first", LinkKind::Ethernet, 30),
            link("second", LinkKind::Ethernet, 30),
        ];
        assert_eq!(chosen(&links).map(|link| link.path.as_str()), Some("first"));
    }

    #[test]
    fn wifi_keeps_the_tile_while_it_is_what_is_used() {
        let snapshot = Snapshot {
            links: vec![link(
                "phone",
                LinkKind::Bluetooth("Phone".to_owned()),
                ACTIVATED,
            )],
            wifi_device: Some("wifi".to_owned()),
            primary: "802-11-wireless".to_owned(),
            ..Snapshot::default()
        };
        assert!(link_shown(&snapshot).is_none());
        let snapshot = Snapshot {
            primary: "bluetooth".to_owned(),
            ..snapshot
        };
        assert_eq!(
            link_shown(&snapshot).map(Link::title).as_deref(),
            Some("Phone")
        );
    }

    #[test]
    fn the_icon_follows_what_the_connection_in_use_goes_over() {
        assert_eq!(primary_icon("bridge"), Some("network-wired-symbolic"));
        assert_eq!(primary_icon("bluetooth"), Some("bluetooth-active-symbolic"));
        assert_eq!(
            primary_icon("gsm"),
            Some("network-cellular-connected-symbolic")
        );
        assert_eq!(primary_icon("wireguard"), Some("network-vpn-symbolic"));
        assert_eq!(primary_icon("802-11-wireless"), None);
    }

    #[test]
    fn a_port_with_no_cable_says_so() {
        assert_eq!(
            link("port", LinkKind::Ethernet, UNAVAILABLE).status(),
            "Cable Unplugged"
        );
        assert_eq!(
            link("modem", LinkKind::Mobile, UNAVAILABLE).status(),
            "Unavailable"
        );
        assert_eq!(
            link("port", LinkKind::Ethernet, 30).status(),
            "Disconnected"
        );
    }
}
