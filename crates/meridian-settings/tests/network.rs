use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::*;

const NM: &str = "/org/freedesktop/NetworkManager";
const WIRED: &str = "/org/freedesktop/NetworkManager/Devices/1";
const WIFI: &str = "/org/freedesktop/NetworkManager/Devices/2";
const PORT: &str = "/org/freedesktop/NetworkManager/Devices/3";
const PHONE: &str = "/org/freedesktop/NetworkManager/Devices/4";
const HOME: &str = "/org/freedesktop/NetworkManager/AccessPoint/1";
const CAFE: &str = "/org/freedesktop/NetworkManager/AccessPoint/2";
const OFFICE: &str = "/org/freedesktop/NetworkManager/AccessPoint/3";
const ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/1";
const SAVED_HOME: &str = "/org/freedesktop/NetworkManager/Settings/1";
const SAVED_WORK: &str = "/org/freedesktop/NetworkManager/Settings/2";
const SAVED_WIRED: &str = "/org/freedesktop/NetworkManager/Settings/3";
const WIRED_IP4: &str = "/org/freedesktop/NetworkManager/IP4Config/1";
const MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager">
  <method name="ActivateConnection">
    <arg type="o" direction="in"/><arg type="o" direction="in"/><arg type="o" direction="in"/>
    <arg type="o" direction="out"/>
  </method>
  <method name="AddAndActivateConnection">
    <arg type="a{sa{sv}}" direction="in"/><arg type="o" direction="in"/><arg type="o" direction="in"/>
    <arg type="o" direction="out"/><arg type="o" direction="out"/>
  </method>
  <method name="DeactivateConnection"><arg type="o" direction="in"/></method>
  <property name="Devices" type="ao" access="read"/>
  <property name="ActiveConnections" type="ao" access="read"/>
  <property name="WirelessEnabled" type="b" access="readwrite"/>
</interface></node>"#;
const DEVICE_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Device">
  <method name="Disconnect"/>
  <property name="DeviceType" type="u" access="read"/>
  <property name="State" type="u" access="read"/>
  <property name="Managed" type="b" access="read"/>
  <property name="ActiveConnection" type="o" access="read"/>
  <property name="Udi" type="s" access="read"/>
  <property name="Ip4Config" type="o" access="read"/>
</interface></node>"#;
const ETHERNET_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Device.Wired">
  <property name="Speed" type="u" access="read"/>
</interface></node>"#;
const IP4_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.IP4Config">
  <property name="AddressData" type="aa{sv}" access="read"/>
  <property name="Gateway" type="s" access="read"/>
  <property name="NameserverData" type="aa{sv}" access="read"/>
</interface></node>"#;
const NM_BLUETOOTH_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Device.Bluetooth">
  <property name="Name" type="s" access="read"/>
</interface></node>"#;
const WIRELESS_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Device.Wireless">
  <property name="AccessPoints" type="ao" access="read"/>
  <property name="ActiveAccessPoint" type="o" access="read"/>
</interface></node>"#;
const ACCESS_POINT_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.AccessPoint">
  <property name="Ssid" type="ay" access="read"/>
  <property name="Strength" type="y" access="read"/>
  <property name="Flags" type="u" access="read"/>
  <property name="WpaFlags" type="u" access="read"/>
  <property name="RsnFlags" type="u" access="read"/>
</interface></node>"#;
const ACTIVE_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Connection.Active">
  <property name="Id" type="s" access="read"/>
  <property name="Connection" type="o" access="read"/>
</interface></node>"#;
const SETTINGS_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Settings">
  <method name="ListConnections"><arg type="ao" direction="out"/></method>
</interface></node>"#;
const CONNECTION_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Settings.Connection">
  <method name="GetSettings"><arg type="a{sa{sv}}" direction="out"/></method>
  <method name="GetSecrets"><arg type="s" direction="in"/><arg type="a{sa{sv}}" direction="out"/></method>
  <method name="Update"><arg type="a{sa{sv}}" direction="in"/></method>
  <method name="Delete"/>
</interface></node>"#;

const ADAPTER: &str = "/org/bluez/hci0";
const HEADPHONES: &str = "/org/bluez/hci0/dev_00_11_22_33_44_55";
const SPEAKER: &str = "/org/bluez/hci0/dev_66_77_88_99_AA_BB";
const OBJECT_MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.DBus.ObjectManager">
  <method name="GetManagedObjects"><arg type="a{oa{sa{sv}}}" direction="out"/></method>
</interface></node>"#;
const ADAPTER_XML: &str = r#"<node><interface name="org.bluez.Adapter1">
  <method name="StartDiscovery"/>
  <method name="StopDiscovery"/>
  <method name="RemoveDevice"><arg type="o" direction="in"/></method>
  <property name="Powered" type="b" access="readwrite"/>
  <property name="Alias" type="s" access="readwrite"/>
  <property name="Discoverable" type="b" access="readwrite"/>
</interface></node>"#;
const DEVICE_BLUETOOTH_XML: &str = r#"<node><interface name="org.bluez.Device1">
  <method name="Connect"/>
  <method name="Disconnect"/>
  <method name="Pair"/>
  <property name="Alias" type="s" access="readwrite"/>
  <property name="Trusted" type="b" access="readwrite"/>
</interface></node>"#;

fn path(path: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(path.to_owned()).expect("a path")
}

fn paths(list: &[&str]) -> OwnedValue {
    value(list.iter().map(|each| path(each)).collect::<Vec<_>>())
}

fn access_point(name: &str, strength: u8, secured: bool) -> [(&'static str, OwnedValue); 5] {
    [
        ("Ssid", value(name.as_bytes().to_vec())),
        ("Strength", value(strength)),
        ("Flags", value(u32::from(secured))),
        ("WpaFlags", value(0u32)),
        ("RsnFlags", value(0u32)),
    ]
}

fn network_manager(session: &Session) -> Service {
    let builder = Service::builder("org.freedesktop.NetworkManager")
        .object_with_properties(
            NM,
            MANAGER_XML,
            [
                ("Devices", paths(&[PORT, WIRED, PHONE, WIFI])),
                ("ActiveConnections", paths(&[ACTIVE])),
                ("WirelessEnabled", value(true)),
            ],
            |call, _| Ok(manager_called(call)),
        )
        .object_with_properties(
            WIRED,
            DEVICE_XML,
            [
                ("DeviceType", value(1u32)),
                ("State", value(100u32)),
                ("Managed", value(true)),
                ("ActiveConnection", value(path(ACTIVE))),
                (
                    "Udi",
                    value("/sys/devices/pci0000:00/0000:00:14.0/usb1/1-2/1-2:1.0/net/usb0"),
                ),
                ("Ip4Config", value(path(WIRED_IP4))),
            ],
            |_, _| Ok(Reply::empty()),
        )
        .properties(
            PORT,
            DEVICE_XML,
            [
                ("DeviceType", value(1u32)),
                ("State", value(20u32)),
                ("Managed", value(true)),
                ("ActiveConnection", value(path("/"))),
                (
                    "Udi",
                    value("/sys/devices/pci0000:00/0000:00:1f.6/net/enp0s31f6"),
                ),
            ],
        )
        .properties(
            PHONE,
            DEVICE_XML,
            [
                ("DeviceType", value(5u32)),
                ("State", value(30u32)),
                ("Managed", value(true)),
                ("ActiveConnection", value(path("/"))),
            ],
        )
        .properties(PHONE, NM_BLUETOOTH_XML, [("Name", value("Pixel"))])
        .properties(
            WIFI,
            DEVICE_XML,
            [
                ("DeviceType", value(2u32)),
                ("State", value(30u32)),
                ("Managed", value(true)),
                ("ActiveConnection", value(path("/"))),
            ],
        )
        .properties(
            WIFI,
            WIRELESS_XML,
            [
                ("AccessPoints", paths(&[HOME, CAFE, OFFICE])),
                ("ActiveAccessPoint", value(path("/"))),
            ],
        )
        .properties(HOME, ACCESS_POINT_XML, access_point("Home", 80, true))
        .properties(CAFE, ACCESS_POINT_XML, access_point("Cafe", 40, false))
        .properties(OFFICE, ACCESS_POINT_XML, access_point("Office", 60, true))
        .properties(
            ACTIVE,
            ACTIVE_XML,
            [
                ("Id", value("Wired connection 1")),
                ("Connection", value(path(SAVED_WIRED))),
            ],
        )
        .object(&format!("{NM}/Settings"), SETTINGS_XML, |_| {
            Ok(Reply::with((vec![path(SAVED_HOME), path(SAVED_WORK)],)))
        });
    wired(home(work(builder))).start(session.system_bus().address())
}

fn wired(builder: ServiceBuilder) -> ServiceBuilder {
    let address = |address: &str| HashMap::from([("address", Value::from(address.to_owned()))]);
    builder
        .properties(WIRED, ETHERNET_XML, [("Speed", value(1000u32))])
        .properties(
            WIRED_IP4,
            IP4_XML,
            [
                ("AddressData", value(vec![address("192.168.1.20")])),
                ("Gateway", value("192.168.1.1")),
                ("NameserverData", value(vec![address("192.168.1.1")])),
            ],
        )
        .object(SAVED_WIRED, CONNECTION_XML, |call| {
            if call.method != "GetSettings" {
                return Ok(Reply::empty());
            }
            let settings: HashMap<&str, HashMap<&str, OwnedValue>> = HashMap::from([(
                "connection",
                HashMap::from([
                    ("id", value("Wired connection 1")),
                    ("type", value("802-3-ethernet")),
                ]),
            )]);
            Ok(Reply::with((settings,)))
        })
}

fn home(builder: ServiceBuilder) -> ServiceBuilder {
    builder.object(SAVED_HOME, CONNECTION_XML, |call| {
        let settings: HashMap<&str, HashMap<&str, OwnedValue>> = match call.method.as_str() {
            "GetSettings" => HashMap::from([
                (
                    "connection",
                    HashMap::from([("id", value("Home")), ("type", value("802-11-wireless"))]),
                ),
                (
                    "802-11-wireless",
                    HashMap::from([("ssid", value(b"Home".to_vec()))]),
                ),
                (
                    "802-11-wireless-security",
                    HashMap::from([("key-mgmt", value("wpa-psk"))]),
                ),
            ]),
            "GetSecrets" => HashMap::from([(
                "802-11-wireless-security",
                HashMap::from([("psk", value("correct horse"))]),
            )]),
            _ => return Ok(Reply::empty()),
        };
        Ok(Reply::with((settings,)))
    })
}

fn manager_called(call: &Call) -> Reply {
    match call.method.as_str() {
        "ActivateConnection" => Reply::with((path(ACTIVE),)),
        "DeactivateConnection" => Reply::empty(),
        _ => Reply::with((path(SAVED_HOME), path(ACTIVE))),
    }
}

fn work(builder: ServiceBuilder) -> ServiceBuilder {
    builder.object(SAVED_WORK, CONNECTION_XML, |call| {
        if call.method != "GetSettings" {
            return Ok(Reply::empty());
        }
        let settings: HashMap<&str, HashMap<&str, OwnedValue>> = HashMap::from([(
            "connection",
            HashMap::from([("id", value("Work")), ("type", value("wireguard"))]),
        )]);
        Ok(Reply::with((settings,)))
    })
}

type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

fn clone_objects(objects: &ManagedObjects) -> ManagedObjects {
    objects
        .iter()
        .map(|(object, interfaces)| {
            let interfaces = interfaces
                .iter()
                .map(|(iface, props)| {
                    let props = props
                        .iter()
                        .map(|(name, val)| (name.clone(), val.try_clone().expect("value")))
                        .collect();
                    (iface.clone(), props)
                })
                .collect();
            (object.clone(), interfaces)
        })
        .collect()
}

fn bluez(session: &Session) -> Service {
    let adapter = || {
        [
            ("Powered", value(true)),
            ("Alias", value("Desk")),
            ("Discoverable", value(false)),
        ]
    };
    let managed = |interface: &str, properties: Vec<(&str, OwnedValue)>| {
        HashMap::from([(
            interface.to_owned(),
            properties
                .into_iter()
                .map(|(name, prop)| (name.to_owned(), prop))
                .collect::<HashMap<String, OwnedValue>>(),
        )])
    };
    let objects: ManagedObjects = HashMap::from([
        (
            path(ADAPTER),
            managed("org.bluez.Adapter1", adapter().into()),
        ),
        (
            path(HEADPHONES),
            [
                managed(
                    "org.bluez.Device1",
                    vec![
                        ("Alias", value("Headphones")),
                        ("Name", value("Headphones")),
                        ("Address", value("00:11:22:33:44:55")),
                        ("Paired", value(true)),
                        ("Connected", value(false)),
                        ("Trusted", value(false)),
                        ("Icon", value("audio-headphones")),
                    ],
                ),
                managed("org.bluez.Battery1", vec![("Percentage", value(80u8))]),
            ]
            .into_iter()
            .flatten()
            .collect(),
        ),
        (
            path(SPEAKER),
            managed(
                "org.bluez.Device1",
                vec![
                    ("Alias", value("Speaker")),
                    ("Name", value("Speaker")),
                    ("Paired", value(false)),
                    ("Connected", value(false)),
                ],
            ),
        ),
    ]);
    // The adapter as it is now, once the service has it.
    let live: Arc<Mutex<Option<Properties>>> = Arc::default();
    let read = Arc::clone(&live);
    let service = Service::builder("org.bluez")
        .object("/", OBJECT_MANAGER_XML, move |_| {
            let mut objects = clone_objects(&objects);
            if let Some(now) = read.lock().expect("adapter").as_ref() {
                let kept = objects
                    .get_mut(&path(ADAPTER))
                    .and_then(|interfaces| interfaces.get_mut("org.bluez.Adapter1"))
                    .expect("the adapter");
                for (name, prop) in kept.iter_mut() {
                    if let Some(current) = now.get(name) {
                        *prop = current;
                    }
                }
            }
            Ok(Reply::with((objects,)))
        })
        .object_with_properties(ADAPTER, ADAPTER_XML, adapter(), |_, _| Ok(Reply::empty()))
        .object_with_properties(
            HEADPHONES,
            DEVICE_BLUETOOTH_XML,
            [("Alias", value("Headphones")), ("Trusted", value(false))],
            |_, _| Ok(Reply::empty()),
        )
        .object_with_properties(
            SPEAKER,
            DEVICE_BLUETOOTH_XML,
            [("Alias", value("Speaker")), ("Trusted", value(false))],
            |_, _| Ok(Reply::empty()),
        )
        .start(session.system_bus().address());
    live.lock()
        .expect("adapter")
        .replace(service.properties_of(ADAPTER, "org.bluez.Adapter1").clone());
    service
}

struct Page {
    settings: Settings,
    network: Service,
    bluetooth: Service,
}

fn open(page: super::Page) -> Page {
    open_prepared(page, |_| {})
}

const TAILNET: &str = r#"{"BackendState": "Running",
        "Self": {"HostName": "desk", "DNSName": "desk.example.ts.net.", "TailscaleIPs": ["100.64.0.1"]},
        "Peer": {
            "a": {"ID": "n2", "DNSName": "router.example.ts.net.", "Online": true, "ExitNodeOption": true},
            "b": {"ID": "n3", "DNSName": "phone.example.ts.net.", "Online": true}
        }}"#;

fn open_with_tailscale(operator: bool) -> (Page, Tailscaled) {
    let mut tailscaled = None;
    let page = open_prepared(super::Page::Network, |session| {
        tailscaled = Some(Tailscaled::start(session, TAILNET, operator));
    });
    let tailscaled = tailscaled.unwrap();
    wait_until("Tailscale read", || tailscaled.reads() > 0);
    page.settings.session.compositor().settle();
    (page, tailscaled)
}

fn open_prepared(page: super::Page, prepare: impl FnOnce(&Session)) -> Page {
    let mut services = Vec::new();
    let settings = Settings::prepared(
        Session::builder().size(1600, 1100).system_bus(),
        |session| {
            services.push(network_manager(session));
            services.push(bluez(session));
            // No virtual networks, whatever this computer has.
            fake_virsh(session, "#!/bin/sh\nexit 1\n");
            prepare(session);
        },
    )
    .tall(1100);
    settings.open(page);
    let bluetooth = services.pop().unwrap();
    let network = services.pop().unwrap();
    // The last each is asked before the page shows what it has.
    if matches!(page, super::Page::Bluetooth) {
        wait_until("the devices read", || {
            !bluetooth.calls_to("GetManagedObjects").is_empty()
        });
    } else {
        wait_until("the networks read", || {
            !network.calls_to("GetSettings").is_empty()
        });
    }
    settings.session.compositor().settle();
    Page {
        settings,
        network,
        bluetooth,
    }
}

#[track_caller]
fn wait_call(service: &Service, path: &str, method: &str) -> Call {
    wait_until(&format!("{method} called on {path}"), || {
        service
            .calls_to(method)
            .iter()
            .any(|call| call.path == path)
    });
    service
        .calls_to(method)
        .into_iter()
        .find(|call| call.path == path)
        .expect("call")
}

#[track_caller]
fn wait_set(service: &Service, path: &str, name: &str, expected: &OwnedValue) {
    wait_until(&format!("{name} set to {expected:?}"), || {
        service.calls_to("Set").iter().any(|call| {
            call.path == path
                && call
                    .try_args::<(String, OwnedValue)>()
                    .is_ok_and(|(prop, val)| prop == name && &val == expected)
        })
    });
}

fn joined(page: &Page) -> (HashMap<String, HashMap<String, OwnedValue>>, String, String) {
    let (settings, device, point): (
        HashMap<String, HashMap<String, OwnedValue>>,
        OwnedObjectPath,
        OwnedObjectPath,
    ) = wait_call(&page.network, NM, "AddAndActivateConnection").args();
    (settings, device.to_string(), point.to_string())
}

#[test]
fn a_vpn_brought_up() {
    let page = open(super::Page::Network);
    page.settings.click_on(Role::ToggleButton, "Work");
    let (saved, _, _): (OwnedObjectPath, OwnedObjectPath, OwnedObjectPath) =
        wait_call(&page.network, NM, "ActivateConnection").args();
    assert_eq!(saved.as_str(), SAVED_WORK);
}

#[test]
fn a_cable_s_connection_kept_from_joining_by_itself() {
    let page = open(super::Page::Network);
    page.settings.click_within(
        &[(Role::ToggleButton, "USB Ethernet")],
        Role::Button,
        "Details",
    );
    wait_call(&page.network, SAVED_WIRED, "GetSettings");
    page.settings.session.compositor().settle();
    page.settings
        .click_on(Role::ToggleButton, "Connect Automatically");
    let settings: HashMap<String, HashMap<String, OwnedValue>> =
        wait_call(&page.network, SAVED_WIRED, "Update").args();
    assert_eq!(settings["connection"]["autoconnect"], value(false));
}

fn fake_virsh(session: &Session, script: &str) {
    let bin = session.directory().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("virsh"), script).unwrap();
    std::fs::set_permissions(
        bin.join("virsh"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
}

const VIRSH: &str = r#"#!/bin/sh
shift 3
case "$1" in
net-list) echo default ;;
net-info) printf 'Name: default\nActive: yes\nBridge: virbr0\n' ;;
net-dumpxml) echo "<network><ip address='192.168.122.1' netmask='255.255.255.0'/></network>" ;;
list) echo fedora ;;
domiflist) printf ' Interface Type Source Model MAC\n----\n vnet0 network default virtio 52:54:00:00:00:01\n' ;;
esac
"#;

#[test]
fn a_virtual_network_shows_its_machines() {
    let page = open_prepared(super::Page::Network, |session| fake_virsh(session, VIRSH));
    // Listed once the page is shown and libvirt read.
    let network = page.settings.view(&[], Role::Button, "default");
    let fedora = || {
        let views = page.settings.access().views(APPLICATION);
        views.into_iter().find(|view| view.name.contains("fedora"))
    };
    assert_eq!(fedora(), None, "unfolded at first");
    page.settings.click(network.middle().0, network.middle().1);
    wait_until("Fedora under it", || {
        fedora().is_some_and(|fedora| fedora.y >= network.y + network.height)
    });
}

#[test]
fn airplane_mode_is_switched_on_the_network_page() {
    let page = open(super::Page::Network);
    let airplane_mode = || {
        (page.settings.session.config())
            .get::<groups::Toggles>()
            .airplane_mode
    };
    page.settings.click_on(Role::ToggleButton, "Airplane Mode");
    wait_until("Airplane Mode on", airplane_mode);
    page.settings.click_on(Role::ToggleButton, "Airplane Mode");
    wait_until("Airplane Mode off", || !airplane_mode());
}

#[test]
fn a_vpn_removed() {
    let page = open(super::Page::Network);
    page.settings
        .click_within(&[(Role::ToggleButton, "Work")], Role::Button, "Details");
    wait_call(&page.network, SAVED_WORK, "GetSettings");
    page.settings.session.compositor().settle();
    page.settings
        .click_on(Role::Button, "Remove This Connection");
    wait_call(&page.network, SAVED_WORK, "Delete");
}

#[test]
fn wifi_switched_off() {
    let page = open(super::Page::Wifi);
    page.settings.click_on(Role::ToggleButton, "Wi-Fi");
    assert_eq!(
        wait_call(&page.network, NM, "Set").args::<(String, OwnedValue)>(),
        ("WirelessEnabled".to_owned(), value(false))
    );
}

#[test]
fn a_known_network_joined_as_saved() {
    let page = open(super::Page::Wifi);
    page.settings.click_on(Role::Button, "Home");
    let (saved, device, point): (OwnedObjectPath, OwnedObjectPath, OwnedObjectPath) =
        wait_call(&page.network, NM, "ActivateConnection").args();
    assert_eq!(
        (saved.as_str(), device.as_str(), point.as_str()),
        (SAVED_HOME, WIFI, HOME)
    );
}

#[test]
fn an_open_network_joined() {
    let page = open(super::Page::Wifi);
    page.settings.click_on(Role::Button, "Cafe");
    let (settings, device, point) = joined(&page);
    assert_eq!(settings, HashMap::default());
    assert_eq!((device.as_str(), point.as_str()), (WIFI, CAFE));
}

#[test]
fn a_network_joined_with_its_password() {
    let page = open(super::Page::Wifi);
    let (x, y) = page.settings.place(Role::Button, "Office");
    page.settings.click_to_open(x, y);
    page.settings
        .session
        .compositor()
        .type_text("correct horse");
    page.settings.session.compositor().settle();
    page.settings.keys(&["Return"]);
    let (settings, device, point) = joined(&page);
    let security = &settings["802-11-wireless-security"];
    assert_eq!(security["psk"], value("correct horse"));
    assert_eq!(security["key-mgmt"], value("wpa-psk"));
    assert_eq!((device.as_str(), point.as_str()), (WIFI, OFFICE));
}

fn open_home_details(page: &Page) {
    page.settings
        .click_within(&[(Role::Panel, "Known Networks")], Role::Button, "Details");
    wait_call(&page.network, SAVED_HOME, "GetSettings");
    page.settings.session.compositor().settle();
}

#[test]
fn a_known_network_forgotten() {
    let page = open(super::Page::Wifi);
    open_home_details(&page);
    page.settings.click_on(Role::Button, "Forget This Network");
    wait_call(&page.network, SAVED_HOME, "Delete");
}

#[test]
fn a_known_network_made_metered() {
    let page = open(super::Page::Wifi);
    open_home_details(&page);
    page.settings.click_on(Role::ToggleButton, "Metered");
    let settings: HashMap<String, HashMap<String, OwnedValue>> =
        wait_call(&page.network, SAVED_HOME, "Update").args();
    assert_eq!(settings["connection"]["metered"], value(1i32));
    // The rest is written back as it was saved.
    assert_eq!(settings["802-11-wireless"]["ssid"], value(b"Home".to_vec()));
}

#[test]
fn a_known_network_s_password_shown() {
    let page = open(super::Page::Wifi);
    open_home_details(&page);
    page.settings.click_on(Role::Button, "Show");
    let setting: String = wait_call(&page.network, SAVED_HOME, "GetSecrets").args();
    assert_eq!(setting, "802-11-wireless-security");
}

#[test]
fn a_hidden_network_joined() {
    let page = open(super::Page::Wifi);
    let (x, y) = page.settings.place(Role::Button, "Other Network…");
    page.settings.click_to_open(x, y);
    page.settings.session.compositor().type_text("Attic");
    page.settings.session.compositor().settle();
    page.settings.click_on(Role::Button, "Join");
    let (settings, device, point) = joined(&page);
    let wireless = &settings["802-11-wireless"];
    assert_eq!(wireless["ssid"], value(b"Attic".to_vec()));
    assert_eq!(wireless["hidden"], value(true));
    assert!(!settings.contains_key("802-11-wireless-security"));
    assert_eq!((device.as_str(), point.as_str()), (WIFI, "/"));
}

#[test]
fn bluetooth_turned_off() {
    let page = open(super::Page::Bluetooth);
    page.settings.click_on(Role::ToggleButton, "Bluetooth");
    wait_set(&page.bluetooth, ADAPTER, "Powered", &value(false));
}

#[test]
fn paired_headphones_connected() {
    let page = open(super::Page::Bluetooth);
    page.settings.click_on(Role::Panel, "Headphones");
    wait_call(&page.bluetooth, HEADPHONES, "Connect");
}

fn open_headphones_details(page: &Page) {
    let (x, y) =
        page.settings
            .place_within(&[(Role::Panel, "Headphones")], Role::Button, "Details");
    page.settings.click_to_open(x, y);
}

#[test]
fn paired_headphones_forgotten() {
    let page = open(super::Page::Bluetooth);
    open_headphones_details(&page);
    page.settings.click_on(Role::Button, "Forget This Device");
    let device: OwnedObjectPath = wait_call(&page.bluetooth, ADAPTER, "RemoveDevice").args();
    assert_eq!(device.as_str(), HEADPHONES);
}

#[test]
fn paired_headphones_trusted() {
    let page = open(super::Page::Bluetooth);
    open_headphones_details(&page);
    page.settings
        .click_on(Role::ToggleButton, "Connect Automatically");
    assert_eq!(
        wait_call(&page.bluetooth, HEADPHONES, "Set").args::<(String, OwnedValue)>(),
        ("Trusted".to_owned(), value(true))
    );
}

#[test]
fn the_computer_renamed() {
    let page = open(super::Page::Bluetooth);
    page.settings.click_on(Role::Entry, "Name");
    page.settings
        .keys(&["End", "BackSpace", "BackSpace", "BackSpace", "BackSpace"]);
    page.settings.session.compositor().type_text("Studio");
    page.settings.keys(&["Return"]);
    wait_set(&page.bluetooth, ADAPTER, "Alias", &value("Studio"));
}

#[test]
fn visible_while_open() {
    let page = open(super::Page::Bluetooth);
    wait_set(&page.bluetooth, ADAPTER, "Discoverable", &value(true));
}

#[test]
fn hidden_again_as_the_window_closes() {
    let mut page = open(super::Page::Bluetooth);
    wait_set(&page.bluetooth, ADAPTER, "Discoverable", &value(true));
    page.settings
        .session
        .compositor()
        .close(page.settings.window);
    assert!(page.settings.app.wait().success());
    wait_set(&page.bluetooth, ADAPTER, "Discoverable", &value(false));
}

#[test]
fn visible_again_once_bluez_hides_it() {
    let page = open(super::Page::Bluetooth);
    wait_set(&page.bluetooth, ADAPTER, "Discoverable", &value(true));
    let adapter = page.bluetooth.properties_of(ADAPTER, "org.bluez.Adapter1");
    adapter.set("Discoverable", value(true));
    // Read as visible, past the page's wait for changes to settle.
    std::thread::sleep(std::time::Duration::from_millis(500));
    // BlueZ's discoverable timeout running out.
    adapter.set("Discoverable", value(false));
    wait_until("visibility asked again", || {
        page.bluetooth
            .calls_to("Set")
            .iter()
            .filter(|call| {
                call.path == ADAPTER
                    && call.try_args::<(String, OwnedValue)>().ok()
                        == Some(("Discoverable".to_owned(), value(true)))
            })
            .count()
            == 2
    });
}

#[test]
fn a_speaker_nearby_paired_and_connected() {
    let page = open(super::Page::Bluetooth);
    page.settings.click_on(Role::Button, "Speaker");
    wait_call(&page.bluetooth, SPEAKER, "Connect");
    let calls: Vec<_> = page
        .bluetooth
        .calls()
        .into_iter()
        .filter(|call| call.path == SPEAKER)
        .map(|call| call.method)
        .collect();
    assert_eq!(calls, ["Pair", "Set", "Connect"]);
}

#[test]
fn looked_around_while_open() {
    let page = open(super::Page::Bluetooth);
    wait_call(&page.bluetooth, ADAPTER, "StartDiscovery");
}

#[test]
fn tailscale_brought_down() {
    let (page, tailscaled) = open_with_tailscale(true);
    page.settings.click_on(Role::ToggleButton, "Tailscale");
    wait_until("Tailscale asked down", || {
        tailscaled
            .edits()
            .iter()
            .any(|edit| edit.contains(r#""WantRunning":false"#))
    });
}

#[test]
fn tailscale_shown_as_it_is_once_refused() {
    let (page, tailscaled) = open_with_tailscale(true);
    tailscaled.refuse_edits();
    let before = tailscaled.reads();
    page.settings.click_on(Role::ToggleButton, "Tailscale");
    wait_until("Tailscale read again", || tailscaled.reads() > before);
}

#[test]
fn an_exit_node_chosen() {
    let (page, tailscaled) = open_with_tailscale(true);
    let (x, y) = page.settings.place(Role::ComboBox, "Exit Node");
    page.settings.click_to_open(x, y);
    page.settings.click_on(Role::RadioMenuItem, "router");
    wait_until("Router asked for", || {
        tailscaled
            .edits()
            .iter()
            .any(|edit| edit.contains(r#""ExitNodeID":"n2""#))
    });
}

#[test]
fn a_phone_sharing_over_usb_is_taken_down() {
    let page = open(super::Page::Network);
    page.settings.click_on(Role::ToggleButton, "USB Ethernet");
    wait_call(&page.network, WIRED, "Disconnect");
}

#[test]
fn a_phone_is_brought_up_over_bluetooth() {
    let page = open(super::Page::Network);
    page.settings.click_on(Role::ToggleButton, "Pixel");
    let (_, device, _): (OwnedObjectPath, OwnedObjectPath, OwnedObjectPath) =
        wait_call(&page.network, NM, "ActivateConnection").args();
    assert_eq!(device.as_str(), PHONE);
}
