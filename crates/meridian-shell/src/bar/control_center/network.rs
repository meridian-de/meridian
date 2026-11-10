//! The network on the card and the bar, from `NetworkManager` over D-Bus:
//! one tile, for a link other than Wi-Fi (a cable, a phone's over USB or
//! Bluetooth, a mobile modem) while it is the one in use or there is no
//! Wi-Fi device, and for Wi-Fi otherwise, whose page has, in sections,
//! every such link, the VPNs set up, Tailscale and its exit nodes, and
//! Wi-Fi with the networks in reach to join, switched on and off there
//! while the tile is for a link; and an icon for the connection in use,
//! with another while the traffic leaves through a VPN or an exit node.
//! A modem `ModemManager` tells of has its signal's bars there too, with
//! the letters of what it reaches its network over while it carries data.
//! Such a modem has a tile of its own (`mobile`) and is no link here.
//! What `NetworkManager` says is read in the background, once for any
//! number of changes close together.

mod mobile;
mod sim_lock;

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

use gio::prelude::*;
use glib::variant::ObjectPath;
use meridian_i18n::{gettext, gettext_f};
use meridian_modem::{Modem, State, Technology};
use meridian_tailscale::Tailnet;
use meridian_toolkit::{Align, Sender, Timer, View, label, row, style::Style, switch, symbol};

use super::{
    Event, Page,
    controls::{Switchable, switch_tile},
    parts::{choice, heading, page},
};
use crate::{
    apps,
    bar::{Bars, Message, applets::ICON},
    control_center::layout::Size,
    question::{Answer, Question, Typed},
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
const MOBILE_TYPES: [&str; 2] = ["gsm", "cdma"];
const VPN_TYPES: [&str; 2] = ["vpn", "wireguard"];
const CONNECTION_ACTIVATING: u32 = 1;
const CONNECTION_ACTIVATED: u32 = 2;
const SETTLE_MSEC: u64 = 100;
/// The least strength for each bar of the signal, and how far past a step
/// it goes before the bars shown change, so a signal hovering at one does
/// not keep changing the icon.
const SIGNAL_STEPS: [u8; 4] = [6, 31, 56, 81];
const SIGNAL_MARGIN: u8 = 5;
const SIGNAL_ICONS: [&str; 5] = [
    "network-wireless-signal-none-symbolic",
    "network-wireless-signal-weak-symbolic",
    "network-wireless-signal-ok-symbolic",
    "network-wireless-signal-good-symbolic",
    "network-wireless-signal-excellent-symbolic",
];
const MOBILE_SIGNAL_ICONS: [&str; 5] = [
    "network-cellular-signal-none-symbolic",
    "network-cellular-signal-weak-symbolic",
    "network-cellular-signal-ok-symbolic",
    "network-cellular-signal-good-symbolic",
    "network-cellular-signal-excellent-symbolic",
];
/// The letters before a modem's bars, small so that they take little of
/// the bar, and how far they are from the bars.
const LETTERS_FONT: &str = "Adwaita Sans Bold 7";
const LETTERS_SPACING: f32 = 1.0;

#[derive(Debug, Clone, PartialEq)]
pub(in crate::bar) struct AccessPoint {
    path: String,
    ssid: String,
    strength: u8,
    bars: usize,
    secured: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Link {
    path: String,
    kind: LinkKind,
    state: u32,
    connection: Option<String>,
    udi: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(in crate::bar) struct Mobile {
    modem: Modem,
    bars: usize,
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

#[derive(Debug, Clone, Default)]
pub(in crate::bar) struct Snapshot {
    running: bool,
    read: bool,
    links: Vec<Link>,
    modem_links: Vec<Link>,
    gsm: Vec<mobile::Gsm>,
    wifi_device: Option<String>,
    wifi_on: bool,
    wifi_coming_up: bool,
    primary: String,
    points: Vec<AccessPoint>,
    in_reach: Vec<AccessPoint>,
    active_point: String,
    vpns: Vec<Vpn>,
    tunnel_up: bool,
    tailnet: Option<Tailnet>,
}

type Properties = HashMap<String, glib::Variant>;
#[derive(Clone)]
pub(in crate::bar) enum Heard {
    Connected(gio::DBusConnection),
    Running(bool),
    Changed,
    Modems(Vec<Modem>),
    Mobile(mobile::Heard),
    SimLock(sim_lock::Heard),
    Strength(String, u8),
    Settled,
    Read(Box<Snapshot>),
    Switch,
    WifiSwitch,
    Link(String),
    Vpn(String),
    VpnAsked(String, Option<String>),
    Tailscale,
    ExitNode(Option<String>),
    Refused,
    Join(String),
    Saved(AccessPoint, Option<String>),
    Open,
}

pub(super) struct Network {
    connection: Option<gio::DBusConnection>,
    snapshot: Snapshot,
    modems: Vec<Mobile>,
    switched: Option<bool>,
    data_switched: Option<bool>,
    set_up: HashSet<String>,
    sim_lock: sim_lock::SimLock,
    vpn_asked: Option<bool>,
    settling: Option<Timer>,
    reading: Option<glib::JoinHandle<()>>,
    starting: glib::JoinHandle<()>,
    #[expect(
        dead_code,
        reason = "held for its drop, which stops following Tailscale"
    )]
    tailscale: Rc<meridian_tailscale::Watch>,
    modem_watch: Option<Rc<meridian_modem::Watch>>,
    subscriptions: Vec<gio::SignalSubscription>,
    unwatch: Option<Box<dyn FnOnce()>>,
}

fn heard(heard: Heard) -> Message {
    Message::Center(Event::Network(heard))
}

impl Network {
    pub(super) fn new(sender: &Sender<Message>) -> Self {
        let reached = sender.clone();
        let starting = glib::spawn_future_local(async move {
            if let Ok(connection) = gio::bus_get_future(gio::BusType::System).await {
                reached.send(heard(Heard::Connected(connection)));
            }
        });
        let changed = sender.clone();
        Self {
            connection: None,
            snapshot: Snapshot::default(),
            modems: Vec::new(),
            switched: None,
            data_switched: None,
            set_up: HashSet::new(),
            sim_lock: sim_lock::SimLock::default(),
            vpn_asked: None,
            settling: None,
            reading: None,
            starting,
            tailscale: meridian_tailscale::Watch::start(move || {
                changed.send(heard(Heard::Changed));
            }),
            modem_watch: None,
            subscriptions: Vec::new(),
            unwatch: None,
        }
    }

    pub(super) fn shows(&self) -> bool {
        self.snapshot.wifi_device.is_some() || !self.snapshot.links.is_empty()
    }

    pub(super) fn settings_page(&self) -> &'static str {
        if link_shown(&self.snapshot).is_some() {
            "network"
        } else {
            "wifi"
        }
    }

    fn on(&self) -> bool {
        self.switched
            .unwrap_or_else(|| link_shown(&self.snapshot).map_or(self.snapshot.wifi_on, Link::on))
    }

    fn active_point(&self) -> Option<&AccessPoint> {
        let snapshot = &self.snapshot;
        (snapshot.points.iter()).find(|point| point.path == snapshot.active_point)
    }

    fn modems_told(&mut self, modems: Vec<Modem>) {
        self.modems = modems
            .into_iter()
            .map(|modem| {
                let shown = (self.modems.iter()).find(|shown| shown.modem.path == modem.path);
                Mobile {
                    bars: shown.map_or_else(
                        || bars(modem.signal),
                        |shown| bars_from(shown.bars, modem.signal),
                    ),
                    modem,
                }
            })
            .collect();
    }

    fn sort_modem_links(&mut self) {
        let snapshot = &mut self.snapshot;
        if self.modems.is_empty() {
            snapshot.links.append(&mut snapshot.modem_links);
        } else {
            let (modems, links) = std::mem::take(&mut snapshot.links)
                .into_iter()
                .partition(|link| link.kind == LinkKind::Mobile);
            snapshot.links = links;
            snapshot.modem_links.extend::<Vec<Link>>(modems);
        }
    }

    fn call(&self, path: &str, interface: &str, method: &str, parameters: Option<glib::Variant>) {
        if let Some(connection) = &self.connection {
            call(connection, path, interface, method, parameters);
        }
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

    pub(super) fn wifi_on(&self) -> bool {
        self.snapshot.wifi_device.is_some() && self.snapshot.wifi_on
    }

    pub(super) fn set_wifi_on(&self, on: bool) {
        self.set_radio_on("WirelessEnabled", on);
    }

    pub(super) fn set_modems_on(&self, on: bool) {
        self.set_radio_on("WwanEnabled", on);
    }

    fn set_radio_on(&self, radio: &str, on: bool) {
        self.call(
            PATH,
            "org.freedesktop.DBus.Properties",
            "Set",
            Some((MANAGER, radio, on.to_variant()).to_variant()),
        );
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        self.starting.abort();
        if let Some(reading) = self.reading.take() {
            reading.abort();
        }
        if let Some(unwatch) = self.unwatch.take() {
            unwatch();
        }
    }
}

impl Bars {
    pub(super) fn network_heard(&mut self, event: Heard) {
        match event {
            Heard::Connected(connection) => self.network_connected(connection),
            Heard::Running(running) => {
                self.center.network.snapshot.running = running;
                self.network_changed();
            }
            Heard::Changed => self.network_changed(),
            Heard::Modems(modems) => {
                self.center.network.modems_told(modems);
                self.center.network.sort_modem_links();
                self.center.place_mobile_data();
                self.center.place_airplane_mode();
                self.set_up_mobile_data();
                self.check_sim_lock();
            }
            Heard::Mobile(heard) => self.mobile_heard(heard),
            Heard::SimLock(heard) => self.sim_lock_heard(heard),
            Heard::Strength(path, strength) => {
                let snapshot = &mut self.center.network.snapshot;
                if let Some(point) = snapshot
                    .in_reach
                    .iter_mut()
                    .find(|point| point.path == path)
                {
                    point.strength = strength;
                    point.bars = bars_from(point.bars, strength);
                    snapshot.points = strongest(&snapshot.in_reach, &snapshot.active_point);
                }
            }
            Heard::Settled => {
                self.center.network.settling = None;
                self.read_network();
            }
            Heard::Read(snapshot) => self.network_read(*snapshot),
            Heard::Switch => {
                let network = &mut self.center.network;
                let on = !network.on();
                network.switched = Some(on);
                match link_shown(&network.snapshot) {
                    Some(link) => network.set_link_on(link, on),
                    None => network.set_wifi_on(on),
                }
            }
            Heard::WifiSwitch => {
                let network = &self.center.network;
                network.set_wifi_on(!network.snapshot.wifi_on);
            }
            Heard::Link(path) => {
                let network = &self.center.network;
                if let Some(link) = (network.snapshot.links.iter()).find(|link| link.path == path) {
                    network.set_link_on(link, !link.on());
                }
            }
            Heard::Vpn(path) => self.switch_vpn(&path),
            Heard::VpnAsked(path, active) => self.vpn_answered(&path, active),
            Heard::Tailscale => {
                if let Some(tailnet) = &self.center.network.snapshot.tailnet {
                    let running = tailnet.running();
                    self.switch_tailnet(tailnet.operator, async move {
                        meridian_tailscale::set_running(!running).await
                    });
                }
            }
            Heard::ExitNode(id) => {
                if let Some(tailnet) = &self.center.network.snapshot.tailnet {
                    self.switch_tailnet(tailnet.operator, async move {
                        meridian_tailscale::use_exit_node(id.as_deref()).await
                    });
                }
            }
            Heard::Refused => {
                self.menu_closed();
                apps::open_settings_page("network");
            }
            Heard::Join(path) => self.join(&path),
            Heard::Saved(point, saved) => self.join_saved(point, saved),
            Heard::Open => {
                if let Some(device) = &self.center.network.snapshot.wifi_device {
                    self.center.network.call(
                        device,
                        WIRELESS,
                        "RequestScan",
                        Some((HashMap::<String, glib::Variant>::new(),).to_variant()),
                    );
                }
                self.turn_to(Page::Network);
            }
        }
    }

    fn network_read(&mut self, mut snapshot: Snapshot) {
        let network = &mut self.center.network;
        network.reading = None;
        network.switched = None;
        network.data_switched = None;
        for point in &mut snapshot.in_reach {
            if let Some(shown) =
                (network.snapshot.in_reach.iter()).find(|shown| shown.path == point.path)
            {
                point.bars = bars_from(shown.bars, point.strength);
            }
        }
        snapshot.points = strongest(&snapshot.in_reach, &snapshot.active_point);
        network.snapshot = snapshot;
        network.sort_modem_links();
        self.set_up_mobile_data();
    }

    fn network_connected(&mut self, connection: gio::DBusConnection) {
        let network = &mut self.center.network;
        network.subscriptions = [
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
            let sender = self.sender.clone();
            connection.subscribe_to_signal(
                Some(SERVICE),
                None,
                Some(member),
                None,
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    let told = match member {
                        "PropertiesChanged" => properties_changed(
                            signal.object_path,
                            signal.interface_name,
                            signal.parameters,
                        ),
                        _ => Some(Heard::Changed),
                    };
                    if let Some(told) = told {
                        sender.send(heard(told));
                    }
                },
            )
        })
        .collect();
        let (appeared, vanished) = (self.sender.clone(), self.sender.clone());
        let watch = gio::bus_watch_name_on_connection(
            &connection,
            SERVICE,
            gio::BusNameWatcherFlags::NONE,
            move |_, _, _| appeared.send(heard(Heard::Running(true))),
            move |_, _| vanished.send(heard(Heard::Running(false))),
        );
        network.unwatch = Some(Box::new(move || gio::bus_unwatch_name(watch)));
        let sender = self.sender.clone();
        network.modem_watch = Some(meridian_modem::Watch::start(&connection, move |modems| {
            sender.send(heard(Heard::Modems(modems)));
        }));
        network.connection = Some(connection);
        // `NetworkManager` keeps the modems off by itself; this is for one
        // that forgot, or was set up anew.
        if self.center.airplane {
            self.center.network.set_modems_on(false);
        }
    }

    fn network_changed(&mut self) {
        let network = &mut self.center.network;
        if network.settling.is_none() {
            network.settling = Some(
                self.sender
                    .after(Duration::from_millis(SETTLE_MSEC), heard(Heard::Settled)),
            );
        }
    }

    fn read_network(&mut self) {
        let network = &mut self.center.network;
        let Some(connection) = network.connection.clone() else {
            return;
        };
        let running = network.snapshot.running;
        // A later read replaces one still going.
        if let Some(reading) = network.reading.take() {
            reading.abort();
        }
        let sender = self.sender.clone();
        network.reading = Some(glib::spawn_future_local(async move {
            let snapshot = if running {
                snapshot(&connection).await
            } else {
                Snapshot::default()
            };
            let tailnet = meridian_tailscale::read().await;
            sender.send(heard(Heard::Read(Box::new(Snapshot {
                running,
                tailnet,
                ..snapshot
            }))));
        }));
    }

    /// Asks `tailscaled` for `switched` as the operator, and opens the page
    /// of Settings that tells how to become it otherwise, or once refused.
    fn switch_tailnet(
        &self,
        operator: bool,
        switched: impl Future<Output = Result<(), meridian_tailscale::Error>> + 'static,
    ) {
        if !operator {
            self.sender.send(heard(Heard::Refused));
            return;
        }
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            if let Err(error) = switched.await {
                tracing::warn!("{error}");
                if matches!(
                    error,
                    meridian_tailscale::Error::Refused { status: 403, .. }
                ) {
                    sender.send(heard(Heard::Refused));
                }
            }
        });
    }

    fn switch_vpn(&mut self, path: &str) {
        let network = &mut self.center.network;
        let Some(vpn) = (network.snapshot.vpns.iter()).find(|vpn| vpn.path == path) else {
            return;
        };
        if let Some((active, _)) = &vpn.active {
            network.call(
                PATH,
                MANAGER,
                "DeactivateConnection",
                Some((object_path(active),).to_variant()),
            );
            return;
        }
        if network.vpn_asked.is_some() {
            network.vpn_asked = Some(true);
            return;
        }
        let Some(connection) = network.connection.clone() else {
            return;
        };
        network.vpn_asked = Some(false);
        let (sender, path) = (self.sender.clone(), path.to_owned());
        let parameters = (object_path(&path), object_path("/"), object_path("/")).to_variant();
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
            let active = match reply {
                Ok(reply) => reply
                    .get::<(ObjectPath,)>()
                    .map(|(active,)| active.to_string()),
                Err(error) => {
                    tracing::warn!("NetworkManager refused: {error}");
                    None
                }
            };
            sender.send(heard(Heard::VpnAsked(path, active)));
        });
    }

    fn vpn_answered(&mut self, path: &str, active: Option<String>) {
        let network = &mut self.center.network;
        let turned_off = network.vpn_asked.take() == Some(true);
        let Some(active) = active else {
            return;
        };
        if turned_off {
            network.call(
                PATH,
                MANAGER,
                "DeactivateConnection",
                Some((object_path(&active),).to_variant()),
            );
        } else if let Some(vpn) =
            (network.snapshot.vpns.iter_mut()).find(|vpn| vpn.path == path && vpn.active.is_none())
        {
            vpn.active = Some((active, CONNECTION_ACTIVATING));
        }
    }

    fn join(&self, path: &str) {
        let network = &self.center.network;
        let point = (network.snapshot.points.iter()).find(|point| point.path == path);
        let (Some(connection), Some(point)) = (network.connection.clone(), point.cloned()) else {
            return;
        };
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let saved = saved_connection(&connection, &point.ssid).await;
            sender.send(heard(Heard::Saved(point, saved)));
        });
    }

    /// Joins `point` on the connection `saved` for it, or on one made for
    /// it, asking for its password first once the card is gone, which
    /// would otherwise take the focus back.
    fn join_saved(&mut self, point: AccessPoint, saved: Option<String>) {
        let network = &self.center.network;
        let (Some(connection), Some(device)) = (
            network.connection.clone(),
            network.snapshot.wifi_device.clone(),
        ) else {
            return;
        };
        if let Some(saved) = saved {
            call(
                &connection,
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
            self.menu_closed();
            let question = Question {
                heading: gettext("Wi-Fi Password"),
                body: gettext_f(
                    "“{network}” needs a password to join.",
                    &[("network", &point.ssid)],
                ),
                answer: gettext("_Join"),
                kind: Answer::Suggested,
                answer_by_default: true,
                typed: Typed::Password,
            };
            question.ask(&self.shell.questions, move |password| {
                add_and_activate(&connection, &device, &point, Some(password.as_str()));
            });
        } else {
            add_and_activate(&connection, &device, &point, None);
        }
    }

    pub(super) fn network_view(&self, style: &Style, size: Size) -> View<Message> {
        let network = &self.center.network;
        let snapshot = &network.snapshot;
        let link_shown = link_shown(snapshot);
        let subtitle = if let Some(link) = link_shown {
            link.status()
        } else if !snapshot.wifi_on {
            gettext("Off")
        } else {
            network
                .active_point()
                .map_or_else(|| gettext("Not Connected"), |point| point.ssid.clone())
        };
        let subtitle = if snapshot.tunnel_up {
            format!("{subtitle} · VPN")
        } else if snapshot.tailnet.as_ref().is_some_and(Tailnet::exiting) {
            format!("{subtitle} · Tailscale")
        } else {
            subtitle
        };
        let icon = if let Some(link) = link_shown {
            link.icon()
        } else if snapshot.wifi_on {
            "network-wireless-symbolic"
        } else {
            "network-wireless-disabled-symbolic"
        };
        switch_tile(
            style,
            &Switchable {
                tinted: self.center.tints(),
                icon,
                title: link_shown.map_or_else(|| gettext("Wi-Fi"), Link::title),
                subtitle,
                on: network.on(),
                waiting: link_shown.map_or(snapshot.wifi_coming_up, Link::coming_up),
            },
            size,
            heard(Heard::Switch),
            heard(Heard::Open),
        )
    }

    pub(super) fn network_page(&self, style: &Style) -> View<Message> {
        let network = &self.center.network;
        let snapshot = &network.snapshot;
        let mut list = Vec::new();
        let (wired, mobile): (Vec<&Link>, Vec<&Link>) =
            snapshot.links.iter().partition(|link| link.wired());
        for (title, links) in [(gettext("Wired"), wired), (gettext("Mobile"), mobile)] {
            if links.is_empty() {
                continue;
            }
            list.push(heading(&title, None));
            list.extend(links.into_iter().map(|link| {
                let text = if link.on() {
                    link.status()
                } else {
                    link.title()
                };
                choice(
                    style,
                    Some(link.icon()),
                    &text,
                    link.on(),
                    heard(Heard::Link(link.path.clone())),
                )
            }));
        }
        self.vpn_choices(style, &mut list);
        if snapshot.wifi_device.is_some() {
            let switch = link_shown(snapshot).is_some().then(|| {
                switch(style, snapshot.wifi_on)
                    .tooltip(gettext("Wi-Fi"))
                    .on_press(heard(Heard::WifiSwitch))
                    .align(Align::End, Align::Center)
            });
            list.push(heading(&gettext("Wi-Fi"), switch));
            if snapshot.wifi_on {
                list.extend(snapshot.points.iter().map(|point| {
                    choice(
                        style,
                        Some(SIGNAL_ICONS[point.bars]),
                        &point.ssid,
                        point.path == snapshot.active_point,
                        heard(Heard::Join(point.path.clone())),
                    )
                }));
            }
        }
        page(
            style,
            &gettext("Network"),
            Some(
                switch(style, network.on())
                    .on_press(heard(Heard::Switch))
                    .align(Align::End, Align::Center),
            ),
            Message::Center(Event::Back),
            list,
        )
    }

    fn vpn_choices(&self, style: &Style, list: &mut Vec<View<Message>>) {
        let snapshot = &self.center.network.snapshot;
        if !snapshot.vpns.is_empty() || snapshot.tailnet.is_some() {
            list.push(heading(&gettext("VPN"), None));
        }
        list.extend(snapshot.vpns.iter().map(|vpn| {
            choice(
                style,
                Some("network-vpn-symbolic"),
                &vpn.name,
                vpn.active.is_some(),
                heard(Heard::Vpn(vpn.path.clone())),
            )
        }));
        let Some(tailnet) = &snapshot.tailnet else {
            return;
        };
        let running = tailnet.running();
        list.push(choice(
            style,
            Some("network-mesh-symbolic"),
            "Tailscale",
            running,
            heard(Heard::Tailscale),
        ));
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
        list.push(heading(&gettext("Exit Node"), None));
        let choices = std::iter::once((None, gettext("None"))).chain(
            offered
                .iter()
                .map(|node| (Some(node.id.clone()), node.name.clone())),
        );
        list.extend(choices.map(|(id, name)| {
            let chosen = tailnet.exit_node == id;
            choice(style, None, &name, chosen, heard(Heard::ExitNode(id)))
        }));
    }

    pub(super) fn network_indicators(&self) -> Vec<View<Message>> {
        let network = &self.center.network;
        let snapshot = &network.snapshot;
        let active = network.active_point();
        let wifi_in_use = snapshot.primary == "802-11-wireless";
        let mut indicators = Vec::new();
        let modem = self.modem_indicator();
        // A modem's own signal stands for the connection over it.
        let primary = primary_icon(&snapshot.primary)
            .filter(|_| modem.is_none() || !MOBILE_TYPES.contains(&snapshot.primary.as_str()));
        let shown = primary.or_else(|| {
            if let (true, Some(active)) = (wifi_in_use, active) {
                Some(SIGNAL_ICONS[active.bars])
            } else if snapshot.wifi_on && snapshot.wifi_device.is_some() {
                Some("network-wireless-offline-symbolic")
            } else if !snapshot.links.is_empty() {
                Some("network-wired-disconnected-symbolic")
            } else {
                None
            }
        });
        if let Some(shown) = shown {
            let up = primary.is_some() || (wifi_in_use && active.is_some());
            let coming_up = snapshot.wifi_coming_up || snapshot.links.iter().any(Link::coming_up);
            indicators.push(
                symbol(shown, ICON)
                    .pulses(!up && coming_up)
                    .align(Align::Center, Align::Center),
            );
        }
        indicators.extend(modem);
        let through = if snapshot.tunnel_up {
            Some("network-vpn-symbolic")
        } else if snapshot.tailnet.as_ref().is_some_and(Tailnet::exiting) {
            Some("network-mesh-symbolic")
        } else {
            None
        };
        indicators.extend(
            through.map(|through| symbol(through, ICON).align(Align::Center, Align::Center)),
        );
        indicators
    }

    fn modem_indicator(&self) -> Option<View<Message>> {
        let network = &self.center.network;
        let (shown, carries) = modem_shown(&network.modems, &network.snapshot.modem_links)?;
        let modem = &shown.modem;
        let registered = modem.state == State::Registered;
        let letters = match (registered, modem.roaming, carries) {
            (false, _, _) | (true, false, false) => None,
            (true, true, _) => Some("R"),
            (true, false, true) => modem.technology.map(Technology::letters),
        };
        let bars = symbol(
            MOBILE_SIGNAL_ICONS[if registered { shown.bars } else { 0 }],
            ICON,
        )
        .pulses(!registered)
        .align(Align::Center, Align::Center);
        let letters = letters.map(|letters| {
            label(letters)
                .font(LETTERS_FONT)
                .align(Align::Start, Align::Start)
        });
        Some(
            row(letters.into_iter().chain([bars]))
                .spacing(LETTERS_SPACING)
                .align(Align::Center, Align::Center),
        )
    }
}

fn call(
    connection: &gio::DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    parameters: Option<glib::Variant>,
) {
    let connection = connection.clone();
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

fn add_and_activate(
    connection: &gio::DBusConnection,
    device: &str,
    point: &AccessPoint,
    password: Option<&str>,
) {
    let mut settings: HashMap<String, HashMap<String, glib::Variant>> = HashMap::new();
    if let Some(password) = password {
        settings.insert(
            "802-11-wireless-security".to_owned(),
            HashMap::from([
                ("key-mgmt".to_owned(), "wpa-psk".to_variant()),
                ("psk".to_owned(), password.to_variant()),
            ]),
        );
    }
    call(
        connection,
        PATH,
        MANAGER,
        "AddAndActivateConnection",
        Some((settings, object_path(device), object_path(&point.path)).to_variant()),
    );
}

fn object_path(path: &str) -> ObjectPath {
    ObjectPath::try_from(path.to_owned()).unwrap_or_else(|_| {
        ObjectPath::try_from("/".to_owned()).expect("the root is an object path")
    })
}

fn modem_shown<'a>(modems: &'a [Mobile], links: &[Link]) -> Option<(&'a Mobile, bool)> {
    let carries =
        |mobile: &Mobile| (links.iter()).any(|link| link.udi == mobile.modem.path && link.on());
    let mut on = (modems.iter())
        .filter(|mobile| matches!(mobile.modem.state, State::Searching | State::Registered));
    let first = on.next()?;
    if carries(first) {
        return Some((first, true));
    }
    Some(
        on.find(|mobile| carries(mobile))
            .map_or((first, false), |mobile| (mobile, true)),
    )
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
        mobile if MOBILE_TYPES.contains(&mobile) => Some("network-cellular-connected-symbolic"),
        "vpn" | "wireguard" => Some("network-vpn-symbolic"),
        _ => None,
    }
}

fn bars(strength: u8) -> usize {
    SIGNAL_STEPS
        .iter()
        .filter(|step| strength >= **step)
        .count()
}

fn bars_from(shown: usize, strength: u8) -> usize {
    let least = shown.checked_sub(1).map_or(0, |below| SIGNAL_STEPS[below]);
    let next = SIGNAL_STEPS.get(shown).copied();
    let held = strength.saturating_add(SIGNAL_MARGIN) > least
        && next.is_none_or(|next| strength < next.saturating_add(SIGNAL_MARGIN));
    if held { shown } else { bars(strength) }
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

fn strongest(in_reach: &[AccessPoint], active: &str) -> Vec<AccessPoint> {
    let mut sorted: Vec<&AccessPoint> = in_reach.iter().collect();
    sorted.sort_by(|a, b| {
        let active = |point: &AccessPoint| point.path == active;
        active(b).cmp(&active(a)).then(b.strength.cmp(&a.strength))
    });
    let mut points: Vec<AccessPoint> = Vec::new();
    for point in sorted {
        if !point.ssid.is_empty() && !points.iter().any(|seen| seen.ssid == point.ssid) {
            points.push(point.clone());
        }
    }
    points
}

fn properties_changed(path: &str, interface: &str, parameters: &glib::Variant) -> Option<Heard> {
    let (interface, changed) = match parameters.get::<(String, Properties, Vec<String>)>() {
        Some((interface, changed, invalidated)) if invalidated.is_empty() => (interface, changed),
        Some(_) => return Some(Heard::Changed),
        None => (interface.to_owned(), parameters.get::<(Properties,)>()?.0),
    };
    if interface == WIRELESS
        && !changed
            .keys()
            .any(|key| key == "AccessPoints" || key == "ActiveAccessPoint")
    {
        return None;
    }
    if interface != ACCESS_POINT
        || changed
            .keys()
            .any(|key| key != "Strength" && key != "LastSeen")
    {
        return Some(Heard::Changed);
    }
    let strength = get::<u8>(&changed, "Strength")?;
    Some(Heard::Strength(path.to_owned(), strength))
}

async fn snapshot(connection: &gio::DBusConnection) -> Snapshot {
    let manager = properties(connection, PATH, MANAGER).await;
    let mut snapshot = Snapshot {
        read: true,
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
        let udi: String = get(&device, "Udi").unwrap_or_default();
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
            ETHERNET if udi.contains("/usb") => LinkKind::UsbEthernet,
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
            udi,
        });
    }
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
            let strength = get(&point, "Strength").unwrap_or(0);
            snapshot.in_reach.push(AccessPoint {
                path: point_path,
                ssid: String::from_utf8_lossy(&ssid).into_owned(),
                strength,
                bars: bars(strength),
                secured: flag("Flags") & 1 != 0 || flag("WpaFlags") != 0 || flag("RsnFlags") != 0,
            });
        }
        snapshot.wifi_device = Some(path);
    }
    snapshot.points = strongest(&snapshot.in_reach, &snapshot.active_point);
    let saved = saved_connections(connection).await;
    snapshot.gsm = saved
        .iter()
        .filter(|(_, settings)| {
            (settings.get("connection"))
                .and_then(|about| get::<String>(about, "type"))
                .is_some_and(|kind| kind == "gsm")
        })
        .map(|(path, settings)| mobile::Gsm {
            path: path.clone(),
            settings: settings.clone(),
        })
        .collect();
    (snapshot.vpns, snapshot.tunnel_up) =
        vpns(connection, &paths_of(&manager, "ActiveConnections"), saved).await;
    snapshot
}

async fn vpns(
    connection: &gio::DBusConnection,
    actives: &[String],
    saved: Vec<(String, HashMap<String, Properties>)>,
) -> (Vec<Vpn>, bool) {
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
    let mut vpns: Vec<Vpn> = saved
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
            udi: path.to_owned(),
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
    fn the_modem_carrying_data_is_shown_before_one_that_is_only_on() {
        let modems = |states: &[(&str, State)]| -> Vec<Mobile> {
            states
                .iter()
                .map(|&(path, state)| Mobile {
                    modem: Modem {
                        path: path.to_owned(),
                        state,
                        ..Modem::default()
                    },
                    bars: 0,
                })
                .collect()
        };
        let three = modems(&[
            ("off", State::Off),
            ("first", State::Searching),
            ("second", State::Registered),
        ]);
        let shown = |links: &[Link]| {
            modem_shown(&three, links)
                .map(|(mobile, carries)| (mobile.modem.path.as_str(), carries))
        };
        assert_eq!(shown(&[]), Some(("first", false)));
        assert_eq!(
            shown(&[link("second", LinkKind::Mobile, ACTIVATED)]),
            Some(("second", true))
        );
        assert_eq!(
            shown(&[link("second", LinkKind::Mobile, 30)]),
            Some(("first", false))
        );
        let none = modems(&[("off", State::Off), ("locked", State::Locked)]);
        assert_eq!(modem_shown(&none, &[]), None);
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

    #[test]
    fn a_signal_hovering_at_a_step_keeps_its_bars() {
        let mut shown = bars(82);
        assert_eq!(shown, 4);
        for strength in [80, 79, 81, 78, 82, 77] {
            shown = bars_from(shown, strength);
            assert_eq!(shown, 4, "at {strength}");
        }
        shown = bars_from(shown, 76);
        assert_eq!(shown, 3, "well under the step");
        for strength in [81, 84, 80] {
            shown = bars_from(shown, strength);
            assert_eq!(shown, 3, "at {strength}");
        }
        assert_eq!(bars_from(shown, 86), 4, "well over it");
        assert_eq!(bars_from(3, 20), 1, "a fall past several steps");
    }
}
