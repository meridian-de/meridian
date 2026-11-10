//! Network: the links other than Wi-Fi (cables, phones sharing their
//! connection over USB or Bluetooth, mobile modems that have no page of
//! their own for want of `ModemManager`), the VPNs set up,
//! brought up and down, removed and imported, Tailscale, the virtual
//! networks libvirt keeps, and the proxy; and `NetworkManager` as the Wi-Fi
//! page reads it too.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_modem::Gsm;
use meridian_toolkit::{
    Align, Sender, View, action_row, boxed_list, icon, preferences_group, preferences_page, row,
    style::Style, switch,
};

use crate::{
    applets::flat_button,
    bus::{self, Properties, get, object_path, path_of, paths_of},
    chooser,
    connection_details::{self, Details, InUse},
    proxy::Proxy,
    rows::{self, SUFFIX_SPACING, row_button},
    tailscale::Tailscale,
    virtual_networks::VirtualNetworks,
    window::{Asked, Message as Shown, Page, Ui},
};

pub const SERVICE: &str = "org.freedesktop.NetworkManager";
pub const PATH: &str = "/org/freedesktop/NetworkManager";
pub const MANAGER: &str = "org.freedesktop.NetworkManager";
pub const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const BLUETOOTH: &str = "org.freedesktop.NetworkManager.Device.Bluetooth";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
pub const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
pub const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
pub const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const ETHERNET: u32 = 1;
const WIFI: u32 = 2;
const BLUETOOTH_DEVICE: u32 = 5;
const MODEM: u32 = 8;
const UNAVAILABLE: u32 = 20;
const PREPARING: u32 = 40;
pub const ACTIVATED: u32 = 100;
const DEACTIVATING: u32 = 110;
const VPN_TYPES: [&str; 2] = ["vpn", "wireguard"];

#[derive(Debug, Clone, PartialEq)]
struct Link {
    path: String,
    udi: String,
    kind: LinkKind,
    state: u32,
    connection: Option<String>,
    saved: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
enum LinkKind {
    Ethernet,
    UsbEthernet,
    Bluetooth(String),
    Mobile,
}

impl Link {
    fn on(&self) -> bool {
        self.state == ACTIVATED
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
            (PREPARING..ACTIVATED, _) => gettext("Connecting"),
            (DEACTIVATING, _) => gettext("Disconnecting"),
            (..=UNAVAILABLE, _) if self.kind == LinkKind::Ethernet => gettext("Cable Unplugged"),
            (..=UNAVAILABLE, _) => gettext("Unavailable"),
            _ => gettext("Disconnected"),
        }
    }
}

fn rank(state: u32) -> u8 {
    match state {
        ACTIVATED => 3,
        PREPARING..ACTIVATED => 2,
        _ if state > UNAVAILABLE => 1,
        _ => 0,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AccessPoint {
    pub path: String,
    pub ssid: String,
    pub strength: u8,
    pub secured: bool,
}

/// A Wi-Fi network joined before.
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub path: String,
    pub name: String,
    pub ssid: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
struct Vpn {
    path: String,
    name: String,
    active: Option<String>,
}

#[derive(Debug, Default)]
pub struct Snapshot {
    links: Vec<Link>,
    pub wifi_device: Option<String>,
    pub wifi_on: bool,
    pub active_point: String,
    /// The strongest of each name, the one in use first.
    pub points: Vec<AccessPoint>,
    pub known: Vec<Known>,
    vpns: Vec<Vpn>,
    /// The connections over a modem saved.
    pub gsm: Vec<Gsm>,
}

impl Snapshot {
    /// The device of the modem at the path `modem` in `ModemManager`, and
    /// its state.
    pub fn modem_device(&self, modem: &str) -> Option<(&str, u32)> {
        (self.links.iter())
            .find(|link| link.kind == LinkKind::Mobile && link.udi == modem)
            .map(|link| (link.path.as_str(), link.state))
    }
}

/// `NetworkManager` as a page follows it: on the system bus, and what it
/// said when last read.
pub struct Nm {
    connection: RefCell<Option<gio::DBusConnection>>,
    pub snapshot: RefCell<Snapshot>,
}

impl Nm {
    /// Follows `NetworkManager`, the window drawn again after every read.
    pub fn follow(sender: &Sender<Shown>) -> Rc<Self> {
        let nm = Rc::new(Self {
            connection: RefCell::default(),
            snapshot: RefCell::default(),
        });
        let (weak, sender) = (Rc::downgrade(&nm), sender.clone());
        bus::follow(SERVICE, move |connection, running| {
            let Some(nm) = weak.upgrade() else {
                return;
            };
            nm.connection.replace(Some(connection.clone()));
            let (connection, weak, sender) =
                (connection.clone(), Rc::downgrade(&nm), sender.clone());
            glib::spawn_future_local(async move {
                let snapshot = if running {
                    snapshot(&connection).await
                } else {
                    Snapshot::default()
                };
                if let Some(nm) = weak.upgrade() {
                    nm.snapshot.replace(snapshot);
                    sender.send(Shown::Refresh);
                }
            });
        });
        nm
    }

    pub fn connection(&self) -> Option<gio::DBusConnection> {
        self.connection.borrow().clone()
    }

    pub fn call(
        &self,
        path: &str,
        interface: &str,
        method: &str,
        parameters: Option<glib::Variant>,
    ) {
        if let Some(connection) = self.connection.borrow().as_ref() {
            bus::call(connection, SERVICE, path, interface, method, parameters);
        }
    }

    pub fn set(&self, path: &str, interface: &str, name: &str, value: glib::Variant) {
        if let Some(connection) = self.connection.borrow().as_ref() {
            bus::set_property(connection, SERVICE, path, interface, name, value);
        }
    }
}

#[derive(Clone)]
pub enum Message {
    /// A link brought up, or taken down, by its device.
    Link(String, bool),
    /// A VPN brought up by its saved connection, or taken down by its
    /// active one.
    Vpn(String, Option<String>),
    Import,
    /// Importing a VPN failed, telling this.
    NotImported(String),
    Tailscale(crate::tailscale::Message),
    Proxy(crate::proxy::Message),
    VirtualNetworks(crate::virtual_networks::Message),
}

struct Network {
    sender: Sender<Shown>,
    nm: Rc<Nm>,
    imports: bool,
    details: Option<Details>,
    shown: bool,
    tailscale: Tailscale,
    proxy: Option<Proxy>,
    virtual_networks: VirtualNetworks,
    behaviour: Option<gio::Settings>,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    Box::new(Network {
        sender: sender.clone(),
        nm: Nm::follow(sender),
        imports: glib::find_program_in_path("nmcli").is_some(),
        details: None,
        shown: false,
        tailscale: Tailscale::follow(sender),
        proxy: Proxy::follow(sender),
        virtual_networks: VirtualNetworks::default(),
        behaviour: rows::installed_settings(sender, "org.meridian.behaviour").filter(|behaviour| {
            (behaviour.settings_schema()).is_some_and(|schema| schema.has_key("airplane-mode"))
        }),
    })
}

impl Page for Network {
    fn update(&mut self, ui: &Ui, message: &Shown) {
        match message {
            Shown::Network(message) => self.network(message),
            _ => Details::told(
                &mut self.details,
                self.shown,
                &self.nm,
                ui,
                &self.sender,
                message,
            ),
        }
    }

    fn showing(&mut self, shown: bool) {
        self.shown = shown;
        if shown {
            self.virtual_networks.read(&self.sender);
        }
    }

    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let snapshot = self.nm.snapshot.borrow();
        // A modem `ModemManager` tells of has the Mobile Network page.
        let links: Vec<&Link> = (snapshot.links.iter())
            .filter(|link| {
                link.kind != LinkKind::Mobile
                    || !ui.modems().iter().any(|modem| modem.path == link.udi)
            })
            .collect();
        let mut groups = Vec::new();
        if let Some(behaviour) = &self.behaviour {
            groups.push(
                preferences_group(
                    "",
                    "",
                    None,
                    [boxed_list(
                        style,
                        false,
                        None,
                        [rows::switch(
                            style,
                            behaviour,
                            "airplane-mode",
                            gettext("Airplane Mode"),
                            gettext("Wi-Fi, Bluetooth and mobile networks off together"),
                        )],
                    )],
                )
                .key("airplane"),
            );
        }
        if !links.is_empty() {
            groups.push(
                preferences_group(
                    "",
                    "",
                    None,
                    [boxed_list(
                        style,
                        false,
                        None,
                        links.into_iter().map(|link| link_row(style, link)),
                    )],
                )
                .key("links"),
            );
        }
        if !snapshot.vpns.is_empty() || self.imports {
            let import = self.imports.then(|| {
                flat_button(
                    None,
                    Some(gettext("Import…")),
                    &gettext("A WireGuard or OpenVPN configuration"),
                    Shown::Network(Message::Import),
                )
                .key("import")
            });
            groups.push(
                preferences_group(
                    gettext("VPN"),
                    "",
                    import,
                    (!snapshot.vpns.is_empty()).then(|| {
                        boxed_list(
                            style,
                            false,
                            None,
                            snapshot.vpns.iter().map(|vpn| vpn_row(style, vpn)),
                        )
                    }),
                )
                .key("vpn"),
            );
        }
        groups.extend(self.tailscale.group(ui, style));
        groups.extend(self.proxy.as_ref().map(|proxy| proxy.group(ui, style)));
        groups.extend(self.virtual_networks.group(ui, style));
        preferences_page(groups)
    }

    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        self.details.as_ref()?.view(ui, style)
    }
}

impl Network {
    fn network(&mut self, message: &Message) {
        match message {
            Message::Link(device, on) => self.set_link_on(device, *on),
            Message::Vpn(saved, None) => self.nm.call(
                PATH,
                MANAGER,
                "ActivateConnection",
                Some((object_path(saved), object_path("/"), object_path("/")).to_variant()),
            ),
            Message::Vpn(_, Some(active)) => self.nm.call(
                PATH,
                MANAGER,
                "DeactivateConnection",
                Some((object_path(active),).to_variant()),
            ),
            Message::Import => import_vpn(&self.sender),
            Message::NotImported(told) => {
                self.sender.send(Shown::Ask(Rc::new(Asked::failure(
                    gettext("The VPN Was Not Imported"),
                    told.trim(),
                ))));
            }
            Message::Tailscale(message) => self.tailscale.update(&self.sender, message),
            Message::Proxy(message) => {
                if let Some(proxy) = &self.proxy {
                    proxy.update(message);
                }
            }
            Message::VirtualNetworks(message) => self.virtual_networks.update(message),
        }
    }

    fn set_link_on(&self, device: &str, on: bool) {
        if on {
            self.nm.call(
                PATH,
                MANAGER,
                "ActivateConnection",
                Some((object_path("/"), object_path(device), object_path("/")).to_variant()),
            );
        } else {
            self.nm.call(device, DEVICE, "Disconnect", None);
        }
    }
}

/// A button that shows the details of the connection saved at `path`.
pub fn details_button(path: &str, title: &str, in_use: Option<InUse>) -> View<Shown> {
    row_button(
        "view-more-symbolic",
        &gettext("Details"),
        Shown::Details(connection_details::Message::Open(
            path.to_owned(),
            title.to_owned(),
            in_use,
        )),
    )
    .key("details")
}

fn link_row(style: &Style, link: &Link) -> View<Shown> {
    // A port with no cable in it has nothing to bring up.
    let sensitive = link.on() || link.state > UNAVAILABLE;
    let mut suffixes = Vec::new();
    if let Some(saved) = &link.saved {
        let in_use = InUse::Device {
            device: link.path.clone(),
        };
        suffixes.push(details_button(saved, &link.title(), Some(in_use)));
    }
    suffixes.push(
        switch(style, link.on())
            .sensitive(sensitive)
            .align(Align::Center, Align::Center)
            .key("switch"),
    );
    action_row(
        style,
        link.title(),
        link.status(),
        [icon(link.icon(), 16.0)],
        [row(suffixes).spacing(SUFFIX_SPACING)],
        sensitive.then(|| Shown::Network(Message::Link(link.path.clone(), !link.on()))),
    )
    .key(link.path.clone())
}

fn vpn_row(style: &Style, vpn: &Vpn) -> View<Shown> {
    let in_use = (vpn.active.clone()).map(|active| InUse::Vpn { active });
    action_row(
        style,
        vpn.name.clone(),
        "",
        [icon("network-vpn-symbolic", 16.0)],
        [row([
            details_button(&vpn.path, &vpn.name, in_use),
            switch(style, vpn.active.is_some())
                .align(Align::Center, Align::Center)
                .key("switch"),
        ])
        .spacing(SUFFIX_SPACING)],
        Some(Shown::Network(Message::Vpn(
            vpn.path.clone(),
            vpn.active.clone(),
        ))),
    )
    .key(vpn.path.clone())
}

pub fn signal_icon(strength: u8) -> &'static str {
    match strength {
        81.. => "network-wireless-signal-excellent-symbolic",
        56..=80 => "network-wireless-signal-good-symbolic",
        31..=55 => "network-wireless-signal-ok-symbolic",
        6..=30 => "network-wireless-signal-weak-symbolic",
        _ => "network-wireless-signal-none-symbolic",
    }
}

async fn properties(connection: &gio::DBusConnection, path: &str, interface: &str) -> Properties {
    bus::properties(connection, SERVICE, path, interface).await
}

async fn snapshot(connection: &gio::DBusConnection) -> Snapshot {
    let manager = properties(connection, PATH, MANAGER).await;
    let mut snapshot = Snapshot {
        wifi_on: get(&manager, "WirelessEnabled").unwrap_or(false),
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
        let (connection, saved) = if state == ACTIVATED {
            let active =
                properties(connection, &path_of(&device, "ActiveConnection"), ACTIVE).await;
            (get(&active, "Id"), Some(path_of(&active, "Connection")))
        } else {
            (None, None)
        };
        snapshot.links.push(Link {
            path,
            udi,
            kind,
            state,
            connection,
            saved,
        });
    }
    let mut points = Vec::new();
    if let Some((path, _)) = wifi {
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
    let saved = saved_connections(connection).await;
    snapshot.known = known(&saved);
    snapshot.gsm = Gsm::among(&saved);
    snapshot.vpns = vpns(connection, &saved, &paths_of(&manager, "ActiveConnections")).await;
    snapshot
}

fn import_vpn(sender: &Sender<Shown>) {
    let sender = sender.clone();
    glib::spawn_future_local(async move {
        let chosen = chooser::choose(chooser::Asked {
            title: &gettext("Import a VPN"),
            folder: false,
            multiple: false,
            filters: &[(&gettext("VPN Configurations"), &["*.conf", "*.ovpn"])],
        })
        .await;
        let path = match chosen {
            Ok(paths) => match paths.into_iter().next() {
                Some(path) => path,
                None => return,
            },
            Err(error) => {
                tracing::warn!("no VPN chosen: {error}");
                return;
            }
        };
        let kind = if path
            .extension()
            .is_some_and(|extension| extension == "conf")
        {
            "wireguard"
        } else {
            "openvpn"
        };
        let imported = gio::Subprocess::newv(
            &[
                "nmcli".as_ref(),
                "connection".as_ref(),
                "import".as_ref(),
                "type".as_ref(),
                kind.as_ref(),
                "file".as_ref(),
                path.as_os_str(),
            ],
            gio::SubprocessFlags::STDERR_PIPE | gio::SubprocessFlags::STDOUT_SILENCE,
        );
        let told = match imported {
            Ok(process) => match process.communicate_utf8_future(None).await {
                Ok((_, error)) if !process.is_successful() => {
                    Some(error.map(|error| error.to_string()).unwrap_or_default())
                }
                Ok(_) => None,
                Err(error) => Some(error.to_string()),
            },
            Err(error) => Some(error.to_string()),
        };
        if let Some(told) = told {
            sender.send(Shown::Network(Message::NotImported(told)));
        }
    });
}

async fn vpns(
    connection: &gio::DBusConnection,
    saved: &[(String, HashMap<String, Properties>)],
    actives: &[String],
) -> Vec<Vpn> {
    let mut up = HashMap::new();
    for active in actives {
        let properties = properties(connection, active, ACTIVE).await;
        up.insert(path_of(&properties, "Connection"), active.clone());
    }
    let mut vpns: Vec<Vpn> = saved
        .iter()
        .filter_map(|(path, settings)| {
            let about = settings.get("connection")?;
            let kind: String = get(about, "type")?;
            VPN_TYPES.contains(&kind.as_str()).then(|| Vpn {
                path: path.clone(),
                name: get(about, "id").unwrap_or_else(|| "VPN".to_owned()),
                active: up.remove(path),
            })
        })
        .collect();
    vpns.sort_by_cached_key(|vpn| vpn.name.to_lowercase());
    vpns
}

async fn saved_connections(
    connection: &gio::DBusConnection,
) -> Vec<(String, HashMap<String, Properties>)> {
    let paths = connection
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
        .and_then(|reply| reply.get::<(Vec<glib::variant::ObjectPath>,)>())
        .map(|(paths,)| paths)
        .unwrap_or_default();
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
            saved.push((path.to_string(), settings));
        }
    }
    saved
}

fn known(saved: &[(String, HashMap<String, Properties>)]) -> Vec<Known> {
    let mut known: Vec<Known> = saved
        .iter()
        .filter_map(|(path, settings)| {
            let ssid = settings
                .get("802-11-wireless")
                .and_then(|wireless| get::<Vec<u8>>(wireless, "ssid"))?;
            let name = settings
                .get("connection")
                .and_then(|connection| get::<String>(connection, "id"))
                .unwrap_or_else(|| String::from_utf8_lossy(&ssid).into_owned());
            Some(Known {
                path: path.clone(),
                name,
                ssid,
            })
        })
        .collect();
    known.sort_by_cached_key(|known| known.name.to_lowercase());
    known
}
