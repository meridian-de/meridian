use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use glib::{Variant, prelude::*, variant::ObjectPath};
use meridian_testing::Properties;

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

const AIRPLANE_SWITCH: (i32, i32) = (882, 86);
const USB_SWITCH: (i32, i32) = (882, 219);
const USB_DETAILS: (i32, i32) = (834, 219);
const VIRTUAL_NETWORK: (i32, i32) = (291, 515);
const VIRTUAL_MACHINE: (i32, i32) = (400, 571);
const CONNECT_ON_ITS_OWN: (i32, i32) = (649, 620);
const PHONE_SWITCH: (i32, i32) = (882, 274);
const WIFI_SWITCH: (i32, i32) = (895, 75);
const HOME_ROW: (i32, i32) = (600, 125);
const OFFICE_ROW: (i32, i32) = (600, 180);
const CAFE_ROW: (i32, i32) = (600, 235);
const HOME_DETAILS: (i32, i32) = (886, 425);
const OTHER_NETWORK: (i32, i32) = (353, 291);
const METERED_SWITCH: (i32, i32) = (649, 466);
const SHOW_PASSWORD: (i32, i32) = (636, 598);
const FORGET_HOME: (i32, i32) = (479, 716);
const JOIN_HIDDEN: (i32, i32) = (640, 653);
const WORK_SWITCH: (i32, i32) = (882, 392);
const WORK_DETAILS: (i32, i32) = (834, 392);
const REMOVE_WORK: (i32, i32) = (479, 627);
const BLUETOOTH_SWITCH: (i32, i32) = (895, 80);
const HEADPHONES_ROW: (i32, i32) = (600, 141);
const HEADPHONES_DETAILS: (i32, i32) = (886, 141);
const COMPUTER_NAME: (i32, i32) = (600, 219);
const SPEAKER_ROW: (i32, i32) = (600, 353);
const TRUSTED_SWITCH: (i32, i32) = (640, 676);
const FORGET_HEADPHONES: (i32, i32) = (478, 748);
const TAILSCALE_SWITCH: (i32, i32) = (895, 459);
const EXIT_NODE: (i32, i32) = (872, 558);
const ROUTER_CHOICE: (i32, i32) = (860, 617);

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

fn path(path: &str) -> ObjectPath {
    ObjectPath::try_from(path.to_owned()).unwrap()
}

fn paths(list: &[&str]) -> Variant {
    list.iter()
        .map(|each| path(each))
        .collect::<Vec<_>>()
        .to_variant()
}

fn access_point(name: &str, strength: u8, secured: bool) -> [(&'static str, Variant); 5] {
    [
        ("Ssid", name.as_bytes().to_vec().to_variant()),
        ("Strength", strength.to_variant()),
        ("Flags", u32::from(secured).to_variant()),
        ("WpaFlags", 0u32.to_variant()),
        ("RsnFlags", 0u32.to_variant()),
    ]
}

fn network_manager(session: &Session) -> Service {
    let builder = Service::builder("org.freedesktop.NetworkManager")
        .object_with_properties(
            NM,
            MANAGER_XML,
            &[
                ("Devices", paths(&[PORT, WIRED, PHONE, WIFI])),
                ("ActiveConnections", paths(&[ACTIVE])),
                ("WirelessEnabled", true.to_variant()),
            ],
            |call, _| Ok(manager_called(call)),
        )
        .object_with_properties(
            WIRED,
            DEVICE_XML,
            &[
                ("DeviceType", 1u32.to_variant()),
                ("State", 100u32.to_variant()),
                ("Managed", true.to_variant()),
                ("ActiveConnection", path(ACTIVE).to_variant()),
                (
                    "Udi",
                    "/sys/devices/pci0000:00/0000:00:14.0/usb1/1-2/1-2:1.0/net/usb0".to_variant(),
                ),
                ("Ip4Config", path(WIRED_IP4).to_variant()),
            ],
            |_, _| Ok(None),
        )
        .properties(
            PORT,
            DEVICE_XML,
            &[
                ("DeviceType", 1u32.to_variant()),
                ("State", 20u32.to_variant()),
                ("Managed", true.to_variant()),
                ("ActiveConnection", path("/").to_variant()),
                (
                    "Udi",
                    "/sys/devices/pci0000:00/0000:00:1f.6/net/enp0s31f6".to_variant(),
                ),
            ],
        )
        .properties(
            PHONE,
            DEVICE_XML,
            &[
                ("DeviceType", 5u32.to_variant()),
                ("State", 30u32.to_variant()),
                ("Managed", true.to_variant()),
                ("ActiveConnection", path("/").to_variant()),
            ],
        )
        .properties(PHONE, NM_BLUETOOTH_XML, &[("Name", "Pixel".to_variant())])
        .properties(
            WIFI,
            DEVICE_XML,
            &[
                ("DeviceType", 2u32.to_variant()),
                ("State", 30u32.to_variant()),
                ("Managed", true.to_variant()),
                ("ActiveConnection", path("/").to_variant()),
            ],
        )
        .properties(
            WIFI,
            WIRELESS_XML,
            &[
                ("AccessPoints", paths(&[HOME, CAFE, OFFICE])),
                ("ActiveAccessPoint", path("/").to_variant()),
            ],
        )
        .properties(HOME, ACCESS_POINT_XML, &access_point("Home", 80, true))
        .properties(CAFE, ACCESS_POINT_XML, &access_point("Cafe", 40, false))
        .properties(OFFICE, ACCESS_POINT_XML, &access_point("Office", 60, true))
        .properties(
            ACTIVE,
            ACTIVE_XML,
            &[
                ("Id", "Wired connection 1".to_variant()),
                ("Connection", path(SAVED_WIRED).to_variant()),
            ],
        )
        .object(&format!("{NM}/Settings"), SETTINGS_XML, |_| {
            Ok(Some(
                (vec![path(SAVED_HOME), path(SAVED_WORK)],).to_variant(),
            ))
        });
    wired(home(work(builder))).start(session.system_bus().address())
}

fn wired(builder: ServiceBuilder) -> ServiceBuilder {
    let address = |address: &str| HashMap::from([("address", address.to_variant())]);
    builder
        .properties(WIRED, ETHERNET_XML, &[("Speed", 1000u32.to_variant())])
        .properties(
            WIRED_IP4,
            IP4_XML,
            &[
                ("AddressData", vec![address("192.168.1.20")].to_variant()),
                ("Gateway", "192.168.1.1".to_variant()),
                ("NameserverData", vec![address("192.168.1.1")].to_variant()),
            ],
        )
        .object(SAVED_WIRED, CONNECTION_XML, |call| {
            Ok((call.method == "GetSettings").then(|| {
                let settings: HashMap<&str, HashMap<&str, Variant>> = HashMap::from([(
                    "connection",
                    HashMap::from([
                        ("id", "Wired connection 1".to_variant()),
                        ("type", "802-3-ethernet".to_variant()),
                    ]),
                )]);
                (settings,).to_variant()
            }))
        })
}

fn home(builder: ServiceBuilder) -> ServiceBuilder {
    builder.object(SAVED_HOME, CONNECTION_XML, |call| {
        let settings: HashMap<&str, HashMap<&str, Variant>> = match call.method.as_str() {
            "GetSettings" => HashMap::from([
                (
                    "connection",
                    HashMap::from([
                        ("id", "Home".to_variant()),
                        ("type", "802-11-wireless".to_variant()),
                    ]),
                ),
                (
                    "802-11-wireless",
                    HashMap::from([("ssid", b"Home".to_vec().to_variant())]),
                ),
                (
                    "802-11-wireless-security",
                    HashMap::from([("key-mgmt", "wpa-psk".to_variant())]),
                ),
            ]),
            "GetSecrets" => HashMap::from([(
                "802-11-wireless-security",
                HashMap::from([("psk", "correct horse".to_variant())]),
            )]),
            _ => return Ok(None),
        };
        Ok(Some((settings,).to_variant()))
    })
}

fn manager_called(call: &meridian_testing::Call) -> Option<Variant> {
    match call.method.as_str() {
        "ActivateConnection" => Some((path(ACTIVE),).to_variant()),
        "DeactivateConnection" => None,
        _ => Some((path(SAVED_HOME), path(ACTIVE)).to_variant()),
    }
}

fn work(builder: ServiceBuilder) -> ServiceBuilder {
    builder.object(SAVED_WORK, CONNECTION_XML, |call| {
        Ok((call.method == "GetSettings").then(|| {
            let settings: HashMap<&str, HashMap<&str, Variant>> = HashMap::from([(
                "connection",
                HashMap::from([
                    ("id", "Work".to_variant()),
                    ("type", "wireguard".to_variant()),
                ]),
            )]);
            (settings,).to_variant()
        }))
    })
}

fn bluez(session: &Session) -> Service {
    let adapter = [
        ("Powered", true.to_variant()),
        ("Alias", "Desk".to_variant()),
        ("Discoverable", false.to_variant()),
    ];
    let managed = |interface: &str, properties: &[(&str, Variant)]| {
        HashMap::from([(
            interface.to_owned(),
            properties
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect::<HashMap<String, Variant>>(),
        )])
    };
    let objects = HashMap::from([
        (path(ADAPTER), managed("org.bluez.Adapter1", &adapter)),
        (
            path(HEADPHONES),
            [
                managed(
                    "org.bluez.Device1",
                    &[
                        ("Alias", "Headphones".to_variant()),
                        ("Name", "Headphones".to_variant()),
                        ("Address", "00:11:22:33:44:55".to_variant()),
                        ("Paired", true.to_variant()),
                        ("Connected", false.to_variant()),
                        ("Trusted", false.to_variant()),
                        ("Icon", "audio-headphones".to_variant()),
                    ],
                ),
                managed("org.bluez.Battery1", &[("Percentage", 80u8.to_variant())]),
            ]
            .into_iter()
            .flatten()
            .collect(),
        ),
        (
            path(SPEAKER),
            managed(
                "org.bluez.Device1",
                &[
                    ("Alias", "Speaker".to_variant()),
                    ("Name", "Speaker".to_variant()),
                    ("Paired", false.to_variant()),
                    ("Connected", false.to_variant()),
                ],
            ),
        ),
    ]);
    // The adapter as it is now, once the service has it.
    let live: Arc<Mutex<Option<Properties>>> = Arc::default();
    let read = Arc::clone(&live);
    let service = Service::builder("org.bluez")
        .object("/", OBJECT_MANAGER_XML, move |_| {
            let mut objects = objects.clone();
            if let Some(now) = read.lock().unwrap().as_ref() {
                let kept = objects
                    .get_mut(&path(ADAPTER))
                    .and_then(|interfaces| interfaces.get_mut("org.bluez.Adapter1"))
                    .expect("the adapter");
                for (name, value) in kept.iter_mut() {
                    *value = now.get(name).unwrap_or_else(|| value.clone());
                }
            }
            Ok(Some((objects,).to_variant()))
        })
        .object_with_properties(ADAPTER, ADAPTER_XML, &adapter, |_, _| Ok(None))
        .object_with_properties(
            HEADPHONES,
            DEVICE_BLUETOOTH_XML,
            &[
                ("Alias", "Headphones".to_variant()),
                ("Trusted", false.to_variant()),
            ],
            |_, _| Ok(None),
        )
        .object_with_properties(
            SPEAKER,
            DEVICE_BLUETOOTH_XML,
            &[
                ("Alias", "Speaker".to_variant()),
                ("Trusted", false.to_variant()),
            ],
            |_, _| Ok(None),
        )
        .start(session.system_bus().address());
    live.lock()
        .unwrap()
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
fn wait_call(service: &Service, path: &str, method: &str) -> Variant {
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
        .unwrap()
        .parameters
}

#[track_caller]
fn wait_set(service: &Service, path: &str, name: &str, value: &Variant) {
    wait_until(&format!("{name} set to {value}"), || {
        service.calls_to("Set").iter().any(|call| {
            call.path == path
                && call.parameters.get::<(String, Variant)>()
                    == Some((name.to_owned(), value.clone()))
        })
    });
}

fn joined(page: &Page) -> (HashMap<String, HashMap<String, Variant>>, String, String) {
    let (settings, device, point): (
        HashMap<String, HashMap<String, Variant>>,
        ObjectPath,
        ObjectPath,
    ) = wait_call(&page.network, NM, "AddAndActivateConnection")
        .get()
        .unwrap();
    (settings, device.to_string(), point.to_string())
}

#[test]
fn a_vpn_brought_up() {
    let page = open(super::Page::Network);
    page.settings.click(WORK_SWITCH.0, WORK_SWITCH.1);
    let (saved, _, _): (ObjectPath, ObjectPath, ObjectPath) =
        wait_call(&page.network, NM, "ActivateConnection")
            .get()
            .unwrap();
    assert_eq!(saved.as_str(), SAVED_WORK);
}

#[test]
fn a_cable_s_connection_kept_from_joining_by_itself() {
    let page = open(super::Page::Network);
    page.settings.click(USB_DETAILS.0, USB_DETAILS.1);
    wait_call(&page.network, SAVED_WIRED, "GetSettings");
    page.settings.session.compositor().settle();
    page.settings
        .click(CONNECT_ON_ITS_OWN.0, CONNECT_ON_ITS_OWN.1);
    let (settings,): (HashMap<String, HashMap<String, Variant>>,) =
        wait_call(&page.network, SAVED_WIRED, "Update")
            .get()
            .unwrap();
    assert_eq!(
        settings["connection"]["autoconnect"].get::<bool>(),
        Some(false)
    );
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
    let compositor = page.settings.session.compositor();
    let under = |image: &meridian_testing::Image| {
        (VIRTUAL_MACHINE.0 - 100..VIRTUAL_MACHINE.0 + 100)
            .map(|x| image.pixel(x, VIRTUAL_MACHINE.1))
            .collect::<Vec<_>>()
    };
    // Listed once the page is shown and libvirt read.
    wait_until("the network listed", || {
        let shot = compositor.screenshot();
        shot.pixel(VIRTUAL_NETWORK.0, VIRTUAL_NETWORK.1)
            != shot.pixel(VIRTUAL_NETWORK.0, VIRTUAL_NETWORK.1 + 200)
    });
    compositor.settle();
    let folded = under(&compositor.screenshot());
    page.settings.click(VIRTUAL_NETWORK.0, VIRTUAL_NETWORK.1);
    wait_until("Fedora under it", || {
        under(&compositor.screenshot()) != folded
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
    page.settings.click(AIRPLANE_SWITCH.0, AIRPLANE_SWITCH.1);
    wait_until("Airplane Mode on", airplane_mode);
    page.settings.click(AIRPLANE_SWITCH.0, AIRPLANE_SWITCH.1);
    wait_until("Airplane Mode off", || !airplane_mode());
}

#[test]
fn a_vpn_removed() {
    let page = open(super::Page::Network);
    page.settings.click(WORK_DETAILS.0, WORK_DETAILS.1);
    wait_call(&page.network, SAVED_WORK, "GetSettings");
    page.settings.session.compositor().settle();
    page.settings.click(REMOVE_WORK.0, REMOVE_WORK.1);
    wait_call(&page.network, SAVED_WORK, "Delete");
}

#[test]
fn wifi_switched_off() {
    let page = open(super::Page::Wifi);
    page.settings.click(WIFI_SWITCH.0, WIFI_SWITCH.1);
    assert_eq!(
        wait_call(&page.network, NM, "Set").get::<(String, Variant)>(),
        Some(("WirelessEnabled".to_owned(), false.to_variant()))
    );
}

#[test]
fn a_known_network_joined_as_saved() {
    let page = open(super::Page::Wifi);
    page.settings.click(HOME_ROW.0, HOME_ROW.1);
    let (saved, device, point): (ObjectPath, ObjectPath, ObjectPath) =
        wait_call(&page.network, NM, "ActivateConnection")
            .get()
            .unwrap();
    assert_eq!(
        (saved.as_str(), device.as_str(), point.as_str()),
        (SAVED_HOME, WIFI, HOME)
    );
}

#[test]
fn an_open_network_joined() {
    let page = open(super::Page::Wifi);
    page.settings.click(CAFE_ROW.0, CAFE_ROW.1);
    let (settings, device, point) = joined(&page);
    assert!(settings.is_empty());
    assert_eq!((device.as_str(), point.as_str()), (WIFI, CAFE));
}

#[test]
fn a_network_joined_with_its_password() {
    let page = open(super::Page::Wifi);
    page.settings.click_to_open(OFFICE_ROW.0, OFFICE_ROW.1);
    page.settings
        .session
        .compositor()
        .type_text("correct horse");
    page.settings.session.compositor().settle();
    page.settings.keys(&["Return"]);
    let (settings, device, point) = joined(&page);
    let security = &settings["802-11-wireless-security"];
    assert_eq!(security["psk"].str(), Some("correct horse"));
    assert_eq!(security["key-mgmt"].str(), Some("wpa-psk"));
    assert_eq!((device.as_str(), point.as_str()), (WIFI, OFFICE));
}

fn open_home_details(page: &Page) {
    page.settings.click(HOME_DETAILS.0, HOME_DETAILS.1);
    wait_call(&page.network, SAVED_HOME, "GetSettings");
    page.settings.session.compositor().settle();
}

#[test]
fn a_known_network_forgotten() {
    let page = open(super::Page::Wifi);
    open_home_details(&page);
    page.settings.click(FORGET_HOME.0, FORGET_HOME.1);
    wait_call(&page.network, SAVED_HOME, "Delete");
}

#[test]
fn a_known_network_made_metered() {
    let page = open(super::Page::Wifi);
    open_home_details(&page);
    page.settings.click(METERED_SWITCH.0, METERED_SWITCH.1);
    let (settings,): (HashMap<String, HashMap<String, Variant>>,) =
        wait_call(&page.network, SAVED_HOME, "Update")
            .get()
            .unwrap();
    assert_eq!(settings["connection"]["metered"].get::<i32>(), Some(1));
    // The rest is written back as it was saved.
    assert_eq!(
        settings["802-11-wireless"]["ssid"].get::<Vec<u8>>(),
        Some(b"Home".to_vec())
    );
}

#[test]
fn a_known_network_s_password_shown() {
    let page = open(super::Page::Wifi);
    open_home_details(&page);
    page.settings.click(SHOW_PASSWORD.0, SHOW_PASSWORD.1);
    let (setting,): (String,) = wait_call(&page.network, SAVED_HOME, "GetSecrets")
        .get()
        .unwrap();
    assert_eq!(setting, "802-11-wireless-security");
}

#[test]
fn a_hidden_network_joined() {
    let page = open(super::Page::Wifi);
    page.settings
        .click_to_open(OTHER_NETWORK.0, OTHER_NETWORK.1);
    page.settings.session.compositor().type_text("Attic");
    page.settings.session.compositor().settle();
    page.settings.click(JOIN_HIDDEN.0, JOIN_HIDDEN.1);
    let (settings, device, point) = joined(&page);
    let wireless = &settings["802-11-wireless"];
    assert_eq!(wireless["ssid"].get::<Vec<u8>>(), Some(b"Attic".to_vec()));
    assert_eq!(wireless["hidden"].get::<bool>(), Some(true));
    assert!(!settings.contains_key("802-11-wireless-security"));
    assert_eq!((device.as_str(), point.as_str()), (WIFI, "/"));
}

#[test]
fn bluetooth_turned_off() {
    let page = open(super::Page::Bluetooth);
    page.settings.click(BLUETOOTH_SWITCH.0, BLUETOOTH_SWITCH.1);
    wait_set(&page.bluetooth, ADAPTER, "Powered", &false.to_variant());
}

#[test]
fn paired_headphones_connected() {
    let page = open(super::Page::Bluetooth);
    page.settings.click(HEADPHONES_ROW.0, HEADPHONES_ROW.1);
    wait_call(&page.bluetooth, HEADPHONES, "Connect");
}

#[test]
fn paired_headphones_forgotten() {
    let page = open(super::Page::Bluetooth);
    page.settings
        .click_to_open(HEADPHONES_DETAILS.0, HEADPHONES_DETAILS.1);
    page.settings
        .click(FORGET_HEADPHONES.0, FORGET_HEADPHONES.1);
    let (device,): (ObjectPath,) = wait_call(&page.bluetooth, ADAPTER, "RemoveDevice")
        .get()
        .unwrap();
    assert_eq!(device.as_str(), HEADPHONES);
}

#[test]
fn paired_headphones_trusted() {
    let page = open(super::Page::Bluetooth);
    page.settings
        .click_to_open(HEADPHONES_DETAILS.0, HEADPHONES_DETAILS.1);
    page.settings.click(TRUSTED_SWITCH.0, TRUSTED_SWITCH.1);
    assert_eq!(
        wait_call(&page.bluetooth, HEADPHONES, "Set").get::<(String, Variant)>(),
        Some(("Trusted".to_owned(), true.to_variant()))
    );
}

#[test]
fn the_computer_renamed() {
    let page = open(super::Page::Bluetooth);
    page.settings.click(COMPUTER_NAME.0, COMPUTER_NAME.1);
    page.settings
        .keys(&["End", "BackSpace", "BackSpace", "BackSpace", "BackSpace"]);
    page.settings.session.compositor().type_text("Studio");
    page.settings.keys(&["Return"]);
    wait_set(&page.bluetooth, ADAPTER, "Alias", &"Studio".to_variant());
}

#[test]
fn a_name_left_unapplied_shows_its_pencil_again() {
    let page = open(super::Page::Bluetooth);
    let pencil = |settings: &Settings| {
        let shot = settings.session.compositor().screenshot();
        (832..862).any(|x| (203..233).any(|y| shot.pixel(x, y)[0] < 100))
    };
    page.settings.click(COMPUTER_NAME.0, COMPUTER_NAME.1);
    page.settings.session.compositor().type_text("x");
    page.settings.session.compositor().settle();
    assert!(!pencil(&page.settings), "a pencil while typed in");
    page.settings.keys(&["Tab"]);
    wait_until("the pencil back", || pencil(&page.settings));
}

#[test]
fn visible_while_open() {
    let page = open(super::Page::Bluetooth);
    wait_set(&page.bluetooth, ADAPTER, "Discoverable", &true.to_variant());
}

#[test]
fn hidden_again_as_the_window_closes() {
    let mut page = open(super::Page::Bluetooth);
    wait_set(&page.bluetooth, ADAPTER, "Discoverable", &true.to_variant());
    page.settings
        .session
        .compositor()
        .close(page.settings.window);
    assert!(page.settings.app.wait().success());
    wait_set(
        &page.bluetooth,
        ADAPTER,
        "Discoverable",
        &false.to_variant(),
    );
}

#[test]
fn visible_again_once_bluez_hides_it() {
    let page = open(super::Page::Bluetooth);
    wait_set(&page.bluetooth, ADAPTER, "Discoverable", &true.to_variant());
    let adapter = page.bluetooth.properties_of(ADAPTER, "org.bluez.Adapter1");
    adapter.set("Discoverable", true.to_variant());
    // Read as visible, past the page's wait for changes to settle.
    std::thread::sleep(std::time::Duration::from_millis(500));
    // BlueZ's discoverable timeout running out.
    adapter.set("Discoverable", false.to_variant());
    wait_until("visibility asked again", || {
        page.bluetooth
            .calls_to("Set")
            .iter()
            .filter(|call| {
                call.path == ADAPTER
                    && call.parameters.get::<(String, Variant)>()
                        == Some(("Discoverable".to_owned(), true.to_variant()))
            })
            .count()
            == 2
    });
}

#[test]
fn a_speaker_nearby_paired_and_connected() {
    let page = open(super::Page::Bluetooth);
    page.settings.click(SPEAKER_ROW.0, SPEAKER_ROW.1);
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
    page.settings.click(TAILSCALE_SWITCH.0, TAILSCALE_SWITCH.1);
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
    page.settings.click(TAILSCALE_SWITCH.0, TAILSCALE_SWITCH.1);
    wait_until("Tailscale read again", || tailscaled.reads() > before);
}

#[test]
fn an_exit_node_chosen() {
    let (page, tailscaled) = open_with_tailscale(true);
    page.settings.click_to_open(EXIT_NODE.0, EXIT_NODE.1);
    page.settings.click(ROUTER_CHOICE.0, ROUTER_CHOICE.1);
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
    page.settings.click(USB_SWITCH.0, USB_SWITCH.1);
    wait_call(&page.network, WIRED, "Disconnect");
}

#[test]
fn a_phone_is_brought_up_over_bluetooth() {
    let page = open(super::Page::Network);
    page.settings.click(PHONE_SWITCH.0, PHONE_SWITCH.1);
    let (_, device, _): (ObjectPath, ObjectPath, ObjectPath) =
        wait_call(&page.network, NM, "ActivateConnection")
            .get()
            .unwrap();
    assert_eq!(device.as_str(), PHONE);
}
