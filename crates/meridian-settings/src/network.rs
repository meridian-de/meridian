//! Network: the links other than Wi-Fi (cables, phones sharing their
//! connection over USB or Bluetooth, mobile modems), the VPNs set up,
//! brought up and down, removed and imported, Tailscale, the virtual
//! networks libvirt keeps, and the proxy; and `NetworkManager` as the Wi-Fi
//! page reads it too.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use adw::prelude::*;
use meridian_i18n::gettext;

use crate::{
    bus::{self, Properties, get, object_path, path_of, paths_of},
    connection_details::{self, InUse},
    proxy,
    rows::{builder, object},
    tailscale, virtual_networks,
};

pub const SERVICE: &str = "org.freedesktop.NetworkManager";
pub const PATH: &str = "/org/freedesktop/NetworkManager";
pub const MANAGER: &str = "org.freedesktop.NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const BLUETOOTH: &str = "org.freedesktop.NetworkManager.Device.Bluetooth";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const SETTINGS: &str = "org.freedesktop.NetworkManager.Settings";
pub const CONNECTION: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const ETHERNET: u32 = 1;
const WIFI: u32 = 2;
const BLUETOOTH_DEVICE: u32 = 5;
const MODEM: u32 = 8;
const UNAVAILABLE: u32 = 20;
const PREPARING: u32 = 40;
const ACTIVATED: u32 = 100;
const DEACTIVATING: u32 = 110;
const VPN_TYPES: [&str; 2] = ["vpn", "wireguard"];

#[derive(Debug, Clone, PartialEq)]
struct Link {
    path: String,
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
}

/// `NetworkManager` as a page follows it: on the system bus, and what it
/// said when last read.
pub struct Nm {
    connection: RefCell<Option<gio::DBusConnection>>,
    pub snapshot: RefCell<Snapshot>,
}

impl Nm {
    /// Follows `NetworkManager`; `shown` runs after every read.
    pub fn follow(shown: impl Fn() + 'static) -> Rc<Self> {
        let nm = Rc::new(Self {
            connection: RefCell::default(),
            snapshot: RefCell::default(),
        });
        let (weak, shown) = (Rc::downgrade(&nm), Rc::new(shown));
        bus::follow(SERVICE, move |connection, running| {
            let Some(nm) = weak.upgrade() else {
                return;
            };
            nm.connection.replace(Some(connection.clone()));
            let (connection, weak, shown) =
                (connection.clone(), Rc::downgrade(&nm), Rc::clone(&shown));
            glib::spawn_future_local(async move {
                let snapshot = if running {
                    snapshot(&connection).await
                } else {
                    Snapshot::default()
                };
                if let Some(nm) = weak.upgrade() {
                    nm.snapshot.replace(snapshot);
                    shown();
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

struct Network {
    nm: Rc<Nm>,
    links_group: adw::PreferencesGroup,
    links: gtk::ListBox,
    vpn_group: adw::PreferencesGroup,
    vpn_import: gtk::Button,
    vpns: gtk::ListBox,
}

pub fn page() -> gtk::Widget {
    let builder = builder("network");
    let network = Rc::new_cyclic(|weak: &std::rc::Weak<Network>| {
        let weak = weak.clone();
        Network {
            nm: Nm::follow(move || {
                if let Some(network) = weak.upgrade() {
                    network.show();
                }
            }),
            links_group: object(&builder, "links_group"),
            links: object(&builder, "links"),
            vpn_group: object(&builder, "vpn_group"),
            vpn_import: object(&builder, "vpn_import"),
            vpns: object(&builder, "vpns"),
        }
    });
    // Importing is nmcli's, whose plugins know the files.
    network
        .vpn_import
        .set_visible(glib::find_program_in_path("nmcli").is_some());
    network.vpn_import.connect_clicked(import_vpn);
    tailscale::follow(&builder);
    let page: gtk::Widget = object(&builder, "page");
    virtual_networks::follow(&builder, &page);
    proxy::follow(&builder);
    // The page keeps what it shows for as long as it is there, which is as
    // long as Settings runs.
    page.connect_destroy(move |_| {
        let _ = &network;
    });
    page
}

impl Network {
    fn show(self: &Rc<Self>) {
        let snapshot = self.nm.snapshot.borrow();
        self.links.remove_all();
        for link in &snapshot.links {
            self.links.append(&self.link_row(link));
        }
        self.links_group.set_visible(!snapshot.links.is_empty());
        self.vpns.remove_all();
        for vpn in &snapshot.vpns {
            self.vpns.append(&self.vpn_row(vpn));
        }
        self.vpns.set_visible(!snapshot.vpns.is_empty());
        self.vpn_group
            .set_visible(!snapshot.vpns.is_empty() || self.vpn_import.is_visible());
    }

    fn vpn_row(self: &Rc<Self>, vpn: &Vpn) -> adw::ActionRow {
        let on = vpn.active.is_some();
        let switch = gtk::Switch::builder()
            .active(on)
            .valign(gtk::Align::Center)
            .build();
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&vpn.name))
            .activatable_widget(&switch)
            .build();
        row.add_prefix(&gtk::Image::from_icon_name("network-vpn-symbolic"));
        let in_use = (vpn.active.clone()).map(|active| InUse::Vpn { active });
        row.add_suffix(&self.details_button(&vpn.path, &vpn.name, in_use));
        row.add_suffix(&switch);
        let (weak, turned) = (Rc::downgrade(self), vpn.clone());
        switch.connect_active_notify(move |switch| {
            let Some(network) = weak.upgrade() else {
                return;
            };
            match (&turned.active, switch.is_active()) {
                (None, true) => network.nm.call(
                    PATH,
                    MANAGER,
                    "ActivateConnection",
                    Some(
                        (
                            object_path(&turned.path),
                            object_path("/"),
                            object_path("/"),
                        )
                            .to_variant(),
                    ),
                ),
                (Some(active), false) => network.nm.call(
                    PATH,
                    MANAGER,
                    "DeactivateConnection",
                    Some((object_path(active),).to_variant()),
                ),
                _ => {}
            }
        });
        row
    }

    fn details_button(
        self: &Rc<Self>,
        path: &str,
        title: &str,
        in_use: Option<InUse>,
    ) -> gtk::Button {
        let button = gtk::Button::builder()
            .icon_name("view-more-symbolic")
            .tooltip_text(gettext("Details"))
            .valign(gtk::Align::Center)
            .css_classes(["flat"])
            .build();
        let (weak, path, title) = (Rc::downgrade(self), path.to_owned(), title.to_owned());
        button.connect_clicked(move |button| {
            if let Some(network) = weak.upgrade() {
                connection_details::show(&network.nm, &path, &title, in_use.clone(), button);
            }
        });
        button
    }

    fn link_row(self: &Rc<Self>, link: &Link) -> adw::ActionRow {
        let switch = gtk::Switch::builder()
            .active(link.on())
            .valign(gtk::Align::Center)
            // A port with no cable in it has nothing to bring up.
            .sensitive(link.on() || link.state > UNAVAILABLE)
            .build();
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&link.title()))
            .subtitle(glib::markup_escape_text(&link.status()))
            .activatable_widget(&switch)
            .build();
        row.add_prefix(&gtk::Image::from_icon_name(link.icon()));
        if let Some(saved) = &link.saved {
            let in_use = InUse::Device {
                device: link.path.clone(),
            };
            row.add_suffix(&self.details_button(saved, &link.title(), Some(in_use)));
        }
        row.add_suffix(&switch);
        let (weak, link) = (Rc::downgrade(self), link.clone());
        switch.connect_active_notify(move |switch| {
            if let Some(network) = weak.upgrade()
                && switch.is_active() != link.on()
            {
                network.set_link_on(&link, switch.is_active());
            }
        });
        row
    }

    fn set_link_on(&self, link: &Link, on: bool) {
        if on {
            self.nm.call(
                PATH,
                MANAGER,
                "ActivateConnection",
                Some((object_path("/"), object_path(&link.path), object_path("/")).to_variant()),
            );
        } else {
            self.nm.call(&link.path, DEVICE, "Disconnect", None);
        }
    }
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
        let (connection, saved) = if state == ACTIVATED {
            let active =
                properties(connection, &path_of(&device, "ActiveConnection"), ACTIVE).await;
            (get(&active, "Id"), Some(path_of(&active, "Connection")))
        } else {
            (None, None)
        };
        snapshot.links.push(Link {
            path,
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
    snapshot.vpns = vpns(connection, &saved, &paths_of(&manager, "ActiveConnections")).await;
    snapshot
}

fn import_vpn(button: &gtk::Button) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some(&gettext("VPN Configurations")));
    for pattern in ["*.conf", "*.ovpn"] {
        filter.add_pattern(pattern);
    }
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder()
        .title(gettext("Import a VPN"))
        .filters(&filters)
        .build();
    let window = button.root().and_downcast::<gtk::Window>();
    let button = button.clone();
    glib::spawn_future_local(async move {
        let Ok(file) = dialog.open_future(window.as_ref()).await else {
            return;
        };
        let Some(path) = file.path() else {
            return;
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
            let alert = adw::AlertDialog::new(
                Some(&gettext("The VPN Was Not Imported")),
                Some(told.trim()),
            );
            alert.add_response("close", &gettext("_Close"));
            alert.choose_future(Some(&button)).await;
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
