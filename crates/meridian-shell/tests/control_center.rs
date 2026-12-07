//! The Control Center and what it shows, in a session of its own with
//! stand-ins on its buses for everything it follows: meridian-daemon's sound
//! and brightness, power-profiles-daemon, `UPower`, `NetworkManager`, `BlueZ`, a
//! media player and logind.

use std::{
    collections::HashMap,
    fs,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use glib::{
    Variant,
    variant::{ObjectPath, ToVariant},
};
use meridian_config::groups;
use meridian_testing::{
    Call, Client, Compositor, Fake, ICCID, Image, KeyAction, MODEM_PATH, ModemManager, PIN,
    PLAYER_PATH, PUK, Properties, Service, ServiceBuilder, Session, SessionBuilder, Song,
    Tailscaled, TouchAction, Window, close_to, wait_until,
};

const SHELL: &str = env!("CARGO_BIN_EXE_meridian-shell");

const DAEMON: &str = "org.meridian.Daemon";
const AUDIO_PATH: &str = "/org/meridian/Audio";
const AUDIO_XML: &str = r#"<node><interface name="org.meridian.Audio">
  <method name="SetVolume"><arg type="d" direction="in"/></method>
  <method name="SetMuted"><arg type="b" direction="in"/></method>
  <method name="SetDefaultOutput"><arg type="s" direction="in"/></method>
  <method name="SetInputMuted"><arg type="b" direction="in"/></method>
  <method name="SetInputVolume"><arg type="d" direction="in"/></method>
  <method name="SetDefaultInput"><arg type="s" direction="in"/></method>
  <method name="SetStreamVolume">
    <arg type="u" direction="in"/><arg type="d" direction="in"/>
  </method>
  <method name="Play"><arg type="s" direction="in"/></method>
  <method name="PlayIfQuiet"><arg type="s" direction="in"/></method>
  <method name="PlayFile"><arg type="s" direction="in"/></method>
  <property name="Available" type="b" access="read"/>
  <property name="Volume" type="d" access="read"/>
  <property name="Muted" type="b" access="read"/>
  <property name="Outputs" type="a(ss)" access="read"/>
  <property name="DefaultOutput" type="s" access="read"/>
  <property name="HasInput" type="b" access="read"/>
  <property name="InputMuted" type="b" access="read"/>
  <property name="InputVolume" type="d" access="read"/>
  <property name="Inputs" type="a(ss)" access="read"/>
  <property name="DefaultInput" type="s" access="read"/>
  <property name="Streams" type="a(usssdbs)" access="read"/>
</interface></node>"#;
const PRIVACY_PATH: &str = "/org/meridian/Privacy";
const PRIVACY_XML: &str = r#"<node><interface name="org.meridian.Privacy">
  <property name="Recording" type="as" access="read"/>
  <property name="Filming" type="b" access="read"/>
  <property name="SharingScreen" type="b" access="read"/>
</interface></node>"#;
const BRIGHTNESS_PATH: &str = "/org/meridian/Brightness";
const BRIGHTNESS_XML: &str = r#"<node><interface name="org.meridian.Brightness">
  <method name="SetBrightness"><arg type="d" direction="in"/></method>
  <method name="SetDisplayBrightness">
    <arg type="s" direction="in"/><arg type="d" direction="in"/>
  </method>
  <method name="StepBrightness">
    <arg type="d" direction="in"/><arg type="d" direction="out"/>
  </method>
  <property name="Available" type="b" access="read"/>
  <property name="Brightness" type="d" access="read"/>
  <property name="Displays" type="a(sdb)" access="read"/>
</interface></node>"#;

const PROFILES_PATH: &str = "/org/freedesktop/UPower/PowerProfiles";
const PROFILES_XML: &str = r#"<node><interface name="org.freedesktop.UPower.PowerProfiles">
  <property name="ActiveProfile" type="s" access="readwrite"/>
  <property name="Profiles" type="aa{sv}" access="read"/>
</interface></node>"#;
const BATTERY_PATH: &str = "/org/freedesktop/UPower/devices/DisplayDevice";
const BATTERY_XML: &str = r#"<node><interface name="org.freedesktop.UPower.Device">
  <property name="IsPresent" type="b" access="read"/>
  <property name="Percentage" type="d" access="read"/>
  <property name="State" type="u" access="read"/>
  <property name="TimeToEmpty" type="x" access="read"/>
  <property name="TimeToFull" type="x" access="read"/>
</interface></node>"#;
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const UPOWER_XML: &str = r#"<node><interface name="org.freedesktop.UPower">
  <property name="OnBattery" type="b" access="read"/>
</interface></node>"#;

const NM: &str = "/org/freedesktop/NetworkManager";
const WIRED: &str = "/org/freedesktop/NetworkManager/Devices/1";
const WIFI: &str = "/org/freedesktop/NetworkManager/Devices/2";
const PORT: &str = "/org/freedesktop/NetworkManager/Devices/3";
const PHONE: &str = "/org/freedesktop/NetworkManager/Devices/4";
const MOBILE: &str = "/org/freedesktop/NetworkManager/Devices/5";
const MOBILE_SAVED: &str = "/org/freedesktop/NetworkManager/Settings/3";
const HOME: &str = "/org/freedesktop/NetworkManager/AccessPoint/1";
const CAFE: &str = "/org/freedesktop/NetworkManager/AccessPoint/2";
const FAR: &str = "/org/freedesktop/NetworkManager/AccessPoint/3";
const ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/1";
const OFFICE: &str = "/org/freedesktop/NetworkManager/Settings/2";
const OFFICE_ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/2";
const TUNNEL_ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/3";
const WIREGUARD_ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/4";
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
  <property name="WwanEnabled" type="b" access="readwrite"/>
  <property name="PrimaryConnectionType" type="s" access="read"/>
  <property name="State" type="u" access="read"/>
</interface></node>"#;
const DEVICE_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Device">
  <method name="Disconnect"/>
  <property name="Autoconnect" type="b" access="readwrite"/>
  <property name="DeviceType" type="u" access="read"/>
  <property name="State" type="u" access="read"/>
  <property name="Managed" type="b" access="read"/>
  <property name="ActiveConnection" type="o" access="read"/>
  <property name="Udi" type="s" access="read"/>
</interface></node>"#;
const NM_BLUETOOTH_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Device.Bluetooth">
  <property name="Name" type="s" access="read"/>
</interface></node>"#;
const WIRELESS_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Device.Wireless">
  <method name="RequestScan"><arg type="a{sv}" direction="in"/></method>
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
</interface></node>"#;
const SETTINGS_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Settings">
  <method name="ListConnections"><arg type="ao" direction="out"/></method>
  <method name="AddConnection">
    <arg type="a{sa{sv}}" direction="in"/><arg type="o" direction="out"/>
  </method>
</interface></node>"#;
const CONNECTION_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Settings.Connection">
  <method name="GetSettings"><arg type="a{sa{sv}}" direction="out"/></method>
</interface></node>"#;
const MOBILE_SAVED_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Settings.Connection">
  <method name="GetSettings"><arg type="a{sa{sv}}" direction="out"/></method>
  <method name="Update"><arg type="a{sa{sv}}" direction="in"/></method>
</interface></node>"#;
const VPN_ACTIVE_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Connection.Active">
  <property name="Id" type="s" access="read"/>
  <property name="Connection" type="o" access="read"/>
  <property name="State" type="u" access="read"/>
  <property name="Type" type="s" access="read"/>
</interface></node>"#;

const ADAPTER: &str = "/org/bluez/hci0";
const HEADPHONES: &str = "/org/bluez/hci0/dev_00_11_22_33_44_55";
const OBJECT_MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.DBus.ObjectManager">
  <method name="GetManagedObjects"><arg type="a{oa{sa{sv}}}" direction="out"/></method>
  <signal name="InterfacesAdded"><arg type="o"/><arg type="a{sa{sv}}"/></signal>
  <signal name="InterfacesRemoved"><arg type="o"/><arg type="as"/></signal>
</interface></node>"#;
const ADAPTER_XML: &str = r#"<node><interface name="org.bluez.Adapter1">
  <property name="Powered" type="b" access="readwrite"/>
</interface></node>"#;
const BLUETOOTH_DEVICE_XML: &str = r#"<node><interface name="org.bluez.Device1">
  <method name="Connect"/>
  <method name="Disconnect"/>
  <property name="Alias" type="s" access="read"/>
  <property name="Paired" type="b" access="read"/>
  <property name="Connected" type="b" access="read"/>
  <property name="Icon" type="s" access="read"/>
</interface></node>"#;

const DEVICE_BATTERY_XML: &str = r#"<node><interface name="org.bluez.Battery1">
  <property name="Percentage" type="y" access="read"/>
</interface></node>"#;
const AGENT_MANAGER_XML: &str = r#"<node><interface name="org.bluez.AgentManager1">
  <method name="RegisterAgent"><arg type="o" direction="in"/><arg type="s" direction="in"/></method>
  <method name="RequestDefaultAgent"><arg type="o" direction="in"/></method>
</interface></node>"#;

const PLAYER_NAME: &str = "org.mpris.MediaPlayer2.tester";
const LOGIND_MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.login1.Manager">
  <method name="Suspend"><arg type="b" direction="in"/></method>
</interface></node>"#;

fn path(path: &str) -> ObjectPath {
    ObjectPath::try_from(path).expect("an object path")
}

fn paths(list: &[&str]) -> Variant {
    list.iter()
        .map(|each| path(each))
        .collect::<Vec<_>>()
        .to_variant()
}

fn daemon(session: &Session, hold_volume: Arc<AtomicBool>) -> Service {
    Service::builder(DAEMON)
        .object_with_properties(
            AUDIO_PATH,
            AUDIO_XML,
            &[
                ("Available", true.to_variant()),
                ("Volume", 0.5.to_variant()),
                ("Muted", false.to_variant()),
                (
                    "Outputs",
                    vec![("one", "Speakers One"), ("two", "Speakers Two")].to_variant(),
                ),
                ("DefaultOutput", "one".to_variant()),
                ("HasInput", true.to_variant()),
                ("InputMuted", false.to_variant()),
                ("InputVolume", 0.5.to_variant()),
                (
                    "Inputs",
                    vec![("microphone", "Microphone"), ("headset", "Headset")].to_variant(),
                ),
                ("DefaultInput", "microphone".to_variant()),
                (
                    "Streams",
                    vec![(7u32, "Player", "", "", 0.8, false, "one")].to_variant(),
                ),
            ],
            move |call, properties| {
                if call.method == "SetVolume" && hold_volume.load(Ordering::Acquire) {
                    return Ok(None);
                }
                let name = match call.method.as_str() {
                    "Play" | "PlayIfQuiet" | "PlayFile" | "SetStreamVolume" => return Ok(None),
                    "SetVolume" => "Volume",
                    "SetMuted" => "Muted",
                    "SetDefaultOutput" => "DefaultOutput",
                    "SetInputVolume" => "InputVolume",
                    "SetDefaultInput" => "DefaultInput",
                    _ => "InputMuted",
                };
                properties.set(name, call.parameters.child_value(0));
                Ok(None)
            },
        )
        .object_with_properties(
            PRIVACY_PATH,
            PRIVACY_XML,
            &[
                ("Recording", Vec::<String>::new().to_variant()),
                ("Filming", false.to_variant()),
                ("SharingScreen", false.to_variant()),
            ],
            |_, _| Ok(None),
        )
        .object_with_properties(
            BRIGHTNESS_PATH,
            BRIGHTNESS_XML,
            &[
                ("Available", true.to_variant()),
                ("Brightness", 0.5.to_variant()),
                ("Displays", vec![("eDP-1", 0.5, false)].to_variant()),
            ],
            |call, properties| {
                if call.method == "StepBrightness" {
                    let (step,) = call.parameters.get::<(f64,)>().expect("a step");
                    let level = properties
                        .get("Brightness")
                        .and_then(|level| level.get::<f64>())
                        .expect("a brightness")
                        + step;
                    properties.set("Brightness", level.to_variant());
                    return Ok(Some((level,).to_variant()));
                }
                if call.method == "SetBrightness" {
                    properties.set("Brightness", call.parameters.child_value(0));
                }
                Ok(None)
            },
        )
        .start(session.session_bus().address())
}

fn access_point(ssid: &str, strength: u8, secured: bool) -> [(&'static str, Variant); 5] {
    [
        ("Ssid", ssid.as_bytes().to_variant()),
        ("Strength", strength.to_variant()),
        ("Flags", u32::from(secured).to_variant()),
        ("WpaFlags", 0u32.to_variant()),
        ("RsnFlags", if secured { 0x188u32 } else { 0 }.to_variant()),
    ]
}

fn network_manager(session: &Session, vpn: bool) -> Service {
    let builder = Service::builder("org.freedesktop.NetworkManager")
        .object_with_properties(
            NM,
            MANAGER_XML,
            &[
                ("Devices", paths(&[PORT, WIRED, PHONE, WIFI])),
                ("ActiveConnections", paths(&[ACTIVE])),
                ("WirelessEnabled", true.to_variant()),
                ("WwanEnabled", true.to_variant()),
                ("PrimaryConnectionType", "802-3-ethernet".to_variant()),
                ("State", 70u32.to_variant()),
            ],
            |call, properties| Ok(manager_called(call, properties)),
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
            ],
            |_, properties| {
                properties.set("State", 30u32.to_variant());
                Ok(None)
            },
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
        .object_with_properties(
            WIFI,
            WIRELESS_XML,
            &[
                ("AccessPoints", paths(&[HOME, CAFE, FAR])),
                ("ActiveAccessPoint", path("/").to_variant()),
            ],
            |_, _| Ok(None),
        )
        .properties(HOME, ACCESS_POINT_XML, &access_point("Home", 80, true))
        .properties(CAFE, ACCESS_POINT_XML, &access_point("Cafe", 40, false))
        .properties(
            FAR,
            ACCESS_POINT_XML,
            &access_point("The Network Upstairs Behind The Kitchen Door", 10, false),
        )
        .properties(
            ACTIVE,
            ACTIVE_XML,
            &[("Id", "Wired connection 1".to_variant())],
        )
        .object(&format!("{NM}/Settings"), SETTINGS_XML, move |call| {
            if call.method == "AddConnection" {
                return Ok(Some((path(&format!("{NM}/Settings/9")),).to_variant()));
            }
            let mut saved = vec![path(MOBILE_SAVED)];
            if vpn {
                saved.push(path(OFFICE));
            }
            Ok(Some((saved,).to_variant()))
        });
    mobile(tunnel(office(builder))).start(session.system_bus().address())
}

fn mobile(builder: ServiceBuilder) -> ServiceBuilder {
    let settings = HashMap::from([
        (
            "connection".to_owned(),
            HashMap::from([
                ("id".to_owned(), "Home Mobile".to_variant()),
                ("type".to_owned(), "gsm".to_variant()),
            ]),
        ),
        (
            "gsm".to_owned(),
            HashMap::from([
                ("apn".to_owned(), "internet".to_variant()),
                ("sim-id".to_owned(), ICCID.to_variant()),
                ("home-only".to_owned(), true.to_variant()),
            ]),
        ),
    ]);
    builder
        .object_with_properties(
            MOBILE,
            DEVICE_XML,
            &[
                ("DeviceType", 8u32.to_variant()),
                ("State", 100u32.to_variant()),
                ("Managed", true.to_variant()),
                ("ActiveConnection", path("/").to_variant()),
                ("Udi", MODEM_PATH.to_variant()),
            ],
            |_, properties| {
                properties.set("State", 30u32.to_variant());
                Ok(None)
            },
        )
        .object_with_properties(
            MOBILE_SAVED,
            MOBILE_SAVED_XML,
            &[("Settings", settings.to_variant())],
            |call, properties| {
                if call.method == "Update" {
                    properties.set("Settings", call.parameters.child_value(0));
                    return Ok(None);
                }
                let settings = properties.get("Settings").expect("its settings");
                Ok(Some(Variant::tuple_from_iter([settings])))
            },
        )
}

fn manager_called(call: &Call, properties: &Properties) -> Option<Variant> {
    match call.method.as_str() {
        "ActivateConnection" => {
            let (connection, _, _) = call
                .parameters
                .get::<(ObjectPath, ObjectPath, ObjectPath)>()
                .expect("a connection to bring up");
            if connection.as_str() == OFFICE {
                properties.set("ActiveConnections", paths(&[ACTIVE, OFFICE_ACTIVE]));
                Some((path(OFFICE_ACTIVE),).to_variant())
            } else {
                Some((path(ACTIVE),).to_variant())
            }
        }
        "DeactivateConnection" => {
            properties.set("ActiveConnections", paths(&[ACTIVE]));
            None
        }
        _ => Some((path(&format!("{NM}/Settings/1")), path(ACTIVE)).to_variant()),
    }
}

fn office(builder: ServiceBuilder) -> ServiceBuilder {
    builder
        .object(OFFICE, CONNECTION_XML, |_| {
            let about = HashMap::from([
                ("id".to_owned(), "Office".to_variant()),
                ("type".to_owned(), "vpn".to_variant()),
            ]);
            Ok(Some(
                (HashMap::from([("connection".to_owned(), about)]),).to_variant(),
            ))
        })
        .properties(
            OFFICE_ACTIVE,
            VPN_ACTIVE_XML,
            &[
                ("Id", "Office".to_variant()),
                ("Connection", path(OFFICE).to_variant()),
                ("State", 2u32.to_variant()),
            ],
        )
}

fn tunnel(builder: ServiceBuilder) -> ServiceBuilder {
    builder
        .properties(
            TUNNEL_ACTIVE,
            VPN_ACTIVE_XML,
            &[
                ("Id", "vnet0".to_variant()),
                ("Connection", path("/").to_variant()),
                ("State", 2u32.to_variant()),
                ("Type", "tun".to_variant()),
            ],
        )
        .properties(
            WIREGUARD_ACTIVE,
            VPN_ACTIVE_XML,
            &[
                ("Id", "wg0".to_variant()),
                ("Connection", path("/").to_variant()),
                ("State", 2u32.to_variant()),
                ("Type", "wireguard".to_variant()),
            ],
        )
}

fn bluez(session: &Session) -> Service {
    let adapter = [("Powered", true.to_variant())];
    let headphones = [
        ("Alias", "Headphones".to_variant()),
        ("Paired", true.to_variant()),
        ("Connected", false.to_variant()),
        ("Icon", "audio-headphones".to_variant()),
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
    let battery = [("Percentage", 80u8.to_variant())];
    let mut headphones_object = managed("org.bluez.Device1", &headphones);
    headphones_object.extend(managed("org.bluez.Battery1", &battery));
    let objects = HashMap::from([
        (path(ADAPTER), managed("org.bluez.Adapter1", &adapter)),
        (path(HEADPHONES), headphones_object),
    ]);
    let objects = (objects,).to_variant();
    Service::builder("org.bluez")
        .object("/", OBJECT_MANAGER_XML, move |_| Ok(Some(objects.clone())))
        .object("/org/bluez", AGENT_MANAGER_XML, |_| Ok(None))
        .properties(ADAPTER, ADAPTER_XML, &adapter)
        .object_with_properties(
            HEADPHONES,
            BLUETOOTH_DEVICE_XML,
            &headphones,
            |call, properties| {
                properties.set("Connected", (call.method == "Connect").to_variant());
                Ok(None)
            },
        )
        .properties(HEADPHONES, DEVICE_BATTERY_XML, &battery)
        .start(session.system_bus().address())
}

fn player(session: &Session, cover: &std::path::Path) -> Service {
    let song = Song {
        cover: Some(cover.to_owned()),
        ..Song::new()
    };
    meridian_testing::player(session, "Tester", &song)
}

struct Notifier {
    id: u32,
    heard: Arc<Mutex<Vec<String>>>,
    main_loop: glib::MainLoop,
    thread: Option<thread::JoinHandle<()>>,
}

impl Notifier {
    fn send(session: &Session, critical: bool) -> Self {
        Self::send_from(session, "Tester", critical)
    }

    fn send_from(session: &Session, app: &str, critical: bool) -> Self {
        Self::send_saying(session, app, "Something happened", critical)
    }

    fn send_saying(session: &Session, app: &str, body: &str, critical: bool) -> Self {
        Self::send_offering(
            session,
            app,
            body,
            &["default", "Open", "reply", "Reply"],
            critical,
        )
    }

    fn send_offering(
        session: &Session,
        app: &str,
        body: &str,
        actions: &[&str],
        critical: bool,
    ) -> Self {
        Self::send_hinting(session, app, body, actions, critical, false)
    }

    fn send_ringing(session: &Session) -> Self {
        Self::send_hinting(
            session,
            "Dialer",
            "Calling",
            &["decline", "Decline", "answer", "Answer"],
            true,
            true,
        )
    }

    fn send_hinting(
        session: &Session,
        app: &str,
        body: &str,
        actions: &[&str],
        critical: bool,
        ringing: bool,
    ) -> Self {
        const NAME: &str = "org.freedesktop.Notifications";
        const PATH: &str = "/org/freedesktop/Notifications";
        let heard = Arc::new(Mutex::new(Vec::new()));
        let address = session.session_bus().address().to_owned();
        let (app, body) = (app.to_owned(), body.to_owned());
        let actions: Vec<String> = actions.iter().map(|&action| action.to_owned()).collect();
        let (sent, sending) = mpsc::channel();
        let hearing = Arc::clone(&heard);
        let thread = thread::spawn(move || {
            let context = glib::MainContext::new();
            let _default = context.acquire().expect("the notifier's own context");
            context
                .with_thread_default(|| {
                    let main_loop = glib::MainLoop::new(Some(&context), false);
                    let connection = gio::DBusConnection::for_address_sync(
                        &address,
                        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                        None,
                        gio::Cancellable::NONE,
                    )
                    .expect("the notifier connects");
                    let mut hints =
                        HashMap::from([("urgency", (u8::from(critical) + 1).to_variant())]);
                    if ringing {
                        hints.insert("category", "call.incoming".to_variant());
                        hints.insert("suppress-sound", true.to_variant());
                    }
                    let (id,): (u32,) = connection
                        .call_sync(
                            Some(NAME),
                            PATH,
                            NAME,
                            "Notify",
                            Some(
                                &(
                                    app.as_str(),
                                    0u32,
                                    "mail-unread-symbolic",
                                    "Hello",
                                    body.as_str(),
                                    actions,
                                    hints,
                                    -1i32,
                                )
                                    .to_variant(),
                            ),
                            Some(glib::VariantTy::new("(u)").expect("a type")),
                            gio::DBusCallFlags::NONE,
                            -1,
                            gio::Cancellable::NONE,
                        )
                        .expect("the notification sent")
                        .get()
                        .expect("its id");
                    let _subscriptions: Vec<_> = [
                        "ActivationToken",
                        "ActionInvoked",
                        "NotificationClosed",
                        "NotificationReplied",
                    ]
                    .into_iter()
                    .map(|member| {
                        let hearing = Arc::clone(&hearing);
                        connection.subscribe_to_signal(
                            Some(NAME),
                            Some(NAME),
                            Some(member),
                            Some(PATH),
                            None,
                            gio::DBusSignalFlags::NONE,
                            move |signal| {
                                let line = heard_line(signal, id);
                                if let Some(line) = line {
                                    hearing.lock().expect("what it heard").push(line);
                                }
                            },
                        )
                    })
                    .collect();
                    // Handed out once it runs: a quit before then is lost.
                    let mut sent = Some((sent, main_loop.clone()));
                    glib::idle_source_new(None, glib::Priority::DEFAULT, move || {
                        if let Some((sent, main_loop)) = sent.take() {
                            let _ = sent.send((main_loop, id));
                        }
                        glib::ControlFlow::Break
                    })
                    .attach(Some(&context));
                    main_loop.run();
                })
                .expect("the notifier's context made the default");
        });
        let (main_loop, id) = sending.recv().expect("the notification sent");
        Self {
            id,
            heard,
            main_loop,
            thread: Some(thread),
        }
    }

    #[track_caller]
    fn wait_heard(&self, line: &str) {
        wait_until(&format!("{line:?} about the notification"), || {
            self.heard
                .lock()
                .expect("what it heard")
                .iter()
                .any(|heard| heard == line)
        });
    }
}

fn heard_line(signal: gio::DBusSignalRef<'_>, id: u32) -> Option<String> {
    let of = |(of, _): &(u32, String)| *of == id;
    match signal.signal_name {
        "ActivationToken" => signal
            .parameters
            .get::<(u32, String)>()
            .filter(|(of, token)| *of == id && !token.is_empty())
            .map(|_| "Token".to_owned()),
        "ActionInvoked" => signal
            .parameters
            .get::<(u32, String)>()
            .filter(of)
            .map(|(_, action)| format!("Invoked {action}")),
        "NotificationReplied" => signal
            .parameters
            .get::<(u32, String)>()
            .filter(of)
            .map(|(_, answer)| format!("Replied {answer}")),
        _ => signal
            .parameters
            .get::<(u32, u32)>()
            .filter(|(of, _)| *of == id)
            .map(|(_, reason)| format!("Closed {reason}")),
    }
}

impl Drop for Notifier {
    fn drop(&mut self) {
        self.main_loop.quit();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Overhearer {
    heard: Arc<Mutex<Vec<String>>>,
    main_loop: glib::MainLoop,
    thread: Option<thread::JoinHandle<()>>,
}

impl Overhearer {
    fn start(session: &Session, id: u32) -> Self {
        const NAME: &str = "org.freedesktop.Notifications";
        let heard = Arc::new(Mutex::new(Vec::new()));
        let address = session.session_bus().address().to_owned();
        let (sent, listening) = mpsc::channel();
        let hearing = Arc::clone(&heard);
        let thread = thread::spawn(move || {
            let context = glib::MainContext::new();
            let _default = context.acquire().expect("the overhearer's own context");
            context
                .with_thread_default(|| {
                    let main_loop = glib::MainLoop::new(Some(&context), false);
                    let connection = gio::DBusConnection::for_address_sync(
                        &address,
                        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                        None,
                        gio::Cancellable::NONE,
                    )
                    .expect("the overhearer connects");
                    let _subscription = connection.subscribe_to_signal(
                        Some(NAME),
                        Some(NAME),
                        None,
                        Some("/org/freedesktop/Notifications"),
                        None,
                        gio::DBusSignalFlags::NONE,
                        move |signal| {
                            if let Some(line) = heard_line(signal, id) {
                                hearing.lock().expect("what it heard").push(line);
                            }
                        },
                    );
                    // The bus has the subscription once it answers after it.
                    connection
                        .call_sync(
                            Some("org.freedesktop.DBus"),
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus",
                            "GetId",
                            None,
                            None,
                            gio::DBusCallFlags::NONE,
                            -1,
                            gio::Cancellable::NONE,
                        )
                        .expect("the bus answers");
                    let _ = sent.send(main_loop.clone());
                    main_loop.run();
                })
                .expect("the overhearer's context made the default");
        });
        let main_loop = listening.recv().expect("the overhearer listening");
        Self {
            heard,
            main_loop,
            thread: Some(thread),
        }
    }

    fn heard(&self) -> Vec<String> {
        self.heard.lock().expect("what it heard").clone()
    }
}

impl Drop for Overhearer {
    fn drop(&mut self) {
        self.main_loop.quit();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

const BOXED_APP: &str = "org.example.Boxed";

fn boxed(session: &Session, script: &str) -> String {
    let folder = tempfile::tempdir().expect("a folder for the sandbox");
    let info = folder.path().join("flatpak-info");
    fs::write(&info, format!("[Application]\nname={BOXED_APP}\n"))
        .expect("the sandbox's description written");
    let address = session.session_bus().address();
    let socket = address
        .strip_prefix("unix:path=")
        .and_then(|rest| rest.split(',').next())
        .map(std::path::Path::new)
        .and_then(std::path::Path::parent)
        .expect("the bus on a socket");
    let ran = std::process::Command::new("bwrap")
        .args(["--ro-bind", "/usr", "/usr"])
        .args(["--symlink", "usr/lib64", "/lib64"])
        .args(["--symlink", "usr/lib", "/lib"])
        .args(["--symlink", "usr/bin", "/bin"])
        .args(["--proc", "/proc", "--dev", "/dev"])
        .arg("--bind")
        .args([socket, socket])
        .arg("--ro-bind")
        .arg(&info)
        .arg("/.flatpak-info")
        .env("DBUS_SESSION_BUS_ADDRESS", address)
        .args(["python3", "-c", script])
        .output()
        .expect("bwrap runs");
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    String::from_utf8(ran.stdout).expect("what it printed")
}

fn notify_replacing(session: &Session, replaces: u32) -> u32 {
    let connection = session.session_bus().connect();
    let hints: HashMap<&str, Variant> = HashMap::new();
    connection
        .call_sync(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "Notify",
            Some(
                &(
                    "Tester",
                    replaces,
                    "",
                    "Again",
                    "",
                    Vec::<String>::new(),
                    hints,
                    -1i32,
                )
                    .to_variant(),
            ),
            Some(glib::VariantTy::new("(u)").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("the notification sent")
        .get::<(u32,)>()
        .expect("its id")
        .0
}

// Places on the display the default session's size: the button that opens
// the Control Center, then places in the card with every service there, and
// on the page a tile or a button opens in its place.
const STATUS: (i32, i32) = (930, 16);
const MENU: (i32, i32) = (576, 120);
const MENU_COLOR: [u8; 3] = [0x29, 0x31, 0x31];
const ACCENT: [u8; 3] = [0x0F, 0x8B, 0x8D];
const LIT: [u8; 3] = ACCENT;
const LIT_HOVERED: [u8; 3] = [0x27, 0x97, 0x98];
const SCREENSHOT: (i32, i32) = (755, 70);
const POWER: (i32, i32) = (915, 70);
const NETWORK_TOGGLE: (i32, i32) = (606, 123);
const NETWORK_PAGE: (i32, i32) = (687, 123);
const BLUETOOTH_TOGGLE: (i32, i32) = (789, 123);
const BLUETOOTH_PAGE: (i32, i32) = (876, 123);
const COVER: (i32, i32) = (622, 197);
const COVER_LEFT: (i32, i32) = (622, 135);
const SONG: (i32, i32) = (704, 197);
const PREVIOUS: (i32, i32) = (622, 252);
const PLAY_PAUSE: (i32, i32) = (670, 252);
const NEXT: (i32, i32) = (718, 252);
const DO_NOT_DISTURB: (i32, i32) = (892, 185);
const NIGHT_LIGHT: (i32, i32) = (892, 247);
const DARK_STYLE: (i32, i32) = (803, 185);
const POWER_MODE: (i32, i32) = (803, 247);
const SLIDER_LEFT: i32 = 763;
const SLIDER_RIGHT: i32 = 936;
const BRIGHTNESS_LEFT: i32 = 580;
const BRIGHTNESS_RIGHT: i32 = 753;
const BRIGHTNESS_Y: i32 = 309;
const VOLUME_Y: i32 = 309;
const OUTPUTS: (i32, i32) = (907, 309);
const FILLED: [u8; 3] = [48, 84, 85];
const LOUDER_FILLED: [u8; 3] = [96, 63, 62];
const ABOVE_NAME: i32 = 14;
const INPUT_Y: i32 = 370;
const INPUTS: (i32, i32) = (911, 370);
const BACK: (i32, i32) = (601, 70);
const PAGE_SWITCH: (i32, i32) = (910, 70);
const OSD: (i32, i32) = (548, 622);
const LEVEL_Y: i32 = 622;
const OSD_FILLED: [u8; 3] = [35, 70, 71];
const OSD_LOUDER_FILLED: [u8; 3] = [83, 49, 49];

const PLAYER_LOWER: (i32, i32) = (700, 206);
const fn choice(row: i32) -> (i32, i32) {
    (680, 113 + 42 * row)
}

const fn choice_under(headings: i32, row: i32) -> (i32, i32) {
    let (x, y) = choice(row);
    (x, y + 38 * headings)
}

fn bar_shown(compositor: &Compositor) {
    wait_until("the bar", || {
        compositor
            .layers()
            .iter()
            .any(|layer| layer.namespace == "panel" && layer.height > 0)
    });
}

fn lit(pixel: [u8; 3]) -> bool {
    close_to(pixel, LIT, 8) || close_to(pixel, LIT_HOVERED, 8)
}

fn own_icons(session: &Session, icons: &[(&str, &str)]) {
    let theme = session.directory().join("data/icons/Own");
    fs::create_dir_all(theme.join("symbolic")).expect("the theme's folder");
    fs::write(
        theme.join("index.theme"),
        "[Icon Theme]\nName=Own\nInherits=hicolor\nDirectories=symbolic\n\n\
         [symbolic]\nSize=16\nMinSize=8\nMaxSize=512\nType=Scalable\n",
    )
    .expect("the theme");
    for (name, drawing) in icons {
        fs::write(theme.join(format!("symbolic/{name}.svg")), drawing).expect("an icon");
    }
    let gtk = session.directory().join("config/gtk-4.0");
    fs::create_dir_all(&gtk).expect("GTK's settings folder");
    fs::write(
        gtk.join("settings.ini"),
        "[Settings]\ngtk-icon-theme-name=Own\n",
    )
    .expect("GTK's settings");
}

const PLAYER_ICON: &str = "data/icons/hicolor/32x32/apps/tester.png";
const PLAYER_ICON_COLOR: [u8; 3] = [0, 0, 255];

fn player_app(session: &Session) -> std::path::PathBuf {
    let applications = session.directory().join("data/applications");
    fs::create_dir_all(&applications).expect("the applications folder");
    fs::write(
        applications.join("tester.desktop"),
        "[Desktop Entry]\nType=Application\nName=Tester\nExec=true\nIcon=tester\n",
    )
    .expect("the player's app");
    let icon = session.directory().join(PLAYER_ICON);
    fs::create_dir_all(icon.parent().expect("the icon's folder")).expect("the icon's folder");
    let [red, green, blue] = PLAYER_ICON_COLOR;
    Image {
        width: 32,
        height: 32,
        pixels: [red, green, blue, 255].repeat(32 * 32),
    }
    .write_png(&icon)
    .expect("the player's icon");
    let cover = session.directory().join("cover.png");
    Image {
        width: 8,
        height: 8,
        pixels: [255, 0, 0, 255].repeat(64),
    }
    .write_png(&cover)
    .expect("the cover written");
    cover
}

fn clock_app(session: &Session) {
    let applications = session.directory().join("data/applications");
    fs::create_dir_all(&applications).expect("the applications folder");
    fs::write(
        applications.join("org.example.Clock.desktop"),
        "[Desktop Entry]\nType=Application\nName=Clock\nExec=true\n",
    )
    .expect("the clock's app");
}

/// Tall enough for the card with every control there and notifications
/// under it.
const SIZE: (i32, i32) = (960, 760);
const LAID_OUT: &str = "[('network', 'medium'), ('bluetooth', 'medium'), ('media', 'large'), ('dark-style', 'small'), ('do-not-disturb', 'small'), ('power-mode', 'small'), ('night-light', 'small'), ('display', 'medium'), ('sound', 'medium'), ('auto-brightness', 'small')]";
fn tiles(written: &str) -> Vec<(String, String)> {
    let inside = written.trim_start_matches('[').trim_end_matches(']');
    (inside.split("), ("))
        .filter(|tile| !tile.is_empty())
        .map(|tile| {
            let (id, size) =
                (tile.trim_matches(['(', ')']).split_once(", ")).expect("an id and a size");
            (
                id.trim_matches('\'').to_owned(),
                size.trim_matches('\'').to_owned(),
            )
        })
        .collect()
}

fn written(tiles: &[(String, String)]) -> String {
    let tiles: Vec<String> = (tiles.iter())
        .map(|(id, size)| format!("('{id}', '{size}')"))
        .collect();
    format!("[{}]", tiles.join(", "))
}

const DEFAULT: &str = "[('network', 'medium'), ('media', 'large'), ('bluetooth', 'medium'), ('dark-style', 'small'), ('keep-awake', 'small'), ('power-mode', 'small'), ('night-light', 'small'), ('display', 'medium'), ('sound', 'medium'), ('mobile-data', 'medium'), ('do-not-disturb', 'medium'), ('glass', 'medium'), ('auto-brightness', 'medium'), ('rotation-lock', 'medium'), ('stream', 'medium')]";

struct Center {
    session: Session,
    daemon: Service,
    hold_volume: Arc<AtomicBool>,
    profiles: Service,
    battery: Service,
    network: Option<Service>,
    bluez: Option<Service>,
    player: Option<Service>,
    logind: Service,
    _shell: Client,
}

impl Center {
    fn start() -> Self {
        Self::started(&[], false, None, SIZE, |builder| builder)
    }

    fn start_animated(speed: f64) -> Self {
        Self::started(&[], false, None, SIZE, move |builder| {
            builder.animated(speed)
        })
    }

    fn start_sized(width: i32, height: i32) -> Self {
        Self::started(&[], false, None, (width, height), |builder| builder)
    }

    fn start_without(missing: &[&str]) -> Self {
        Self::started(missing, false, None, SIZE, |builder| builder)
    }

    fn start_with_vpn() -> Self {
        Self::started(&[], true, None, SIZE, |builder| builder)
    }

    fn start_panel(change: impl FnOnce(&mut groups::ControlCenter) + 'static) -> Self {
        Self::start_configured(|builder| builder.config(change))
    }

    fn start_panel_dark(change: impl FnOnce(&mut groups::ControlCenter) + 'static) -> Self {
        Self::start_configured(|builder| builder.dark().config(change))
    }

    fn start_sound(change: impl FnOnce(&mut groups::Sound) + 'static) -> Self {
        Self::start_configured(|builder| builder.config(change))
    }

    fn start_configured(configure: impl FnOnce(SessionBuilder) -> SessionBuilder) -> Self {
        Self::started(&[], false, None, SIZE, configure)
    }

    fn start_with_icons(icons: &[(&str, &str)]) -> Self {
        Self::started(&[], false, Some(icons), SIZE, |builder| builder)
    }

    fn started(
        missing: &[&str],
        vpn: bool,
        icons: Option<&[(&str, &str)]>,
        (width, height): (i32, i32),
        configure: impl FnOnce(SessionBuilder) -> SessionBuilder,
    ) -> Self {
        let wanted = |name: &str| !missing.contains(&name);
        let session = configure(
            Session::builder()
                .system_bus()
                .size(width, height)
                // The clock as wide whatever the day, so the rest stays put;
                // along the whole edge, where these tests measure it.
                .config::<groups::Panel>(|panel| {
                    panel.clock_date = false;
                    panel.style = groups::EdgeStyle::Scheme;
                })
                .config::<groups::ControlCenter>(|c| c.layout = tiles(LAID_OUT))
                .dark(),
        )
        .start();
        fs::write(
            session.directory().join("config/user-dirs.dirs"),
            format!(
                "XDG_PICTURES_DIR=\"{}\"\n",
                session.directory().join("pictures").display()
            ),
        )
        .expect("the user's folders");
        if let Some(icons) = icons {
            own_icons(&session, icons);
        }
        let cover = player_app(&session);
        clock_app(&session);
        let profiles = Service::builder("org.freedesktop.UPower.PowerProfiles")
            .properties(
                PROFILES_PATH,
                PROFILES_XML,
                &[
                    ("ActiveProfile", "balanced".to_variant()),
                    (
                        "Profiles",
                        ["power-saver", "balanced", "performance"]
                            .iter()
                            .map(|profile| HashMap::from([("Profile", profile.to_variant())]))
                            .collect::<Vec<_>>()
                            .to_variant(),
                    ),
                ],
            )
            .start(session.system_bus().address());
        let battery = Service::builder("org.freedesktop.UPower")
            .properties(
                BATTERY_PATH,
                BATTERY_XML,
                &[
                    ("IsPresent", true.to_variant()),
                    ("Percentage", 83.0.to_variant()),
                    // Discharging.
                    ("State", 2u32.to_variant()),
                    ("TimeToEmpty", 0i64.to_variant()),
                    ("TimeToFull", 0i64.to_variant()),
                ],
            )
            .properties(
                UPOWER_PATH,
                UPOWER_XML,
                &[("OnBattery", false.to_variant())],
            )
            .start(session.system_bus().address());
        let logind = Service::builder("org.freedesktop.login1")
            .object("/org/freedesktop/login1", LOGIND_MANAGER_XML, |_| Ok(None))
            .start(session.system_bus().address());
        let hold_volume = Arc::new(AtomicBool::new(false));
        let center = Self {
            daemon: daemon(&session, Arc::clone(&hold_volume)),
            hold_volume,
            profiles,
            battery,
            network: wanted("org.freedesktop.NetworkManager")
                .then(|| network_manager(&session, vpn)),
            bluez: wanted("org.bluez").then(|| bluez(&session)),
            player: wanted(PLAYER_NAME).then(|| player(&session, &cover)),
            logind,
            _shell: session.client(session.command(SHELL)),
            session,
        };
        wait_until("the bar to take room", || {
            center.session.compositor().outputs()[0].usable.y > 0
        });
        let bus = center.session.session_bus();
        let connection = bus.connect();
        wait_until("the shell on the bus", || {
            bus.has_owner(&connection, "org.meridian.Shell")
        });
        // The card lays its tiles out as the shell reads what they are
        // for, and the places the tests click are those of every tile
        // there. Bluetooth's reply needs fewer turns of the shell's loop
        // than the network's reading, which shows in the bar once done.
        if let Some(bluez) = &center.bluez {
            wait_called(bluez, "GetManagedObjects");
        }
        if center.network.is_some() {
            wait_until("the network's icon in the bar", || {
                network_icon_shown(&center.screenshot())
            });
        }
        center.session.compositor().settle();
        center
    }

    fn network(&self) -> &Service {
        self.network.as_ref().expect("NetworkManager")
    }

    fn bluez(&self) -> &Service {
        self.bluez.as_ref().expect("BlueZ")
    }

    fn player(&self) -> &Service {
        self.player.as_ref().expect("a player")
    }

    fn screenshot(&self) -> Image {
        self.session.compositor().screenshot()
    }

    fn shows(&self, (x, y): (i32, i32), color: [u8; 3]) -> bool {
        close_to(self.screenshot().pixel(x, y), color, 8)
    }

    fn lit(&self, (x, y): (i32, i32)) -> bool {
        lit(self.screenshot().pixel(x, y))
    }

    fn menu_shown(&self) -> bool {
        self.shows(MENU, MENU_COLOR)
    }

    fn click(&self, (x, y): (i32, i32)) {
        self.session.compositor().click(x, y);
    }

    fn click_and_settle(&self, place: (i32, i32)) {
        self.click(place);
        // A page comes in over this long, at most.
        thread::sleep(Duration::from_millis(450));
        self.session.compositor().settle();
    }

    fn open_menu(&self) {
        self.click(STATUS);
        wait_until("the menu to open", || self.menu_shown());
        self.session.compositor().settle();
    }

    fn key(&self, keysym: &str) {
        self.session.compositor().key(keysym, KeyAction::Tap);
    }

    fn dark(&self) -> bool {
        self.session.config().get::<groups::Appearance>().style == groups::Style::Dark
    }

    fn audio(&self, name: &str) -> Variant {
        self.daemon
            .properties(AUDIO_PATH)
            .get(name)
            .unwrap_or_else(|| panic!("no {name}"))
    }

    fn volume(&self) -> f64 {
        self.audio("Volume").get().expect("a volume")
    }

    #[track_caller]
    fn wait_volume(&self, level: f64) {
        wait_until(&format!("the volume at {level}"), || {
            (self.volume() - level).abs() < 0.02
        });
    }

    fn card_bottom(&self) -> i32 {
        let image = self.screenshot();
        (MENU.1..i32::try_from(image.height).expect("a height"))
            .rev()
            .find(|&y| close_to(image.pixel(MENU.0, y), MENU_COLOR, 8))
            .expect("a card")
    }

    fn card_edges(&self) -> (i32, i32) {
        let image = self.screenshot();
        let inside: Vec<i32> = (0..i32::try_from(image.width).expect("a width"))
            .filter(|&x| close_to(image.pixel(x, MENU.1), MENU_COLOR, 8))
            .collect();
        (inside[0], inside[inside.len() - 1])
    }
}

#[track_caller]
fn wait_called(service: &Service, method: &str) -> Call {
    wait_until(&format!("a call to {method}"), || {
        !service.calls_to(method).is_empty()
    });
    service.calls_to(method).pop().expect("the call")
}

#[track_caller]
fn wait_set(service: &Service, name: &str, value: &Variant) {
    wait_until(&format!("{name} to be set to {value}"), || {
        service.calls_to("Set").iter().any(|call| {
            call.parameters
                .get::<(String, Variant)>()
                .is_some_and(|(set, to)| set == name && &to == value)
        })
    });
}

#[track_caller]
fn wait_set_volume(daemon: &Service, label: &str, wanted: f64, tolerance: f64) {
    wait_until(label, || {
        daemon
            .calls_to("SetVolume")
            .last()
            .and_then(|call| call.parameters.get::<(f64,)>())
            .is_some_and(|(volume,)| (volume - wanted).abs() < tolerance)
    });
}

#[test]
fn the_slider_sets_the_volume() {
    let center = Center::start();
    center.open_menu();
    center.click((SLIDER_LEFT + (SLIDER_RIGHT - SLIDER_LEFT) / 4, VOLUME_Y));
    wait_until("the volume at a quarter", || {
        (center.volume() - 0.25).abs() < 0.06
    });
}

#[test]
fn a_finger_releasing_the_volume_slider_keeps_what_it_set_until_the_service_catches_up() {
    let center = Center::start();
    let compositor = center.session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    center.open_menu();
    center.hold_volume.store(true, Ordering::Release);
    let width = SLIDER_RIGHT - SLIDER_LEFT;
    let start = (SLIDER_LEFT + width / 3, VOLUME_Y);
    compositor.touch_drag(&[(start, (start.0 + width / 4, VOLUME_Y))], false);
    wait_set_volume(
        &center.daemon,
        "SetVolume after first touch drag",
        0.75,
        0.05,
    );
    compositor.settle();
    let check_x = SLIDER_LEFT + (f64::from(width) * 0.68) as i32;
    assert!(
        close_to(
            center.screenshot().pixel(check_x, VOLUME_Y - ABOVE_NAME),
            FILLED,
            6,
        ),
        "slider fill snapped back to cached volume on release"
    );
    compositor.touch_drag(&[(start, (start.0 + width / 10, VOLUME_Y))], false);
    wait_set_volume(
        &center.daemon,
        "SetVolume after second touch drag",
        0.85,
        0.06,
    );
}

#[test]
fn the_level_fills_red_while_louder_than_normal() {
    let center = Center::start_sound(|sound| sound.louder = true);
    center.open_menu();
    let quarter = (
        SLIDER_LEFT + (SLIDER_RIGHT - SLIDER_LEFT) / 4,
        VOLUME_Y - ABOVE_NAME,
    );
    wait_until("the level filled in the accent", || {
        close_to(center.screenshot().pixel(quarter.0, quarter.1), FILLED, 6)
    });
    center
        .daemon
        .properties(AUDIO_PATH)
        .set("Volume", 1.4.to_variant());
    wait_until("the level filled red", || {
        close_to(
            center.screenshot().pixel(quarter.0, quarter.1),
            LOUDER_FILLED,
            6,
        )
    });
}

#[test]
fn the_slider_follows_the_volume() {
    let center = Center::start();
    center.open_menu();
    center
        .daemon
        .properties(AUDIO_PATH)
        .set("Volume", 0.25.to_variant());
    let filled = |fraction: f64| {
        let x = SLIDER_LEFT + (f64::from(SLIDER_RIGHT - SLIDER_LEFT) * fraction) as i32;
        close_to(center.screenshot().pixel(x, VOLUME_Y), FILLED, 6)
    };
    wait_until("the slider a quarter of the way", || {
        filled(0.08) && !filled(0.45)
    });
}

#[test]
fn the_microphone_comes_under_the_volume_while_an_app_records() {
    let center = Center::start();
    center.open_menu();
    let filled = |fraction: f64| {
        let x = SLIDER_LEFT + (f64::from(SLIDER_RIGHT - SLIDER_LEFT) * fraction) as i32;
        close_to(
            center.screenshot().pixel(x, INPUT_Y - ABOVE_NAME),
            FILLED,
            6,
        )
    };
    assert!(!filled(0.3), "a microphone's row before anything records");
    let recording = |apps: Vec<&str>| {
        center
            .daemon
            .properties(PRIVACY_PATH)
            .set("Recording", apps.to_variant());
    };
    recording(vec!["Recorder"]);
    wait_until("the microphone at half", || filled(0.3) && !filled(0.7));
    recording(Vec::new());
    wait_until("the microphone's row gone", || !filled(0.3));
}

#[test]
fn the_microphone_is_turned_down_and_the_input_chosen() {
    let center = Center::start();
    center
        .daemon
        .properties(PRIVACY_PATH)
        .set("Recording", vec!["Recorder"].to_variant());
    center.open_menu();
    // The level comes in once the shell hears of the recording, and its
    // button for the inputs once it hears of them.
    wait_until("the button of the inputs", || {
        let image = center.screenshot();
        (INPUTS.0 - 6..=INPUTS.0 + 6).any(|x| image.pixel(x, INPUTS.1)[0] > 200)
    });
    center.session.compositor().settle();
    center.click((SLIDER_LEFT + (SLIDER_RIGHT - SLIDER_LEFT) / 4, INPUT_Y));
    wait_until("the microphone at a quarter", || {
        center
            .audio("InputVolume")
            .get::<f64>()
            .is_some_and(|volume| (volume - 0.25).abs() < 0.06)
    });
    center.click_and_settle(INPUTS);
    center.click(choice(1));
    wait_until("the second input to be the default", || {
        center.audio("DefaultInput").get::<String>().as_deref() == Some("headset")
    });
}

#[test]
fn with_one_output_its_page_opens_for_the_apps_playing() {
    let center = Center::start();
    center
        .daemon
        .properties(AUDIO_PATH)
        .set("Outputs", vec![("one", "Speakers One")].to_variant());
    center.open_menu();
    center.click_and_settle(OUTPUTS);
    center.click(PLAYER_LOWER);
    let turned = wait_called(&center.daemon, "SetStreamVolume");
    let (id, volume) = turned
        .parameters
        .get::<(u32, f64)>()
        .expect("an app's volume");
    assert!(id == 7 && volume < 0.5, "{id} to {volume}");
}

#[test]
fn the_output_is_chosen_from_its_list() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(OUTPUTS);
    center.click(choice(1));
    wait_until("the second output to be the default", || {
        center.audio("DefaultOutput").get::<String>().as_deref() == Some("two")
    });
}

#[test]
fn the_power_mode_tile_goes_to_the_next_mode() {
    let center = Center::start();
    center.open_menu();
    center.click(POWER_MODE);
    wait_set(
        &center.profiles,
        "ActiveProfile",
        &"performance".to_variant(),
    );
    center.session.compositor().settle();
    center.click(POWER_MODE);
    wait_set(
        &center.profiles,
        "ActiveProfile",
        &"power-saver".to_variant(),
    );
}

const VPN_CHOICE: (i32, i32) = choice_under(3, 3);

#[test]
fn a_vpn_set_up_is_brought_up_and_down_from_the_network_page() {
    let center = Center::start_with_vpn();
    center.open_menu();
    center.click_and_settle(NETWORK_PAGE);
    center.click(VPN_CHOICE);
    let activate = wait_called(center.network(), "ActivateConnection");
    let (connection, _, _) = activate
        .parameters
        .get::<(ObjectPath, ObjectPath, ObjectPath)>()
        .expect("a connection to bring up");
    assert_eq!(connection.as_str(), OFFICE);
    center.session.compositor().settle();
    center.click(VPN_CHOICE);
    let deactivate = wait_called(center.network(), "DeactivateConnection");
    assert_eq!(
        deactivate
            .parameters
            .get::<(ObjectPath,)>()
            .expect("an active connection")
            .0
            .as_str(),
        OFFICE_ACTIVE
    );
}

const VPN_A: &str = "/org/freedesktop/NetworkManager/Settings/2";
const VPN_B: &str = "/org/freedesktop/NetworkManager/Settings/3";
const VPN_C: &str = "/org/freedesktop/NetworkManager/Settings/4";
const VPN_A_ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/20";
const VPN_B_ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/21";
const VPN_C_ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/22";

struct FakeNmManager {
    wired: zbus::zvariant::OwnedObjectPath,
    active: zbus::zvariant::OwnedObjectPath,
    activated_tx: async_channel::Sender<String>,
    deactivated_tx: async_channel::Sender<String>,
    release_rx: async_channel::Receiver<()>,
    read_tx: async_channel::Sender<()>,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl FakeNmManager {
    #[zbus(property)]
    fn devices(&self) -> Vec<zbus::zvariant::OwnedObjectPath> {
        vec![self.wired.clone()]
    }

    #[zbus(property)]
    fn active_connections(&self) -> Vec<zbus::zvariant::OwnedObjectPath> {
        let _ = self.read_tx.try_send(());
        vec![self.active.clone()]
    }

    #[zbus(property)]
    fn wireless_enabled(&self) -> bool {
        self.wired.is_empty()
    }

    #[zbus(property)]
    fn wwan_enabled(&self) -> bool {
        self.wired.is_empty()
    }

    #[zbus(property)]
    fn primary_connection_type(&self) -> String {
        if self.wired.is_empty() {
            String::new()
        } else {
            "802-3-ethernet".to_owned()
        }
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        if self.wired.is_empty() { 0 } else { 70 }
    }

    async fn activate_connection(
        &self,
        connection: zbus::zvariant::OwnedObjectPath,
        device: zbus::zvariant::OwnedObjectPath,
        specific: zbus::zvariant::OwnedObjectPath,
    ) -> zbus::zvariant::OwnedObjectPath {
        let _ = (device, specific);
        let path = connection.to_string();
        let _ = self.activated_tx.send(path.clone()).await;
        if path == VPN_A || path == VPN_C {
            let _ = self.release_rx.recv().await;
        }
        let active = match path.as_str() {
            VPN_A => VPN_A_ACTIVE,
            VPN_B => VPN_B_ACTIVE,
            _ => VPN_C_ACTIVE,
        };
        zbus::zvariant::OwnedObjectPath::try_from(active).expect("active path")
    }

    async fn deactivate_connection(&self, active: zbus::zvariant::OwnedObjectPath) {
        let _ = self.deactivated_tx.send(active.to_string()).await;
    }
}

struct FakeNmSettings {
    paths: Vec<zbus::zvariant::OwnedObjectPath>,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings")]
impl FakeNmSettings {
    fn list_connections(&self) -> Vec<zbus::zvariant::OwnedObjectPath> {
        self.paths.clone()
    }
}

struct FakeVpnProfile {
    name: String,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Settings.Connection")]
impl FakeVpnProfile {
    fn get_settings(&self) -> HashMap<String, HashMap<String, zbus::zvariant::OwnedValue>> {
        let mut connection = HashMap::new();
        connection.insert(
            "id".to_owned(),
            zbus::zvariant::Value::from(self.name.clone())
                .try_into()
                .expect("id value"),
        );
        connection.insert(
            "type".to_owned(),
            zbus::zvariant::Value::from("vpn")
                .try_into()
                .expect("type value"),
        );
        HashMap::from([("connection".to_owned(), connection)])
    }
}

struct FakeWiredDevice {
    active: zbus::zvariant::OwnedObjectPath,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl FakeWiredDevice {
    #[zbus(property)]
    fn device_type(&self) -> u32 {
        u32::from(!self.active.is_empty())
    }

    #[zbus(property)]
    fn state(&self) -> u32 {
        if self.active.is_empty() { 0 } else { 100 }
    }

    #[zbus(property)]
    fn managed(&self) -> bool {
        !self.active.is_empty()
    }

    #[zbus(property)]
    fn active_connection(&self) -> zbus::zvariant::OwnedObjectPath {
        self.active.clone()
    }

    #[zbus(property)]
    fn udi(&self) -> String {
        if self.active.is_empty() {
            "missing".to_owned()
        } else {
            String::new()
        }
    }
}

struct FakeActiveWired {
    id: String,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
impl FakeActiveWired {
    #[zbus(property)]
    fn id(&self) -> String {
        self.id.clone()
    }
}

struct FakeNm {
    _connection: zbus::Connection,
    activated_rx: async_channel::Receiver<String>,
    deactivated_rx: async_channel::Receiver<String>,
    release_tx: async_channel::Sender<()>,
    read_rx: async_channel::Receiver<()>,
}

fn start_fake_nm(address: &str) -> FakeNm {
    let (activated_tx, activated_rx) = async_channel::unbounded();
    let (deactivated_tx, deactivated_rx) = async_channel::unbounded();
    let (release_tx, release_rx) = async_channel::unbounded();
    let (read_tx, read_rx) = async_channel::unbounded();
    let obj = |p: &str| zbus::zvariant::OwnedObjectPath::try_from(p).expect("object path");
    let connection = zbus::block_on(async {
        zbus::connection::Builder::address(address)
            .expect("system bus address")
            .serve_at(
                NM,
                FakeNmManager {
                    wired: obj(WIRED),
                    active: obj(ACTIVE),
                    activated_tx,
                    deactivated_tx,
                    release_rx,
                    read_tx,
                },
            )
            .expect("serve manager")
            .serve_at(
                format!("{NM}/Settings"),
                FakeNmSettings {
                    paths: vec![obj(VPN_A), obj(VPN_B), obj(VPN_C)],
                },
            )
            .expect("serve settings")
            .serve_at(
                VPN_A,
                FakeVpnProfile {
                    name: "Alpha".to_owned(),
                },
            )
            .expect("serve alpha")
            .serve_at(
                VPN_B,
                FakeVpnProfile {
                    name: "Beta".to_owned(),
                },
            )
            .expect("serve beta")
            .serve_at(
                VPN_C,
                FakeVpnProfile {
                    name: "Gamma".to_owned(),
                },
            )
            .expect("serve gamma")
            .serve_at(
                WIRED,
                FakeWiredDevice {
                    active: obj(ACTIVE),
                },
            )
            .expect("serve wired")
            .serve_at(
                ACTIVE,
                FakeActiveWired {
                    id: "Wired".to_owned(),
                },
            )
            .expect("serve active")
            .name("org.freedesktop.NetworkManager")
            .expect("nm name")
            .build()
            .await
            .expect("nm connection")
    });
    FakeNm {
        _connection: connection,
        activated_rx,
        deactivated_rx,
        release_tx,
        read_rx,
    }
}

#[test]
fn toggling_a_second_vpn_while_the_first_is_activating_activates_both() {
    let center = Center::start_without(&["org.freedesktop.NetworkManager"]);
    let nm = start_fake_nm(center.session.system_bus().address());
    recv_within(&nm.read_rx, "NetworkManager initial snapshot");
    center.session.compositor().settle();
    center.open_menu();
    center.click_and_settle(NETWORK_PAGE);

    center.click(choice_under(2, 1));
    assert_eq!(recv_within(&nm.activated_rx, "Alpha activation"), VPN_A);

    center.click(choice_under(2, 2));
    center.session.compositor().settle();
    zbus::block_on(nm.release_tx.send(())).expect("release Alpha");

    let second = zbus::block_on(async {
        match futures_util::future::select(
            std::pin::pin!(nm.activated_rx.recv()),
            std::pin::pin!(async_io::Timer::after(Duration::from_secs(2))),
        )
        .await
        {
            futures_util::future::Either::Left((Ok(path), _)) => Some(path),
            _ => None,
        }
    });
    assert_eq!(
        second.as_deref(),
        Some(VPN_B),
        "clicking Beta while Alpha is activating must activate Beta"
    );
    center.session.compositor().settle();
    thread::sleep(Duration::from_millis(150));
    assert!(
        nm.deactivated_rx.try_recv().is_err(),
        "clicking Beta must not cancel Alpha"
    );

    center.click(choice_under(2, 3));
    assert_eq!(recv_within(&nm.activated_rx, "Gamma activation"), VPN_C);
    center.click(choice_under(2, 3));
    center.session.compositor().settle();
    zbus::block_on(nm.release_tx.send(())).expect("release Gamma");
    assert_eq!(
        recv_within(&nm.deactivated_rx, "Gamma deactivation"),
        VPN_C_ACTIVE
    );
}

fn network_icon_shown(image: &Image) -> bool {
    let end = i32::try_from(image.width).expect("a width");
    (end - 120..end - 98)
        .flat_map(|x| (8..24).map(move |y| (x, y)))
        .any(|(x, y)| image.pixel(x, y).iter().all(|&channel| channel > 200))
}

fn bar(image: &Image) -> Vec<[u8; 3]> {
    (840..900)
        .flat_map(|x| (8..24).map(move |y| (x, y)))
        .map(|(x, y)| image.pixel(x, y))
        .collect()
}

fn tailnet(exiting: bool) -> String {
    format!(
        r#"{{"BackendState": "Running",
            "Self": {{"HostName": "desk", "DNSName": "desk.example.ts.net."}},
            "Peer": {{"key": {{"ID": "n2", "DNSName": "router.example.ts.net.",
                               "Online": true, "ExitNodeOption": true, "ExitNode": {exiting}}}}}}}"#
    )
}

const TAILSCALE_CHOICE: (i32, i32) = choice_under(3, 3);
const NO_EXIT_NODE: (i32, i32) = choice_under(4, 4);

#[test]
fn an_exit_node_in_use_shows_the_mesh_in_the_bar_and_is_left_from_the_page() {
    let center = Center::start();
    let before = bar(&center.screenshot());
    let tailscaled = Tailscaled::start(&center.session, &tailnet(false), true);
    tailscaled.set_status(&tailnet(true));
    wait_until("the mesh in the bar", || {
        bar(&center.screenshot()) != before
    });
    tailscaled.set_status(&tailnet(false));
    wait_until("the mesh gone", || bar(&center.screenshot()) == before);
    tailscaled.set_status(&tailnet(true));
    center.open_menu();
    center.click_and_settle(NETWORK_PAGE);
    center.click(NO_EXIT_NODE);
    wait_until("no exit node asked for", || {
        tailscaled
            .edits()
            .iter()
            .any(|edit| edit.contains(r#""ExitNodeID":"""#))
    });
}

#[test]
fn tailscale_changed_before_its_watch_is_answered_is_read_once_it_is() {
    let center = Center::start();
    let before = bar(&center.screenshot());
    let tailscaled = Tailscaled::start_holding_watchers(&center.session, &tailnet(true), true);
    wait_until("the mesh in the bar", || {
        bar(&center.screenshot()) != before
    });
    tailscaled.set_status(&tailnet(false));
    tailscaled.let_watchers_in();
    wait_until("the mesh gone", || bar(&center.screenshot()) == before);
}

#[test]
fn tailscale_is_brought_down_from_the_network_page() {
    let center = Center::start();
    let tailscaled = Tailscaled::start(&center.session, &tailnet(false), true);
    center.open_menu();
    center.click_and_settle(NETWORK_PAGE);
    wait_until("Tailscale on the page", || {
        center.session.compositor().settle();
        center.click(TAILSCALE_CHOICE);
        !tailscaled.edits().is_empty()
    });
    assert!(tailscaled.edits()[0].contains(r#""WantRunning":false"#));
}

#[test]
fn a_vpn_brought_up_elsewhere_shows_in_the_bar_and_a_vm_does_not() {
    let center = Center::start();
    let before = bar(&center.screenshot());
    let network = center.network().properties(NM);
    network.set(
        "ActiveConnections",
        paths(&[ACTIVE, TUNNEL_ACTIVE, WIREGUARD_ACTIVE]),
    );
    wait_until("an icon for the VPN", || {
        bar(&center.screenshot()) != before
    });
    network.set("ActiveConnections", paths(&[ACTIVE, TUNNEL_ACTIVE]));
    wait_until("no icon for the VM's tap", || {
        bar(&center.screenshot()) == before
    });
}

#[test]
fn a_modem_on_a_network_shows_its_signal_in_the_bar_and_what_it_carries_data_over() {
    let center = Center::start();
    let before = bar(&center.screenshot());
    let modems = ModemManager::start(&center.session);
    wait_until("the modem's signal in the bar", || {
        bar(&center.screenshot()) != before
    });
    center.session.compositor().settle();
    let signal = bar(&center.screenshot());
    let network = center.network().properties(NM);
    network.set("Devices", paths(&[PORT, WIRED, PHONE, WIFI, MOBILE]));
    wait_until("the letters beside the signal", || {
        let shown = bar(&center.screenshot());
        shown != signal && shown != before
    });
    network.set("Devices", paths(&[PORT, WIRED, PHONE, WIFI]));
    wait_until("the signal alone again", || {
        bar(&center.screenshot()) == signal
    });
    // Without a SIM.
    modems.set("State", (-1i32).to_variant());
    wait_until("nothing for a modem that cannot be used", || {
        bar(&center.screenshot()) == before
    });
}

/// The layout the tests of Mobile Data measure their places on: it comes
/// after Bluetooth, under the network's tile.
const WITH_MOBILE_DATA: &str = "[('network', 'medium'), ('bluetooth', 'medium'), ('mobile-data', 'medium'), ('media', 'large'), ('dark-style', 'small'), ('do-not-disturb', 'small'), ('display', 'medium'), ('sound', 'medium')]";
const MOBILE_TOGGLE: (i32, i32) = (NETWORK_TOGGLE.0, NETWORK_TOGGLE.1 + 62);
const MOBILE_PAGE: (i32, i32) = (NETWORK_PAGE.0, NETWORK_PAGE.1 + 62);
const MOBILE_FILL: (i32, i32) = (MOBILE_TOGGLE.0 - 14, MOBILE_TOGGLE.1);

fn with_modem() -> (Center, ModemManager) {
    let center = Center::start_panel(|c| c.layout = tiles(WITH_MOBILE_DATA));
    let before = bar(&center.screenshot());
    let modems = ModemManager::start(&center.session);
    wait_until("the modem's signal in the bar", || {
        bar(&center.screenshot()) != before
    });
    center.session.compositor().settle();
    let signal = bar(&center.screenshot());
    let network = center.network().properties(NM);
    network.set("Devices", paths(&[PORT, WIRED, PHONE, WIFI, MOBILE]));
    wait_until("the letters beside the signal", || {
        let shown = bar(&center.screenshot());
        shown != signal && shown != before
    });
    (center, modems)
}

fn operators(center: &Center) {
    let folder = center
        .session
        .directory()
        .join("data/mobile-broadband-provider-info");
    fs::create_dir_all(&folder).expect("the database's folder");
    fs::write(
        folder.join("serviceproviders.xml"),
        r#"<?xml version="1.0"?>
<!DOCTYPE serviceproviders SYSTEM "serviceproviders.2.dtd">
<serviceproviders format="2.0"><country code="xx"><provider>
  <name>Test Mobile</name>
  <gsm>
    <network-id mcc="001" mnc="01"/>
    <apn value="mms.test"><usage type="mms"/></apn>
    <apn value="internet.test"><usage type="internet"/><username>test</username></apn>
  </gsm>
</provider></country></serviceproviders>"#,
    )
    .expect("the database");
}

#[test]
fn a_sim_not_seen_before_gets_a_connection_to_its_operator_s_access_point() {
    let center = Center::start();
    operators(&center);
    let _modems = ModemManager::start_with_sim(&center.session, "8900000000000000002", "00101");
    let (settings,) = wait_called(center.network(), "AddConnection")
        .parameters
        .get::<(HashMap<String, HashMap<String, Variant>>,)>()
        .expect("a connection");
    let text = |group: &str, key: &str| settings[group][key].get::<String>();
    assert_eq!(text("connection", "type").as_deref(), Some("gsm"));
    assert_eq!(text("gsm", "apn").as_deref(), Some("internet.test"));
    assert_eq!(text("gsm", "username").as_deref(), Some("test"));
    assert_eq!(
        text("gsm", "sim-id").as_deref(),
        Some("8900000000000000002")
    );
    assert_eq!(settings["gsm"]["home-only"].get::<bool>(), Some(true));
    assert_eq!(
        settings["connection"]["autoconnect"].get::<bool>(),
        Some(true)
    );
    // Told of again, the SIM is not set up a second time.
    center
        .network()
        .properties(NM)
        .set("ActiveConnections", paths(&[ACTIVE]));
    let_services_be_read();
    assert_eq!(center.network().calls_to("AddConnection").len(), 1);
}

#[test]
fn a_sim_of_an_operator_the_database_lacks_is_told_of_and_gets_no_connection() {
    let center = Center::start();
    operators(&center);
    let _modems = ModemManager::start_with_sim(&center.session, "8900000000000000003", "00177");
    wait_until("a banner", || center.banner_shown());
    assert!(center.network().calls_to("AddConnection").is_empty());
}

#[test]
fn a_sim_with_a_connection_saved_for_it_gets_no_other() {
    let center = Center::start();
    operators(&center);
    let _modems = ModemManager::start_with_sim(&center.session, ICCID, "00101");
    let_services_be_read();
    assert!(center.network().calls_to("AddConnection").is_empty());
}

const DESKTOP: (i32, i32) = (20, 300);

fn sent(modems: &ModemManager, method: &str) -> Vec<String> {
    modems
        .sim_calls(method)
        .iter()
        .map(|call| call.parameters.print(false).to_string())
        .collect()
}

fn answer(center: &Center, lit: [u8; 3], text: &str) {
    wait_until("a question", || {
        center.screenshot().pixel(DESKTOP.0, DESKTOP.1) != lit
    });
    // Its card has the keyboard a moment after it shows.
    thread::sleep(Duration::from_millis(500));
    let compositor = center.session.compositor();
    compositor.settle();
    compositor.type_text(text);
    compositor.tap("Return");
}

#[test]
fn a_locked_sim_is_asked_for_its_pin_once_and_opened_with_it_when_it_locks_again() {
    let center = Center::start();
    let lit = center.screenshot().pixel(DESKTOP.0, DESKTOP.1);
    let modems = ModemManager::start_locked(&center.session);
    answer(&center, lit, PIN);
    wait_until("the PIN sent", || sent(&modems, "SendPin").len() == 1);
    assert_eq!(sent(&modems, "SendPin"), [format!("('{PIN}',)")]);
    modems.set_locked(false);
    wait_until("the question gone", || {
        center.screenshot().pixel(DESKTOP.0, DESKTOP.1) == lit
    });
    let_services_be_read();
    modems.set_locked(true);
    wait_until("the PIN sent again", || sent(&modems, "SendPin").len() == 2);
    assert_eq!(sent(&modems, "SendPin")[1], format!("('{PIN}',)"));
    assert_eq!(center.screenshot().pixel(DESKTOP.0, DESKTOP.1), lit);
}

#[test]
fn a_wrong_pin_is_asked_for_again_and_not_kept() {
    let center = Center::start();
    let lit = center.screenshot().pixel(DESKTOP.0, DESKTOP.1);
    let modems = ModemManager::start_locked(&center.session);
    answer(&center, lit, "0000");
    wait_until("the wrong PIN sent", || sent(&modems, "SendPin").len() == 1);
    modems.set(
        "UnlockRetries",
        HashMap::from([(2u32, 2u32), (4, 10)]).to_variant(),
    );
    let_services_be_read();
    answer(&center, lit, PIN);
    wait_until("the PIN sent", || sent(&modems, "SendPin").len() == 2);
    // Locked again without having opened, it is asked, not sent the wrong
    // one.
    modems.set("SignalQuality", (10u32, true).to_variant());
    let_services_be_read();
    assert_eq!(
        sent(&modems, "SendPin"),
        ["('0000',)".to_owned(), format!("('{PIN}',)")]
    );
}

#[test]
fn a_blocked_sim_is_opened_with_its_puk_and_given_a_new_pin() {
    let center = Center::start();
    let lit = center.screenshot().pixel(DESKTOP.0, DESKTOP.1);
    let modems = ModemManager::start_locked(&center.session);
    wait_until("the PIN to be asked", || {
        center.screenshot().pixel(DESKTOP.0, DESKTOP.1) != lit
    });
    modems.set("UnlockRequired", 4u32.to_variant());
    let_services_be_read();
    answer(&center, lit, PUK);
    answer(&center, lit, "4321");
    wait_until("the PUK sent", || !sent(&modems, "SendPuk").is_empty());
    assert_eq!(sent(&modems, "SendPuk"), [format!("('{PUK}', '4321')")]);
    assert!(sent(&modems, "SendPin").is_empty());
}

#[test]
fn a_question_for_the_pin_left_comes_back_only_from_the_page_of_mobile_data() {
    let center = Center::start_panel(|c| c.layout = tiles(WITH_MOBILE_DATA));
    let lit = center.screenshot().pixel(DESKTOP.0, DESKTOP.1);
    let modems = ModemManager::start_locked(&center.session);
    wait_until("the PIN to be asked", || {
        center.screenshot().pixel(DESKTOP.0, DESKTOP.1) != lit
    });
    thread::sleep(Duration::from_millis(500));
    center.session.compositor().settle();
    center.key("Escape");
    wait_until("the question gone", || {
        center.screenshot().pixel(DESKTOP.0, DESKTOP.1) == lit
    });
    modems.set("SignalQuality", (10u32, true).to_variant());
    let_services_be_read();
    assert_eq!(center.screenshot().pixel(DESKTOP.0, DESKTOP.1), lit);
    center.open_menu();
    center.click_and_settle(MOBILE_PAGE);
    center.click(choice_under(1, 0));
    answer(&center, lit, PIN);
    wait_until("the PIN sent", || sent(&modems, "SendPin").len() == 1);
}

#[test]
fn mobile_data_is_put_after_the_sliders_the_first_time_a_modem_is_seen() {
    let center = Center::start();
    assert!(!layout(&center).contains("mobile-data"));
    let _modems = ModemManager::start(&center.session);
    wait_until("Mobile Data and Airplane Mode on the controls", || {
        layout(&center)
            .contains("('sound', 'medium'), ('mobile-data', 'medium'), ('airplane-mode', 'medium')")
    });
}

impl Center {
    fn set_airplane_mode(&self, on: bool) {
        (self.session.config())
            .update(|toggles: &mut groups::Toggles| toggles.airplane_mode = on)
            .expect("Airplane Mode written");
    }

    fn toggles(&self) -> groups::Toggles {
        self.session.config().get()
    }

    fn last_set(service: &Service, name: &str) -> Option<Variant> {
        (service.calls_to("Set").iter().rev()).find_map(|call| {
            let (set, to) = call.parameters.get::<(String, Variant)>()?;
            (set == name).then_some(to)
        })
    }
}

#[test]
fn airplane_mode_switches_the_radios_off_together_and_those_that_were_on_back_on() {
    let center = Center::start();
    let_services_be_read();
    // Its symbol comes before the icons there are.
    let icons = |image: &Image| -> Vec<[u8; 3]> {
        (800..900)
            .flat_map(|x| (8..24).map(move |y| image.pixel(x, y)))
            .collect()
    };
    let before = icons(&center.screenshot());
    center.set_airplane_mode(true);
    for (service, radio) in [
        (center.network(), "WirelessEnabled"),
        (center.network(), "WwanEnabled"),
        (center.bluez(), "Powered"),
    ] {
        wait_set(service, radio, &false.to_variant());
    }
    wait_until("its symbol in the bar", || {
        icons(&center.screenshot()) != before
    });
    assert_eq!(
        center.toggles().airplane_mode_restores,
        [groups::Radio::Wifi, groups::Radio::Bluetooth]
    );
    center.set_airplane_mode(false);
    for (service, radio) in [
        (center.network(), "WirelessEnabled"),
        (center.network(), "WwanEnabled"),
        (center.bluez(), "Powered"),
    ] {
        wait_set(service, radio, &true.to_variant());
    }
    wait_until("its symbol gone", || icons(&center.screenshot()) == before);
}

#[test]
fn a_radio_that_was_off_stays_off_once_airplane_mode_ends() {
    let center = Center::start();
    center
        .bluez()
        .properties(ADAPTER)
        .set("Powered", false.to_variant());
    let_services_be_read();
    center.set_airplane_mode(true);
    wait_set(center.network(), "WwanEnabled", &false.to_variant());
    center.set_airplane_mode(false);
    wait_set(center.network(), "WwanEnabled", &true.to_variant());
    wait_set(center.network(), "WirelessEnabled", &true.to_variant());
    let_services_be_read();
    let switched_on = Center::last_set(center.bluez(), "Powered").and_then(|on| on.get::<bool>());
    assert_ne!(switched_on, Some(true));
}

#[test]
fn a_session_started_in_airplane_mode_has_bluetooth_and_the_modems_off() {
    let center = Center::start_configured(|builder| {
        builder.config(|toggles: &mut groups::Toggles| toggles.airplane_mode = true)
    });
    wait_set(center.bluez(), "Powered", &false.to_variant());
    wait_set(center.network(), "WwanEnabled", &false.to_variant());
    // Wi-Fi is as it was left: it may have been switched back on.
    assert_eq!(Center::last_set(center.network(), "WirelessEnabled"), None);
}

fn mobile_setting(center: &Center, group: &str, key: &str) -> Option<bool> {
    let settings = center.network().properties(MOBILE_SAVED).get("Settings")?;
    settings
        .get::<HashMap<String, HashMap<String, Variant>>>()?
        .get(group)?
        .get(key)?
        .get()
}

#[test]
fn mobile_data_comes_onto_the_card_with_a_modem_and_is_switched_off_there() {
    let (center, _modems) = with_modem();
    center.open_menu();
    wait_until("Mobile Data lit", || center.lit(MOBILE_FILL));
    center.click(MOBILE_TOGGLE);
    assert_eq!(wait_called(center.network(), "Disconnect").path, MOBILE);
    wait_until("the connection kept from coming up by itself", || {
        mobile_setting(&center, "connection", "autoconnect") == Some(false)
    });
    wait_until("Mobile Data dark", || !center.lit(MOBILE_FILL));
    center.click(MOBILE_TOGGLE);
    let (connection, device, _) = wait_called(center.network(), "ActivateConnection")
        .parameters
        .get::<(ObjectPath, ObjectPath, ObjectPath)>()
        .expect("a connection to bring up");
    assert_eq!(
        (connection.as_str(), device.as_str()),
        (MOBILE_SAVED, MOBILE)
    );
    assert_eq!(
        mobile_setting(&center, "connection", "autoconnect"),
        Some(true)
    );
}

#[test]
fn data_abroad_is_allowed_from_the_page_of_mobile_data() {
    let (center, _modems) = with_modem();
    center.open_menu();
    wait_until("Mobile Data lit", || center.lit(MOBILE_FILL));
    center.click_and_settle(MOBILE_PAGE);
    center.click(choice_under(1, 0));
    wait_until("roaming allowed", || {
        mobile_setting(&center, "gsm", "home-only") == Some(false)
    });
    // Everything else of the connection is kept.
    assert!(
        center
            .network()
            .properties(MOBILE_SAVED)
            .get("Settings")
            .expect("its settings")
            .print(false)
            .contains("'apn': <'internet'>")
    );
}

#[test]
fn the_modem_is_no_link_on_the_network_s_page_once_it_has_a_tile() {
    let (center, _modems) = with_modem();
    center.open_menu();
    wait_until("Mobile Data lit", || center.lit(MOBILE_FILL));
    center.click_and_settle(NETWORK_PAGE);
    // The open network is where it is without a modem: no link was added
    // above it.
    center.click(choice_under(3, 4));
    let (_, _, point) = wait_called(center.network(), "AddAndActivateConnection")
        .parameters
        .get::<(
            HashMap<String, HashMap<String, Variant>>,
            ObjectPath,
            ObjectPath,
        )>()
        .expect("a network to join");
    assert_eq!(point.as_str(), CAFE);
}

#[test]
fn a_modem_abroad_shows_it_roams_whether_it_carries_data_or_not() {
    let center = Center::start();
    let before = bar(&center.screenshot());
    let modems = ModemManager::start(&center.session);
    wait_until("the modem's signal in the bar", || {
        bar(&center.screenshot()) != before
    });
    center.session.compositor().settle();
    let home = bar(&center.screenshot());
    modems.set_network("RegistrationState", 5u32.to_variant());
    wait_until("the mark of roaming", || bar(&center.screenshot()) != home);
    modems.set_network("RegistrationState", 1u32.to_variant());
    wait_until("the mark gone at home", || {
        bar(&center.screenshot()) == home
    });
}

const SWITCH_ON: (i32, i32) = (899, 70);

#[test]
fn a_page_comes_in_once_the_card_is_gone() {
    let center = Center::start_animated(0.25);
    center.open_menu();
    center.click(NETWORK_PAGE);
    let bare =
        |image: &Image, place: (i32, i32)| close_to(image.pixel(place.0, place.1), MENU_COLOR, 12);
    let mut both_gone = false;
    wait_until("the page's switch", || {
        let image = center.screenshot();
        both_gone |= bare(&image, NETWORK_TOGGLE) && bare(&image, SWITCH_ON);
        close_to(image.pixel(SWITCH_ON.0, SWITCH_ON.1), ACCENT, 8)
    });
    assert!(both_gone, "the tile showed through the page");
}

#[test]
fn a_switch_on_takes_an_accent_beyond_the_named_ones() {
    use gio::prelude::FileExt;

    let center = Center::start_configured(|builder| {
        builder.config(|appearance: &mut groups::Appearance| {
            appearance.accent_from_wallpaper = true;
        })
    });
    let magenta = [192, 58, 158];
    let path = center.session.directory().join("magenta.png");
    let mut encoder = png::Encoder::new(fs::File::create(&path).expect("the picture"), 32, 32);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().expect("the picture's header");
    writer
        .write_image_data(&magenta.repeat(32 * 32))
        .expect("the picture saved");
    writer.finish().expect("the picture saved");
    let uri = gio::File::for_path(&path).uri();
    (center.session.config())
        .update::<groups::Wallpaper>(|wallpaper| wallpaper.show(&uri, ""))
        .expect("the wallpaper written");
    let accent =
        meridian_accent::from_pixels(&[magenta; 64], 8, true).expect("the picture's accent");
    // The grays lean towards the accent, the menu's with them.
    let menu = meridian_toolkit::style::Style::new(meridian_toolkit::style::Choices {
        scheme: meridian_toolkit::style::Scheme::Dark,
        accent,
        ..meridian_toolkit::style::Choices::default()
    })
    .overlay
    .background
    .map(|channel| (channel * 255.0).round() as u8);
    center.click(STATUS);
    wait_until("the menu to open in the accent's greys", || {
        center.shows(MENU, [menu[0], menu[1], menu[2]])
    });
    center.session.compositor().settle();
    center.click(NETWORK_PAGE);
    wait_until("the page's switch in the accent", || {
        let image = center.screenshot();
        close_to(
            image.pixel(SWITCH_ON.0, SWITCH_ON.1),
            accent.to_be_bytes()[1..]
                .try_into()
                .expect("three channels"),
            8,
        )
    });
}

#[test]
fn the_card_takes_a_page_s_height_as_the_one_shown_goes() {
    let center = Center::start_animated(0.25);
    center.open_menu();
    // Down the card's right side, above the dock, its tiles fading out
    // taken for it too.
    let bottom = |image: &Image| {
        (MENU.1..560)
            .rev()
            .find(|&y| close_to(image.pixel(900, y), MENU_COLOR, 24))
    };
    let before = bottom(&center.screenshot()).expect("the card");
    center.click(NETWORK_PAGE);
    let mut seen = Vec::new();
    let mut moved_while_shown = false;
    wait_until("the page's switch", || {
        let image = center.screenshot();
        let now = bottom(&image);
        seen.extend(now);
        let tile_shows = !close_to(
            image.pixel(NETWORK_TOGGLE.0, NETWORK_TOGGLE.1),
            MENU_COLOR,
            12,
        );
        moved_while_shown |= tile_shows && now.is_some_and(|now| now != before);
        close_to(image.pixel(SWITCH_ON.0, SWITCH_ON.1), ACCENT, 8)
    });
    center.session.compositor().settle();
    let after = bottom(&center.screenshot()).expect("the card");
    assert_ne!(before, after, "the page is as tall as the card");
    assert!(moved_while_shown, "the card waited: {seen:?}");
    assert!(
        seen.windows(2)
            .all(|pair| (pair[1] - pair[0]) * (after - before) >= 0),
        "the card went back on its way: {seen:?}"
    );
}

#[test]
fn a_press_on_the_bar_beside_its_applets_opens_the_card() {
    let center = Center::start();
    let compositor = center.session.compositor();
    compositor.fake(meridian_testing::Fake::Touchscreen(true));
    let beside = (300, 16);
    let presses: [&dyn Fn(); 3] = [
        &|| compositor.click(beside.0, beside.1),
        &|| compositor.right_click(beside.0, beside.1),
        &|| compositor.tap_touch(beside.0, beside.1),
    ];
    for press in presses {
        press();
        wait_until("the card to open", || center.menu_shown());
        center.key("Escape");
        wait_until("the card to close", || !center.menu_shown());
    }
}

#[test]
fn a_page_comes_in_where_it_rests() {
    let center = Center::start_animated(0.25);
    center.open_menu();
    center.click(NETWORK_PAGE);
    // The left end of what is on the card around the switch.
    let left_end = |image: &Image| {
        (800..940).find(|&x| (55..87).any(|y| !close_to(image.pixel(x, y), MENU_COLOR, 12)))
    };
    let mut bare = false;
    let mut coming = Vec::new();
    wait_until("the page's switch", || {
        let image = center.screenshot();
        let end = left_end(&image);
        // What the card had there goes first.
        bare |= end.is_none();
        if bare {
            coming.extend(end);
        }
        close_to(image.pixel(SWITCH_ON.0, SWITCH_ON.1), ACCENT, 8)
    });
    center.session.compositor().settle();
    let at_rest = left_end(&center.screenshot()).expect("the switch");
    assert!(
        coming.iter().all(|&end| end + 1 >= at_rest),
        "{coming:?} on the way to {at_rest}"
    );
}

#[test]
fn the_card_is_there_at_once_and_goes_as_one_with_what_is_on_it() {
    let center = Center::start_animated(0.25);
    let behind = center.screenshot().pixel(MENU.0, MENU.1);
    // Beside the network switch's symbol.
    let switch = (NETWORK_TOGGLE.0 - 13, NETWORK_TOGGLE.1 + 2);
    // The card shows once it stands out from what is behind it; a tile is
    // not there while its switch looks like the bare card beside it.
    let bare_card = |image: &Image| {
        let card = image.pixel(MENU.0, MENU.1);
        let tile = image.pixel(switch.0, switch.1);
        card.iter()
            .zip(behind)
            .any(|(&now, was)| now.abs_diff(was) > 40)
            && close_to(tile, card, 6)
    };
    // Part of the way in: neither what is behind it nor the card.
    let faded = |image: &Image| {
        let card = image.pixel(MENU.0, MENU.1);
        !close_to(card, behind, 20) && !close_to(card, MENU_COLOR, 20)
    };
    center.click(STATUS);
    let (mut seen_bare, mut seen_faded) = (false, false);
    wait_until("the menu to open", || {
        let image = center.screenshot();
        seen_bare |= bare_card(&image);
        seen_faded |= faded(&image);
        lit(image.pixel(switch.0, switch.1))
    });
    assert!(!seen_faded, "the card faded in");
    assert!(!seen_bare, "the card came before its tiles");
    center.session.compositor().settle();

    // Closed from within, as its buttons close it.
    center.click(SCREENSHOT);
    let (mut seen_bare, mut seen_faded) = (false, false);
    wait_until("the menu to close", || {
        let image = center.screenshot();
        seen_bare |= bare_card(&image);
        seen_faded |= faded(&image);
        close_to(image.pixel(MENU.0, MENU.1), behind, 4)
    });
    assert!(seen_faded, "the card was gone at once");
    assert!(!seen_bare, "the tiles went before the card");
}

#[test]
fn the_card_fades_out_where_it_is() {
    let center = Center::start_animated(0.25);
    let behind = center.screenshot();
    // Between the top row and the tiles, where the card is bare.
    let bare = (700, 92);
    // Where the card starts, across and down: the first place nearly as
    // far from what is behind it as its bare part is, so that its shadow
    // does not count and how far in it is does not matter.
    let starts = |image: &Image| {
        let differs = |x: i32, y: i32| -> u32 {
            image
                .pixel(x, y)
                .iter()
                .zip(behind.pixel(x, y))
                .map(|(&now, was)| u32::from(now.abs_diff(was)))
                .sum()
        };
        let card = differs(bare.0, bare.1);
        let of_it = |x: i32, y: i32| differs(x, y) * 5 >= card * 4;
        (card > 120).then(|| {
            (
                (0..bare.0).find(|&x| of_it(x, bare.1)),
                (0..bare.1).find(|&y| of_it(bare.0, y)),
            )
        })
    };
    center.open_menu();
    let rests = starts(&center.screenshot()).expect("a card");
    center.key("Escape");
    let mut on_the_way = Vec::new();
    wait_until("the menu to close", || {
        let image = center.screenshot();
        on_the_way.extend(starts(&image));
        close_to(image.pixel(MENU.0, MENU.1), behind.pixel(MENU.0, MENU.1), 4)
    });
    assert!(
        on_the_way.len() > 2 && on_the_way.iter().all(|&started| started == rests),
        "{on_the_way:?} on the way from {rests:?}"
    );
}

#[test]
fn a_card_faded_in_has_all_of_its_glass() {
    let center = Center::start_configured(|builder| (builder.animated(1.0).glass()).dark());
    let compositor = center.session.compositor();
    // Up to a little way in from the left of where the card comes.
    let red_window = Window::open(compositor, "red");
    let red = compositor.wait_window("red");
    red_window.paint(0xe0_20_20);
    compositor.resize_window(red.id, 252, 300);
    compositor.move_window(red.id, 0, 170);
    compositor.settle();
    let middle = (480, 320);
    let backdrop = center.screenshot().pixel(middle.0, middle.1);
    // Where the card's top left comes.
    compositor.move_pointer(240, 200);
    compositor.chord(&["Super_L", "v"]);
    wait_until("the clipboard history", || {
        !close_to(center.screenshot().pixel(middle.0, middle.1), backdrop, 8)
    });
    thread::sleep(Duration::from_secs(1));
    let faded_in = center.screenshot();
    for glass in [false, true] {
        set_glass(&center, glass);
    }
    let afresh = center.screenshot();
    // Under the bar, whose clock may go on a minute meanwhile.
    let (width, height) = (
        i32::try_from(faded_in.width).expect("a width"),
        i32::try_from(faded_in.height).expect("a height"),
    );
    let differing = (34..height)
        .flat_map(|y| (0..width).map(move |x| (x, y)))
        .filter(|&(x, y)| !close_to(faded_in.pixel(x, y), afresh.pixel(x, y), 2))
        .count();
    assert_eq!(differing, 0, "pixels unlike those of the glass sent afresh");
}

#[test]
fn the_menu_s_tooltips_are_glass() {
    let center = Center::start_configured(|builder| builder.glass().dark());
    let compositor = center.session.compositor();
    let red_window = Window::open(compositor, "red");
    let red = compositor.wait_window("red");
    red_window.paint(0xe0_20_20);
    compositor.resize_window(red.id, 300, 200);
    compositor.move_window(red.id, 440, 40);
    compositor.settle();
    let shut = center.screenshot();
    center.click(STATUS);
    wait_until("the menu to open", || {
        center.screenshot().pixel(MENU.0, MENU.1) != shut.pixel(MENU.0, MENU.1)
    });
    thread::sleep(Duration::from_millis(300));
    compositor.settle();
    let before = center.screenshot();
    compositor.move_pointer(SCREENSHOT.0, SCREENSHOT.1);
    let mut text = None;
    wait_until("the tooltip", || {
        let image = center.screenshot();
        let white: Vec<(i32, i32)> = (SCREENSHOT.1 + 14..SCREENSHOT.1 + 60)
            .flat_map(|y| (SCREENSHOT.0 - 80..SCREENSHOT.0 + 80).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let white = |pixel: [u8; 3]| pixel.iter().all(|&channel| channel > 235);
                white(image.pixel(x, y)) && !white(before.pixel(x, y))
            })
            .collect();
        text = white
            .iter()
            .map(|&(x, _)| x)
            .min()
            .zip(white.iter().map(|&(_, y)| y).min())
            .zip(white.iter().map(|&(_, y)| y).max())
            .map(|((left, low), high)| (left, low.midpoint(high)));
        text.is_some()
    });
    compositor.settle();
    let (left, middle) = text.expect("the tooltip's text");
    let pixel = center.screenshot().pixel(left - 4, middle);
    assert!(
        pixel[0] > 80 && i32::from(pixel[0]) - i32::from(pixel[1]) > 25,
        "the tooltip is {pixel:?} beside its text"
    );
}

#[test]
fn a_long_network_name_leaves_the_menu_its_width() {
    let center = Center::start();
    center.open_menu();
    let edges = center.card_edges();
    center.click_and_settle(NETWORK_PAGE);
    assert_eq!(center.card_edges(), edges);
}

#[test]
fn notifications_with_long_buttons_leave_the_menu_its_width() {
    let center = Center::start();
    center.open_menu();
    let edges = center.card_edges();
    center.key("Escape");
    wait_until("the menu to close", || !center.menu_shown());
    // Two from it, for the list to offer the one under the other by the
    // app's name.
    let app = "A Tester Whose Name Goes On Well Past Where Any Card Ends";
    let _first = Notifier::send_from(&center.session, app, false);
    let _notifier = Notifier::send_offering(
        &center.session,
        app,
        "https://www.example.com/share/r/a-place-far-down-a-long-way",
        &[
            "default",
            "Open",
            "read",
            "Mark as Read Right Away",
            "reply",
            "Reply to Everyone in It",
        ],
        false,
    );
    // Over its right end, wherever its left one is.
    center.click(STATUS);
    wait_until("the menu to open", || {
        center.shows((edges.1 - 8, MENU.1), MENU_COLOR)
    });
    center.session.compositor().settle();
    assert_eq!(center.card_edges(), edges);
}

#[test]
fn a_click_under_the_menu_closes_it() {
    let center = Center::start();
    center.open_menu();
    center.click((MENU.0, 748));
    wait_until("the menu to close", || !center.menu_shown());
}

#[test]
fn dark_style_is_switched_on() {
    let center = Center::start_configured(SessionBuilder::light);
    center.click(STATUS);
    wait_until("the menu to open, light", || {
        center.shows(MENU, [0xFF, 0xFF, 0xFF])
    });
    center.session.compositor().settle();
    center.click(DARK_STYLE);
    wait_until("the dark style", || center.dark());
}

#[test]
fn a_tile_turned_ticks_the_motor() {
    let center = Center::start();
    center.session.compositor().fake(Fake::Motor(true));
    center.open_menu();
    center.session.compositor().settle();
    assert_eq!(center.session.compositor().felt(), Vec::<String>::new());
    center.click(DARK_STYLE);
    let mut felt = Vec::new();
    wait_felt(&center, &mut felt, |felt| !felt.is_empty());
    assert_eq!(felt, ["control"]);
}

#[test]
fn night_light_is_switched_on() {
    let center = Center::start();
    center.open_menu();
    center.click(NIGHT_LIGHT);
    wait_until("night light", || displays(&center).night_light);
}

const SENSORS: &str = "net.hadess.SensorProxy";
const SENSORS_PATH: &str = "/net/hadess/SensorProxy";
const SENSORS_XML: &str = r#"<node><interface name="net.hadess.SensorProxy">
  <method name="ClaimLight"/>
  <method name="ReleaseLight"/>
  <property name="HasAmbientLight" type="b" access="read"/>
  <property name="LightLevel" type="d" access="read"/>
</interface></node>"#;
const AUTO_BRIGHTNESS: (i32, i32) = (624, 371);
const BESIDE_AUTO_BRIGHTNESS: (i32, i32) = (747, 371);

fn light_sensor(center: &Center, found: bool) -> Service {
    Service::builder(SENSORS)
        .object_with_properties(
            SENSORS_PATH,
            SENSORS_XML,
            &[
                ("HasAmbientLight", found.to_variant()),
                ("LightLevel", 100.0.to_variant()),
            ],
            |_, _| Ok(None),
        )
        .start(center.session.system_bus().address())
}

#[test]
fn automatic_brightness_is_switched_on_where_there_is_a_light_sensor() {
    let center = Center::start_panel(|c| c.visible_rows = 5);
    center.open_menu();
    assert!(
        !center.shows(BESIDE_AUTO_BRIGHTNESS, MENU_COLOR),
        "nothing under the sliders"
    );
    let _sensors = light_sensor(&center, true);
    wait_until("the card grown for the tile", || {
        center.shows(BESIDE_AUTO_BRIGHTNESS, MENU_COLOR)
    });
    center.click(AUTO_BRIGHTNESS);
    wait_until("automatic brightness", || displays(&center).auto_brightness);
}

fn light_sensor_still_looking(center: &Center, found: bool) -> Service {
    Service::builder(SENSORS)
        .object_with_properties(
            SENSORS_PATH,
            SENSORS_XML,
            &[
                ("HasAmbientLight", false.to_variant()),
                ("LightLevel", 0.0.to_variant()),
            ],
            move |call, properties| {
                if call.method == "ClaimLight" && found {
                    properties.set_quietly("HasAmbientLight", true.to_variant());
                }
                Ok(None)
            },
        )
        .start(center.session.system_bus().address())
}

#[test]
fn a_light_sensor_found_after_the_service_starts_is_heard_of() {
    let center = Center::start_panel(|c| c.visible_rows = 5);
    center.open_menu();
    let sensors = light_sensor_still_looking(&center, true);
    wait_until("the tile, the slider under it", || {
        center.shows(BESIDE_AUTO_BRIGHTNESS, MENU_COLOR)
    });
    wait_until("the sensor let go of again", || {
        sensors.calls_to("ReleaseLight").len() == 1
    });
    assert_eq!(sensors.calls_to("ClaimLight").len(), 1);
}

#[test]
fn without_a_light_sensor_the_claim_stays_for_one_to_come() {
    let center = Center::start();
    let sensors = light_sensor_still_looking(&center, false);
    wait_until("the sensor claimed", || {
        sensors.calls_to("ClaimLight").len() == 1
    });
    center.session.compositor().settle();
    assert!(sensors.calls_to("ReleaseLight").is_empty());
    assert_eq!(sensors.calls_to("ClaimLight").len(), 1, "asked once");
}

#[test]
fn without_a_light_sensor_automatic_brightness_takes_no_room() {
    let center = Center::start();
    let _sensors = light_sensor(&center, false);
    center.open_menu();
    center.session.compositor().settle();
    assert!(
        !center.shows(BESIDE_AUTO_BRIGHTNESS, MENU_COLOR),
        "no slider"
    );
    assert!(!panel(&center).auto_brightness_placed);
}

#[test]
fn a_light_sensor_puts_automatic_brightness_on_one_s_own_layout_once() {
    const OWN: &str = "[('network', 'medium'), ('display', 'wide')]";
    let center = Center::start_panel(|c| c.layout = tiles(OWN));
    let sensors = light_sensor(&center, true);
    wait_until("the control put before the sliders", || {
        layout(&center)
            == "[('network', 'medium'), ('auto-brightness', 'medium'), ('display', 'wide')]"
    });
    assert!(panel(&center).auto_brightness_placed);
    set_layout(&center, OWN);
    sensors
        .properties(SENSORS_PATH)
        .set("LightLevel", 500.0.to_variant());
    center.session.compositor().settle();
    assert_eq!(layout(&center), OWN);
}

fn tile_ends(center: &Center, (x, y): (i32, i32)) -> (i32, i32) {
    let image = center.screenshot();
    let tile = |x: &i32| !close_to(image.pixel(*x, y), MENU_COLOR, 8);
    let left = (0..x).rev().take_while(tile).last().unwrap_or(x);
    let width = i32::try_from(image.width).expect("a width");
    let right = (x..width).take_while(tile).last().unwrap_or(x);
    (left, right)
}

#[test]
fn a_tile_sinks_while_it_is_pressed() {
    let center = Center::start();
    center.open_menu();
    let compositor = center.session.compositor();
    compositor.move_pointer(DO_NOT_DISTURB.0, DO_NOT_DISTURB.1);
    compositor.settle();
    let (left, right) = tile_ends(&center, DO_NOT_DISTURB);
    // Let go before a long press, which opens Settings.
    compositor.press(DO_NOT_DISTURB.0, DO_NOT_DISTURB.1);
    wait_until("the tile smaller under the press", || {
        let (pressed_left, pressed_right) = tile_ends(&center, DO_NOT_DISTURB);
        pressed_left > left && pressed_right < right
    });
    compositor.release();
    wait_until("the tile as large as it was", || {
        tile_ends(&center, DO_NOT_DISTURB) == (left, right)
    });
}

#[test]
fn wired_is_disconnected_from_the_wifi_page() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(NETWORK_PAGE);
    center.click(choice_under(1, 1));
    assert_eq!(wait_called(center.network(), "Disconnect").path, WIRED);
}

#[test]
fn the_tile_disconnects_the_wired_connection_in_use() {
    let center = Center::start();
    center.open_menu();
    center.click(NETWORK_TOGGLE);
    assert_eq!(wait_called(center.network(), "Disconnect").path, WIRED);
}

#[test]
fn wifi_is_switched_off_from_the_page_while_wired() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(NETWORK_PAGE);
    // The switch at the end of the Wi-Fi heading.
    let (_, y) = choice_under(2, 3);
    center.click((901, y - 1));
    wait_set(center.network(), "WirelessEnabled", &false.to_variant());
}

#[test]
fn a_phone_is_brought_up_over_bluetooth_from_the_page() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(NETWORK_PAGE);
    center.click(choice_under(2, 2));
    let activate = wait_called(center.network(), "ActivateConnection");
    let (_, device, _) = activate
        .parameters
        .get::<(ObjectPath, ObjectPath, ObjectPath)>()
        .expect("a device to bring up");
    assert_eq!(device.as_str(), PHONE);
}

#[test]
fn the_page_switch_does_what_the_tile_does() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(NETWORK_PAGE);
    center.click(PAGE_SWITCH);
    assert_eq!(wait_called(center.network(), "Disconnect").path, WIRED);
}

#[test]
fn back_returns_to_the_card() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(BLUETOOTH_PAGE);
    center.click_and_settle(BACK);
    center.click(NETWORK_TOGGLE);
    assert_eq!(wait_called(center.network(), "Disconnect").path, WIRED);
}

#[test]
fn an_open_network_is_joined_from_the_list() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(NETWORK_PAGE);
    wait_called(center.network(), "RequestScan");
    center.click(choice_under(3, 4));
    let join = wait_called(center.network(), "AddAndActivateConnection");
    let (settings, _, point) = join
        .parameters
        .get::<(
            HashMap<String, HashMap<String, Variant>>,
            ObjectPath,
            ObjectPath,
        )>()
        .expect("a connection to add");
    assert_eq!(point.as_str(), CAFE);
    assert!(!settings.contains_key("802-11-wireless-security"));
}

#[test]
fn a_secured_network_asks_for_its_password() {
    let center = Center::start();
    let compositor = center.session.compositor();
    center.open_menu();
    center.click_and_settle(NETWORK_PAGE);
    // The screen dims under the question, which may come before a picture
    // of the screen is taken.
    let before = center.screenshot().pixel(20, 300);
    center.click(choice_under(3, 3));
    wait_until("the password to be asked", || {
        center.screenshot().pixel(20, 300) != before
    });
    compositor.settle();
    compositor.type_text("hunter22");
    compositor.tap("Return");
    let join = wait_called(center.network(), "AddAndActivateConnection");
    let (settings, _, point) = join
        .parameters
        .get::<(
            HashMap<String, HashMap<String, Variant>>,
            ObjectPath,
            ObjectPath,
        )>()
        .expect("a connection to add");
    assert_eq!(point.as_str(), HOME);
    let password = settings["802-11-wireless-security"]["psk"].get::<String>();
    assert_eq!(password.as_deref(), Some("hunter22"));
}

#[test]
fn a_wpa3_sae_network_is_joined_with_sae_key_mgmt() {
    let center = Center::start();
    let before_reads = center.network().calls_to("GetSettings").len();
    // 0x488 = CCMP + SAE without PSK (WPA3-Personal only).
    center
        .network()
        .properties(HOME)
        .set("RsnFlags", 0x488u32.to_variant());
    wait_until("the updated AP security read", || {
        center.network().calls_to("GetSettings").len() > before_reads
    });
    let compositor = center.session.compositor();
    center.open_menu();
    center.click_and_settle(NETWORK_PAGE);
    let before = center.screenshot().pixel(20, 300);
    center.click(choice_under(3, 3));
    wait_until("the password to be asked", || {
        center.screenshot().pixel(20, 300) != before
    });
    compositor.settle();
    compositor.type_text("hunter22");
    compositor.tap("Return");
    let join = wait_called(center.network(), "AddAndActivateConnection");
    let (settings, _, point) = join
        .parameters
        .get::<(
            HashMap<String, HashMap<String, Variant>>,
            ObjectPath,
            ObjectPath,
        )>()
        .expect("a connection to add");
    assert_eq!(point.as_str(), HOME);
    let security = &settings["802-11-wireless-security"];
    assert_eq!(security["psk"].get::<String>().as_deref(), Some("hunter22"));
    assert_eq!(security["key-mgmt"].get::<String>().as_deref(), Some("sae"));
}

fn ask_agent(
    center: &Center,
    connection: &gio::DBusConnection,
    method: &str,
    parameters: &[Variant],
) -> thread::JoinHandle<Result<Variant, glib::Error>> {
    let default = wait_called(center.bluez(), "RequestDefaultAgent");
    let shell = default.sender.expect("the shell's name");
    let agent = default.parameters.child_value(0);
    let (connection, method) = (connection.clone(), method.to_owned());
    let parameters = Variant::tuple_from_iter(
        std::iter::once(path(HEADPHONES).to_variant()).chain(parameters.iter().cloned()),
    );
    thread::spawn(move || {
        connection.call_sync(
            Some(&shell),
            agent.str().expect("an object path"),
            "org.bluez.Agent1",
            &method,
            Some(&parameters),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
    })
}

fn wait_asked(center: &Center, before: [u8; 3]) {
    wait_until("a question asked", || {
        center.screenshot().pixel(20, 300) != before
    });
    center.session.compositor().settle();
}

#[test]
fn a_passkey_typed_pairs_the_device() {
    let center = Center::start();
    let before = center.screenshot().pixel(20, 300);
    let asked = ask_agent(&center, center.bluez().connection(), "RequestPasskey", &[]);
    wait_asked(&center, before);
    let compositor = center.session.compositor();
    compositor.type_text("012345");
    compositor.tap("Return");
    let passkey = asked.join().unwrap().expect("a passkey");
    assert_eq!(passkey.get::<(u32,)>(), Some((12345,)));
}

#[test]
fn a_passkey_takes_six_digits_at_most() {
    let center = Center::start();
    let before = center.screenshot().pixel(20, 300);
    let asked = ask_agent(&center, center.bluez().connection(), "RequestPasskey", &[]);
    wait_asked(&center, before);
    let compositor = center.session.compositor();
    compositor.type_text("6543210");
    compositor.tap("Return");
    let passkey = asked.join().unwrap().expect("a passkey");
    assert_eq!(passkey.get::<(u32,)>(), Some((654_321,)));
}

#[test]
fn a_passkey_to_compare_left_refuses_the_pairing() {
    let center = Center::start();
    let before = center.screenshot().pixel(20, 300);
    let asked = ask_agent(
        &center,
        center.bluez().connection(),
        "RequestConfirmation",
        &[123_456u32.to_variant()],
    );
    wait_asked(&center, before);
    center.key("Escape");
    let refused = asked.join().unwrap().expect_err("refused");
    assert_eq!(
        gio::DBusError::remote_error(&refused).as_deref(),
        Some("org.bluez.Error.Rejected")
    );
}

#[test]
fn only_bluez_asks_the_pairing_agent() {
    let center = Center::start();
    let stranger = gio::DBusConnection::for_address_sync(
        center.session.system_bus().address(),
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
    .expect("a connection of another program");
    let refused = ask_agent(&center, &stranger, "RequestAuthorization", &[])
        .join()
        .unwrap()
        .expect_err("refused");
    assert_eq!(
        gio::DBusError::remote_error(&refused).as_deref(),
        Some("org.freedesktop.DBus.Error.AccessDenied")
    );
}

struct SlowAgentManager {
    registered: async_channel::Sender<(String, String)>,
}

#[zbus::interface(name = "org.bluez.AgentManager1")]
impl SlowAgentManager {
    fn register_agent(&self, agent: zbus::zvariant::OwnedObjectPath, capability: &str) {
        let _ = (self.registered.is_closed(), agent, capability);
    }

    async fn request_default_agent(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        agent: zbus::zvariant::OwnedObjectPath,
    ) {
        let sender = header.sender().expect("agent sender").as_str().to_owned();
        let _ = self.registered.send((sender, agent.to_string())).await;
    }
}

struct SlowDevice {
    started: async_channel::Sender<()>,
    release: async_channel::Receiver<()>,
}

#[zbus::interface(name = "org.bluez.Device1")]
impl SlowDevice {
    #[zbus(property)]
    async fn alias(&self) -> String {
        let _ = self.started.send(()).await;
        let _ = self.release.recv().await;
        "Headphones".to_owned()
    }
}

fn call_agent_with_timeout<B: serde::Serialize + zbus::zvariant::DynamicType + Send + 'static>(
    bluez: zbus::Connection,
    shell: String,
    agent: String,
    method: &'static str,
    body: B,
) -> thread::JoinHandle<Result<zbus::Message, String>> {
    thread::spawn(move || {
        zbus::block_on(async {
            let call = bluez.call_method(
                Some(shell.as_str()),
                agent.as_str(),
                Some("org.bluez.Agent1"),
                method,
                &body,
            );
            let timeout = async_io::Timer::after(Duration::from_secs(2));
            match futures_util::future::select(std::pin::pin!(call), std::pin::pin!(timeout)).await
            {
                futures_util::future::Either::Left((Ok(reply), _)) => Ok(reply),
                futures_util::future::Either::Left((
                    Err(zbus::Error::MethodError(name, ..)),
                    _,
                )) => Err(name.as_str().to_owned()),
                futures_util::future::Either::Left((Err(error), _)) => Err(error.to_string()),
                futures_util::future::Either::Right(_) => Err("timeout".to_owned()),
            }
        })
    })
}

fn recv_within<T>(rx: &async_channel::Receiver<T>, label: &str) -> T {
    zbus::block_on(async {
        match futures_util::future::select(
            std::pin::pin!(rx.recv()),
            std::pin::pin!(async_io::Timer::after(Duration::from_secs(5))),
        )
        .await
        {
            futures_util::future::Either::Left((Ok(value), _)) => value,
            _ => panic!("timed out waiting for {label}"),
        }
    })
}

struct SlowBluez {
    connection: zbus::Connection,
    shell: String,
    agent: String,
    started_rx: async_channel::Receiver<()>,
    release_tx: async_channel::Sender<()>,
    before: [u8; 3],
}

impl SlowBluez {
    fn cancel_while_resolving_alias<
        B: serde::Serialize + zbus::zvariant::DynamicType + Send + 'static,
    >(
        &self,
        center: &Center,
        method: &'static str,
        body: B,
    ) {
        let pending = call_agent_with_timeout(
            self.connection.clone(),
            self.shell.clone(),
            self.agent.clone(),
            method,
            body,
        );
        recv_within(&self.started_rx, method);
        zbus::block_on(async {
            self.connection
                .call_method(
                    Some(self.shell.as_str()),
                    self.agent.as_str(),
                    Some("org.bluez.Agent1"),
                    "Cancel",
                    &(),
                )
                .await
                .expect("Cancel call");
            self.release_tx.send(()).await.expect("release Alias");
        });
        let outcome = pending.join().expect("agent call thread");
        assert_eq!(outcome.err().as_deref(), Some("org.bluez.Error.Canceled"));
        center.session.compositor().settle();
        thread::sleep(Duration::from_millis(250));
        assert_eq!(
            center.screenshot().pixel(20, 300),
            self.before,
            "canceled {method} opened a stale pairing prompt"
        );
    }
}

#[test]
fn canceling_pairing_while_resolving_device_name_shows_no_stale_prompt() {
    let center = Center::start_without(&["org.bluez"]);
    let (reg_tx, reg_rx) = async_channel::unbounded();
    let (started_tx, started_rx) = async_channel::unbounded();
    let (release_tx, release_rx) = async_channel::unbounded();
    let connection = zbus::block_on(async {
        zbus::connection::Builder::address(center.session.system_bus().address())
            .expect("system bus address")
            .serve_at("/org/bluez", SlowAgentManager { registered: reg_tx })
            .expect("serve agent manager")
            .serve_at(
                HEADPHONES,
                SlowDevice {
                    started: started_tx,
                    release: release_rx,
                },
            )
            .expect("serve device")
            .name("org.bluez")
            .expect("org.bluez name")
            .build()
            .await
            .expect("bluez connection")
    });
    let (shell, agent) = recv_within(&reg_rx, "Bluetooth agent registration");
    let device = zbus::zvariant::OwnedObjectPath::try_from(HEADPHONES).expect("device path");
    let bluez = SlowBluez {
        connection,
        shell,
        agent,
        started_rx,
        release_tx,
        before: center.screenshot().pixel(20, 300),
    };

    bluez.cancel_while_resolving_alias(
        &center,
        "RequestConfirmation",
        (device.clone(), 123_456u32),
    );
    bluez.cancel_while_resolving_alias(&center, "DisplayPasskey", (device, 654_321u32, 0u16));
}

#[test]
fn a_connected_device_shows_its_battery() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(BLUETOOTH_PAGE);
    center.click(choice(0));
    wait_called(center.bluez(), "Connect");
    let row = |image: &Image| {
        (600..900)
            .map(|x| image.pixel(x, choice(0).1))
            .collect::<Vec<_>>()
    };
    center.session.compositor().settle();
    let at_80 = row(&center.screenshot());
    center
        .bluez()
        .properties_of(HEADPHONES, "org.bluez.Battery1")
        .set("Percentage", 20u8.to_variant());
    wait_until("the battery's new level", || {
        row(&center.screenshot()) != at_80
    });
}

#[test]
fn a_bluetooth_device_is_connected_from_the_list() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(BLUETOOTH_PAGE);
    center.click(choice(0));
    assert_eq!(wait_called(center.bluez(), "Connect").path, HEADPHONES);
}

#[test]
fn bluetooth_is_switched_off() {
    let center = Center::start();
    center.open_menu();
    center.click(BLUETOOTH_TOGGLE);
    wait_set(center.bluez(), "Powered", &false.to_variant());
}

#[test]
fn the_power_menu_suspends() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(POWER);
    center.click(choice(0));
    let suspend = wait_called(&center.logind, "Suspend");
    assert_eq!(suspend.parameters.get::<(bool,)>(), Some((true,)));
}

#[test]
fn without_bluetooth_the_tiles_after_it_take_its_place() {
    let center = Center::start_without(&["org.bluez"]);
    center.open_menu();
    // The media, beside the network, where Bluetooth would be.
    wait_until("the cover", || center.shows((801, 135), [255, 0, 0]));
}

#[test]
fn without_connections_the_media_takes_their_place() {
    let center = Center::start_without(&["org.bluez", "org.freedesktop.NetworkManager"]);
    center.open_menu();
    assert!(
        center.shows(COVER_LEFT, [255, 0, 0]),
        "the cover is not on the left"
    );
}

#[test]
fn the_controls_go_where_the_layout_puts_them() {
    let center = Center::start_configured(SessionBuilder::light);
    set_layout(&center, "[('dark-style', 'medium'), ('media', 'wide')]");
    center.click(STATUS);
    wait_until("the menu to open, light", || {
        center.shows(MENU, [0xFF, 0xFF, 0xFF])
    });
    center.session.compositor().settle();
    // The media across the card, under Dark Style, its cover on the left.
    assert!(
        center.shows((610, 185), [255, 0, 0]),
        "the cover is not under Dark Style"
    );
    center.click(NETWORK_TOGGLE);
    wait_until("the dark style", || center.dark());
}

fn settings_writing_down(session: &Session) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let opened = session.directory().join("settings-opened");
    let program = session.directory().join("settings");
    fs::write(
        &program,
        format!("#!/bin/sh\necho \"$1\" >> {}\n", opened.display()),
    )
    .expect("the stand-in written");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("it runs");
    let applications = session.directory().join("data/applications");
    fs::create_dir_all(&applications).expect("a place for apps");
    fs::write(
        applications.join("org.meridian.Settings.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=Settings\nExec={}\n",
            program.display()
        ),
    )
    .expect("Settings installed");
    opened
}

#[test]
fn a_control_held_opens_its_page_of_settings() {
    let center = Center::start();
    let opened = settings_writing_down(&center.session);
    center.open_menu();
    let compositor = center.session.compositor();
    compositor.hold_dragged(BLUETOOTH_PAGE, BLUETOOTH_PAGE);
    thread::sleep(Duration::from_secs(1));
    compositor.release();
    wait_until("Settings at Bluetooth's page", || {
        fs::read_to_string(&opened).is_ok_and(|pages| pages == "bluetooth\n")
    });
    wait_until("the menu to close", || !center.menu_shown());
    // The network tile shows the cable in use, not Wi-Fi.
    center.open_menu();
    compositor.hold_dragged(NETWORK_PAGE, NETWORK_PAGE);
    thread::sleep(Duration::from_secs(1));
    compositor.release();
    wait_until("Settings at the network's page", || {
        fs::read_to_string(&opened).is_ok_and(|pages| pages == "bluetooth\nnetwork\n")
    });
}

#[test]
fn a_right_click_on_a_control_opens_its_page_of_settings() {
    let center = Center::start();
    let opened = settings_writing_down(&center.session);
    center.open_menu();
    let dark = center.dark();
    center
        .session
        .compositor()
        .right_click(DARK_STYLE.0, DARK_STYLE.1);
    wait_until("Settings at the appearance page", || {
        fs::read_to_string(&opened).is_ok_and(|pages| pages == "appearance\n")
    });
    assert_eq!(center.dark(), dark, "the dark style switched too");
}

#[test]
fn a_slider_held_still_opens_nothing() {
    let center = Center::start();
    let opened = settings_writing_down(&center.session);
    center.open_menu();
    let compositor = center.session.compositor();
    let middle = (i32::midpoint(SLIDER_LEFT, SLIDER_RIGHT), VOLUME_Y);
    compositor.hold_dragged(middle, middle);
    thread::sleep(Duration::from_secs(1));
    compositor.release();
    thread::sleep(Duration::from_millis(500));
    assert!(!opened.exists(), "Settings opened");
    assert!(center.menu_shown(), "the menu closed");
}

/// The button that lays the controls out, before Settings.
const EDIT: (i32, i32) = (792, 70);
const DARK_STYLE_BADGE: (i32, i32) = (773, 169);
const ADD_CONTROLS: (i32, i32) = (720, 358);
const RESET: (i32, i32) = (819, 358);

fn panel(center: &Center) -> groups::ControlCenter {
    center.session.config().get()
}

fn layout(center: &Center) -> String {
    written(&panel(center).layout)
}

fn displays(center: &Center) -> groups::Displays {
    center.session.config().get()
}

fn change_panel(center: &Center, change: impl FnOnce(&mut groups::ControlCenter)) {
    (center.session.config().update(change)).expect("the Control Center's settings written");
}

fn set_layout(center: &Center, layout: &str) {
    change_panel(center, |c| c.layout = tiles(layout));
}

#[test]
fn a_control_clicked_while_laying_out_takes_its_next_size() {
    let center = Center::start();
    center.open_menu();
    let dark = center.dark();
    center.click_and_settle(EDIT);
    center.click(DARK_STYLE);
    wait_until("Dark Style medium", || {
        layout(&center).contains("('dark-style', 'medium')")
    });
    assert_eq!(center.dark(), dark, "the dark style switched too");
}

#[test]
fn a_control_is_taken_off_by_its_badge_and_put_back_from_the_list() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(EDIT);
    center.click_and_settle(DARK_STYLE_BADGE);
    wait_until("Dark Style taken off", || {
        !layout(&center).contains("dark-style")
    });
    center.click_and_settle(ADD_CONTROLS);
    // Under Airplane Mode, which no card starts with.
    center.click(choice(1));
    wait_until("Dark Style put back at the end", || {
        layout(&center).ends_with("('dark-style', 'small')]")
    });
}

#[test]
fn a_control_dragged_takes_the_place_of_another() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(EDIT);
    center.session.compositor().drag(
        (i32::midpoint(SLIDER_LEFT, SLIDER_RIGHT), VOLUME_Y),
        NETWORK_PAGE,
    );
    wait_until("the sound first", || {
        layout(&center).starts_with("[('sound', 'medium'), ('network', 'medium')")
    });
}

#[test]
fn closing_the_card_ends_laying_out() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(EDIT);
    center.key("Escape");
    wait_until("the menu to close", || !center.menu_shown());
    center.open_menu();
    let dark = center.dark();
    center.click(DARK_STYLE);
    wait_until("the dark style switched", || center.dark() != dark);
}

fn custom_tile(
    id: &str,
    title: &str,
    kind: &str,
    [command, off_command, check]: [String; 3],
) -> groups::CustomTile {
    groups::CustomTile {
        id: id.to_owned(),
        title: title.to_owned(),
        icon: String::new(),
        kind: kind.to_owned(),
        command,
        off_command,
        check,
    }
}

#[test]
fn a_button_of_one_s_own_runs_its_command_and_held_opens_its_settings() {
    let center = Center::start();
    let opened = settings_writing_down(&center.session);
    let ran = center.session.directory().join("ran");
    let run = format!("touch {}", ran.display());
    change_panel(&center, |c| {
        c.custom_tiles = vec![custom_tile(
            "b",
            "Run",
            "button",
            [run, String::new(), String::new()],
        )];
    });
    set_layout(&center, "[('custom:b', 'medium')]");
    center.open_menu();
    center.click(NETWORK_TOGGLE);
    wait_until("the command run", || ran.exists());
    wait_until("the menu to close", || !center.menu_shown());
    // Gone once it has faded out.
    thread::sleep(Duration::from_millis(450));
    center.open_menu();
    center
        .session
        .compositor()
        .right_click(NETWORK_TOGGLE.0, NETWORK_TOGGLE.1);
    wait_until("Settings at the Control Center page", || {
        fs::read_to_string(&opened).is_ok_and(|pages| pages == "control-center\n")
    });
}

#[test]
fn a_toggle_of_one_s_own_follows_what_its_check_tells() {
    let center = Center::start();
    let on = center.session.directory().join("on");
    let on = on.display();
    change_panel(&center, |c| {
        c.custom_tiles = vec![custom_tile(
            "t",
            "Lamp",
            "toggle",
            [
                format!("touch {on}"),
                format!("rm {on}"),
                format!("test -e {on}"),
            ],
        )];
    });
    set_layout(&center, "[('custom:t', 'medium')]");
    // The round icon's fill, clear of its glyph.
    let fill = (NETWORK_TOGGLE.0 - 14, NETWORK_TOGGLE.1);
    center.open_menu();
    center.click(NETWORK_TOGGLE);
    wait_until("switched on", || {
        center.session.directory().join("on").exists()
    });
    wait_until("the toggle lit", || center.lit(fill));
    fs::remove_file(center.session.directory().join("on")).expect("switched off elsewhere");
    center.key("Escape");
    wait_until("the menu to close", || !center.menu_shown());
    center.open_menu();
    wait_until("the toggle off", || !center.lit(fill));
}

#[test]
fn glass_and_the_microphone_are_switched_from_their_controls() {
    let center = Center::start();
    set_layout(&center, "[('glass', 'medium'), ('microphone', 'medium')]");
    center.open_menu();
    center.click(NETWORK_TOGGLE);
    wait_until("glass switched", || {
        center.session.config().get::<groups::Glass>().enabled
    });
    center.click((814, NETWORK_TOGGLE.1));
    let muted = wait_called(&center.daemon, "SetInputMuted");
    assert_eq!(muted.parameters.get::<(bool,)>(), Some((true,)));
}

#[test]
fn a_behaviour_switched_from_the_card_leaves_it_open() {
    let center = Center::start();
    set_layout(&center, "[('performance-overlay', 'medium')]");
    center.open_menu();
    center.click(NETWORK_TOGGLE);
    let overlay = || center.session.config().get::<groups::Performance>().overlay;
    wait_until("the overlay switched", overlay);
    center.click(NETWORK_TOGGLE);
    wait_until("the overlay switched back on the card", || !overlay());
}

#[test]
fn animations_switched_elsewhere_show_on_their_control() {
    // The round icon's fill, clear of its glyph.
    let fill = (NETWORK_TOGGLE.0 - 14, NETWORK_TOGGLE.1);
    let center = Center::start();
    set_layout(&center, "[('animations', 'medium')]");
    center.open_menu();
    wait_until("the control off", || !center.lit(fill));
    (center.session.config())
        .update(|motion: &mut groups::Motion| motion.animations = true)
        .expect("the motion settings written");
    wait_until("the control lit", || center.lit(fill));
}

#[test]
fn the_rotation_lock_holds_the_screen_as_it_is() {
    let center = Center::start();
    set_layout(&center, "[('rotation-lock', 'medium')]");
    center.open_menu();
    center.click(NETWORK_TOGGLE);
    wait_until("the rotation locked", || center.toggles().rotation_locked);
    center.click(NETWORK_TOGGLE);
    wait_until("the rotation let go", || !center.toggles().rotation_locked);
}

fn dark_style_at(center: &Center, y: i32) -> Option<i32> {
    let image = center.screenshot();
    let lit: Vec<i32> = (500..940).filter(|&x| lit(image.pixel(x, y))).collect();
    Some((lit.first()? + lit.last()?) / 2)
}

#[test]
fn a_control_dragged_follows_the_pointer_and_glides_back_to_its_place() {
    let center = Center::start_configured(|builder| builder.animated(0.25).dark());
    center.open_menu();
    center.click_and_settle(EDIT);
    let compositor = center.session.compositor();
    // Less than half a column on, it keeps its own place.
    let held = (DARK_STYLE.0 + 30, DARK_STYLE.1);
    compositor.hold_dragged(DARK_STYLE, held);
    wait_until("the control under the pointer", || {
        dark_style_at(&center, DARK_STYLE.1).is_some_and(|x| (x - held.0).abs() <= 3)
    });
    compositor.release();
    let mut between = false;
    wait_until("the control back in its place", || {
        let x = dark_style_at(&center, DARK_STYLE.1);
        between |= x.is_some_and(|x| x > DARK_STYLE.0 + 5 && x < held.0 - 5);
        x.is_some_and(|x| (x - DARK_STYLE.0).abs() <= 3)
    });
    assert!(between, "it jumped back");
}

fn lit_across(center: &Center, y: i32) -> Option<(i32, i32)> {
    let image = center.screenshot();
    let lit: Vec<i32> = (500..940).filter(|&x| lit(image.pixel(x, y))).collect();
    Some((*lit.first()?, *lit.last()?))
}

#[test]
fn a_control_put_at_another_size_shrinks_to_it() {
    const DARK: (i32, i32) = NETWORK_TOGGLE;
    let center = Center::started(&[], false, None, SIZE, |builder| {
        builder
            .animated(0.25)
            .dark()
            .config(|c: &mut groups::ControlCenter| {
                c.layout = tiles("[('dark-style', 'medium'), ('do-not-disturb', 'small')]");
            })
    });
    center.open_menu();
    center.click_and_settle(EDIT);
    let icon = lit_across(&center, DARK.1).map(|(from, to)| to - from);
    assert!(
        icon.is_some_and(|icon| icon < 45),
        "Dark Style on: {icon:?}"
    );
    // Compact tiles light the full pill instead of only the round icon, once its color
    // has faded in: wider than that at first, and narrower as it goes.
    center.click(DARK);
    let mut widths = Vec::new();
    let deadline = std::time::Instant::now() + meridian_testing::PATIENCE;
    loop {
        if let Some(width) = lit_across(&center, DARK.1)
            .map(|(from, to)| to - from)
            .filter(|&width| width > 45)
        {
            widths.push(width);
        }
        if widths.len() > 5
            && widths[widths.len() - 5..]
                .iter()
                .all(|&width| width == widths[widths.len() - 1])
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for Dark Style small: {widths:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let small = widths[widths.len() - 1];
    let mut on_the_way: Vec<i32> = widths
        .iter()
        .copied()
        .filter(|&width| width > small)
        .collect();
    on_the_way.dedup();
    assert!(on_the_way.len() >= 2, "it was small at once: {widths:?}");
}

#[test]
fn a_control_dragged_over_the_sliders_leaves_the_others_where_they_are() {
    // Medium, by the left edge of the card, above sliders across it.
    const DARK: (i32, i32) = (668, 247);
    const OVER_DISPLAY: i32 = 309;
    const OVER_SOUND: i32 = 371;
    let center = Center::start_panel(|c| {
        c.layout = tiles(
            "[('network', 'medium'), ('media', 'large'), ('bluetooth', 'medium'), \
         ('dark-style', 'medium'), ('keep-awake', 'small'), ('power-mode', 'small'), \
         ('display', 'wide'), ('sound', 'wide')]",
        );
    });
    center.open_menu();
    center.click_and_settle(EDIT);
    let kept = layout(&center);
    let compositor = center.session.compositor();
    // Put after a slider, it would only go back up into the room it
    // left, the small ones beside it moved for nothing.
    compositor.hold_dragged(DARK, (DARK.0, OVER_DISPLAY));
    for x in (DARK.0..DARK.0 + 40).step_by(8) {
        compositor.move_pointer(x, OVER_SOUND);
        compositor.settle();
    }
    compositor.release();
    compositor.settle();
    assert_eq!(layout(&center), kept);
}

#[test]
fn the_badges_fade_in_as_the_controls_are_laid_out_and_out_after() {
    let center = Center::start_animated(0.25);
    center.open_menu();
    let under = center
        .screenshot()
        .pixel(DARK_STYLE_BADGE.0, DARK_STYLE_BADGE.1);
    let mut seen = Vec::new();
    let mut fades = |center: &Center| {
        center.click(EDIT);
        seen.clear();
        wait_until("the badge to settle", || {
            seen.push(
                center
                    .screenshot()
                    .pixel(DARK_STYLE_BADGE.0, DARK_STYLE_BADGE.1),
            );
            seen.len() > 3
                && seen[seen.len() - 3..]
                    .iter()
                    .all(|&pixel| pixel == seen[seen.len() - 1])
        });
        let last = seen[seen.len() - 1];
        seen.iter()
            .any(|&pixel| !close_to(pixel, under, 3) && !close_to(pixel, last, 3))
    };
    assert!(fades(&center), "the badge showed at once");
    assert!(fades(&center), "the badge went at once");
    assert!(close_to(seen[seen.len() - 1], under, 3), "the badge stayed");
}

#[test]
fn a_control_dragged_off_the_card_stays_at_its_edge() {
    // First on the card, at its left edge, and filling its columns.
    const FIRST: (i32, i32) = (668, 123);
    let center = Center::start_configured(|builder| {
        builder.dark().config(|c: &mut groups::ControlCenter| {
            c.layout = tiles("[('dark-style', 'medium'), ('do-not-disturb', 'small')]");
        })
    });
    center.open_menu();
    center.click_and_settle(EDIT);
    let compositor = center.session.compositor();
    let at_rest = dark_style_at(&center, FIRST.1).expect("Dark Style on");
    compositor.hold_dragged(FIRST, (FIRST.0 - 300, FIRST.1));
    let held = dark_style_at(&center, FIRST.1);
    compositor.release();
    assert_eq!(held, Some(at_rest));
}

#[test]
fn reset_asks_once_more_then_puts_the_default_layout_back() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(EDIT);
    center.click(DARK_STYLE_BADGE);
    wait_until("Dark Style off", || !layout(&center).contains("dark-style"));
    let taken_off = layout(&center);
    center.click(RESET);
    center.session.compositor().settle();
    assert_eq!(layout(&center), taken_off, "reset without asking");
    center.click(RESET);
    wait_until("the default layout", || layout(&center) == DEFAULT);
    assert!(
        !DEFAULT.contains("microphone"),
        "the microphone on the card"
    );
}

#[test]
fn reset_disarms_after_a_while_or_on_a_click_elsewhere() {
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(EDIT);
    center.click(DARK_STYLE_BADGE);
    wait_until("Dark Style off", || !layout(&center).contains("dark-style"));
    let taken_off = layout(&center);
    let compositor = center.session.compositor();
    // Each time armed again by the first click, and disarmed before the
    // second.
    center.click(RESET);
    compositor.settle();
    // Nothing there, in the top row.
    center.click((690, 70));
    compositor.settle();
    center.click(RESET);
    compositor.settle();
    thread::sleep(Duration::from_millis(3500));
    center.click(RESET);
    compositor.settle();
    assert_eq!(layout(&center), taken_off);
    assert!(center.menu_shown(), "the card closed");
}

#[test]
fn add_controls_and_reset_split_from_the_seam_between_them() {
    let center = Center::start_animated(0.25);
    center.open_menu();
    // The left end of Add Controls, along the middle of the two, once the
    // card has grown to take that in.
    let left = |center: &Center| {
        let image = center.screenshot();
        let card = |x| close_to(image.pixel(x, RESET.1), MENU_COLOR, 8);
        card(600).then(|| (600..800).find(|&x| !card(x))).flatten()
    };
    center.click(EDIT);
    let mut seen = Vec::new();
    wait_until("Add Controls in its place", || {
        if let Some(x) = left(&center) {
            seen.push(x);
        }
        seen.len() > 3
            && seen[seen.len() - 3..]
                .iter()
                .all(|&x| x == seen[seen.len() - 1])
    });
    // From the seam, out to its place, through several on the way.
    let placed = seen[seen.len() - 1];
    let mut on_the_way: Vec<i32> = seen.iter().copied().filter(|&x| x > placed).collect();
    on_the_way.dedup();
    assert!(
        on_the_way.len() >= 3 && seen[0] > placed + 5,
        "it was in its place at once: {seen:?}"
    );
}

#[test]
fn a_symbol_the_icon_theme_draws_off_its_picture_is_adwaita_s() {
    // Drawn off its picture but for a group's transform, which GTK's
    // symbolic icons leave out, as Papirus draws Night Light.
    let center = Center::start_with_icons(&[(
        "night-light-symbolic",
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">
             <g transform="translate(-100,-100)">
               <rect style="fill:currentColor" x="102" y="102" width="12" height="12"/>
             </g>
           </svg>"#,
    )]);
    center.open_menu();
    let image = center.screenshot();
    // Within the round icon, what is not its fill.
    let fill = image.pixel(NIGHT_LIGHT.0 + 15, NIGHT_LIGHT.1);
    let drawn = (-8..8)
        .flat_map(|dx| (-8..8).map(move |dy| (dx, dy)))
        .filter(|&(dx, dy)| {
            !close_to(
                image.pixel(NIGHT_LIGHT.0 + dx, NIGHT_LIGHT.1 + dy),
                fill,
                24,
            )
        })
        .count();
    assert!(
        drawn > 10,
        "Night Light has no symbol: {drawn} pixels drawn"
    );
}

#[test]
fn the_media_keeps_its_size_with_nothing_playing() {
    let bottom = |missing: &[&str]| {
        let center = Center::start_without(missing);
        center.open_menu();
        center.card_bottom()
    };
    let across = ["org.bluez", "org.freedesktop.NetworkManager"];
    assert_eq!(
        bottom(&across),
        bottom(&[across[0], across[1], PLAYER_NAME]),
        "the card changed its height"
    );
}

#[test]
fn do_not_disturb_hides_banners() {
    let center = Center::start();
    center.open_menu();
    center.click(DO_NOT_DISTURB);
    wait_until("banners to be hidden", || {
        center
            .session
            .config()
            .get::<groups::Toggles>()
            .do_not_disturb
    });
}

#[test]
fn what_is_playing_shows_its_cover() {
    let center = Center::start();
    center.open_menu();
    wait_until("the cover", || center.shows(COVER, [255, 0, 0]));
}

#[test]
fn the_media_buttons_go_to_the_player() {
    let center = Center::start();
    center.open_menu();
    for (place, method) in [
        (PLAY_PAUSE, "PlayPause"),
        (NEXT, "Next"),
        (PREVIOUS, "Previous"),
    ] {
        center.click(place);
        wait_called(center.player(), method);
    }
}

#[test]
fn a_click_on_the_song_brings_its_player_up() {
    let center = Center::start();
    center.open_menu();
    center.click(SONG);
    wait_called(center.player(), "Raise");
    wait_until("the menu to close", || !center.menu_shown());
}

#[test]
fn the_volume_keys_step_the_volume() {
    let center = Center::start();
    center.key("XF86AudioRaiseVolume");
    center.wait_volume(0.55);
    center.key("XF86AudioLowerVolume");
    center.key("XF86AudioLowerVolume");
    center.wait_volume(0.45);
}

#[test]
fn the_volume_keys_go_by_the_step_set() {
    let center = Center::start_sound(|sound| sound.volume_step = 10);
    center.key("XF86AudioRaiseVolume");
    center.wait_volume(0.6);
}

#[test]
fn a_turn_of_the_wheel_over_the_volume_is_a_step() {
    let center = Center::start();
    center.open_menu();
    let compositor = center.session.compositor();
    compositor.move_pointer(SLIDER_LEFT.midpoint(SLIDER_RIGHT), VOLUME_Y);
    compositor.scroll(0.0, -1.0);
    center.wait_volume(0.55);
}

#[test]
fn a_held_volume_key_goes_on_turning_it_up() {
    let center = Center::start();
    center
        .daemon
        .properties(AUDIO_PATH)
        .set("Volume", 0.2.to_variant());
    let compositor = center.session.compositor();
    compositor.key("XF86AudioRaiseVolume", KeyAction::Press);
    thread::sleep(Duration::from_millis(1500));
    compositor.key("XF86AudioRaiseVolume", KeyAction::Release);
    wait_until("the volume to go on up", || center.volume() > 0.35);
}

#[test]
fn the_volume_keys_go_louder_than_normal_once_allowed() {
    let center = Center::start_sound(|sound| sound.louder = true);
    center
        .daemon
        .properties(AUDIO_PATH)
        .set("Volume", 1.0.to_variant());
    center.key("XF86AudioRaiseVolume");
    center.wait_volume(1.05);
}

#[test]
fn the_volume_keys_go_no_louder_than_normal_until_allowed() {
    let center = Center::start();
    center
        .daemon
        .properties(AUDIO_PATH)
        .set("Volume", 0.98.to_variant());
    center.key("XF86AudioRaiseVolume");
    center.wait_volume(1.0);
    center.key("XF86AudioRaiseVolume");
    thread::sleep(Duration::from_millis(300));
    center.wait_volume(1.0);
}

#[test]
fn the_mute_keys_mute_the_sound_and_the_microphone() {
    let center = Center::start();
    center.key("XF86AudioMute");
    wait_until("the sound muted", || {
        center.audio("Muted").get() == Some(true)
    });
    center.key("XF86AudioMicMute");
    wait_until("the microphone muted", || {
        center.audio("InputMuted").get() == Some(true)
    });
}

#[test]
fn a_volume_key_shows_the_level() {
    let center = Center::start();
    assert!(!center.shows(OSD, MENU_COLOR));
    center.key("XF86AudioLowerVolume");
    wait_until("the level to show", || center.shows(OSD, MENU_COLOR));
    wait_until("the level to go", || !center.shows(OSD, MENU_COLOR));
}

#[test]
fn the_on_screen_level_fills_red_while_louder_than_normal() {
    let center = Center::start_sound(|sound| sound.louder = true);
    let start = (OSD.0 - 150, LEVEL_Y);
    center.key("XF86AudioRaiseVolume");
    wait_until("the level filled in the accent", || {
        close_to(center.screenshot().pixel(start.0, start.1), OSD_FILLED, 6)
    });
    center
        .daemon
        .properties(AUDIO_PATH)
        .set("Volume", 1.35.to_variant());
    center.key("XF86AudioRaiseVolume");
    center.wait_volume(1.4);
    wait_until("the level filled red", || {
        close_to(
            center.screenshot().pixel(start.0, start.1),
            OSD_LOUDER_FILLED,
            6,
        )
    });
}

#[test]
fn a_finger_slides_the_on_screen_level_by_as_far_as_it_goes() {
    let center = Center::start();
    let compositor = center.session.compositor();
    compositor.fake(meridian_testing::Fake::Touchscreen(true));
    center.key("XF86AudioLowerVolume");
    center.wait_volume(0.45);
    wait_until("the level to show", || center.shows(OSD, MENU_COLOR));
    compositor.settle();
    // Down a fifth of the way in, and on by a fifth of its 200 across.
    let from = (OSD.0 - 160, LEVEL_Y);
    compositor.touch_drag(&[(from, (from.0 + 40, from.1))], true);
    center.wait_volume(0.65);
    thread::sleep(Duration::from_millis(2500));
    assert!(center.shows(OSD, MENU_COLOR), "the level went while held");
    compositor.touch(TouchAction::Up { finger: 0 });
    wait_until("the level to go", || !center.shows(OSD, MENU_COLOR));
    assert!((center.volume() - 0.65).abs() < 0.02, "{}", center.volume());
}

#[test]
fn a_finger_releasing_the_on_screen_level_keeps_what_it_set() {
    let center = Center::start();
    let compositor = center.session.compositor();
    compositor.fake(Fake::Touchscreen(true));
    center.key("XF86AudioLowerVolume");
    center.wait_volume(0.45);
    wait_until("the level to show", || center.shows(OSD, MENU_COLOR));
    compositor.settle();
    center.hold_volume.store(true, Ordering::Release);
    let from = (OSD.0 - 160, LEVEL_Y);
    compositor.touch(TouchAction::Down {
        finger: 0,
        x: f64::from(from.0),
        y: f64::from(from.1),
    });
    for step in 1..=20 {
        compositor.touch(TouchAction::Move {
            finger: 0,
            x: f64::from(from.0 + step * 4),
            y: f64::from(from.1),
        });
    }
    compositor.touch(TouchAction::Up { finger: 0 });
    wait_set_volume(&center.daemon, "SetVolume after OSD touch drag", 0.85, 0.03);
    compositor.settle();
    let end = level_end(&center).expect("a level");
    assert!(
        end >= OSD.0 - 20,
        "on-screen level jumped back on release: end={end}, osd_x={}",
        OSD.0
    );
    center.key("XF86AudioRaiseVolume");
    wait_set_volume(
        &center.daemon,
        "SetVolume steps from released OSD level",
        0.90,
        0.03,
    );
}

fn level_end(center: &Center) -> Option<i32> {
    let image = center.screenshot();
    (OSD.0 - 200..OSD.0 + 32)
        .rev()
        .find(|&x| close_to(image.pixel(x, LEVEL_Y), OSD_FILLED, 8))
}

#[test]
fn the_level_glides_to_what_a_key_sets_while_it_shows() {
    let center = Center::started(&[], false, None, SIZE, |builder| {
        builder
            .animated(0.25)
            .config(|sound: &mut groups::Sound| sound.volume_step = 10)
    });
    center.key("XF86AudioRaiseVolume");
    center.wait_volume(0.6);
    center.session.compositor().settle();
    let from = level_end(&center).expect("a level");
    center.key("XF86AudioRaiseVolume");
    let mut ends = Vec::new();
    wait_until("the level further along", || {
        ends.extend(level_end(&center));
        ends.len() > 12 || ends.last().is_some_and(|&end| end >= from + 12)
    });
    center.session.compositor().settle();
    let to = level_end(&center).expect("a level");
    assert!(to >= from + 12, "{from} to {to}");
    assert!(
        ends.iter().any(|&end| end > from + 2 && end < to - 2),
        "{ends:?} from {from} to {to}"
    );
}

#[test]
fn the_level_fades_in_on_its_glass() {
    let center = Center::start_configured(|builder| (builder.animated(1.0).glass()).dark());
    for _ in 0..2 {
        center.key("XF86AudioLowerVolume");
        wait_until("the level on its glass", || {
            center.screenshot().pixel(OSD.0, OSD.1)[0] < 0x70
        });
        wait_until("the level to go", || {
            center.screenshot().pixel(OSD.0, OSD.1)[0] > 0xc0
        });
    }
}

#[test]
fn with_the_card_open_a_volume_key_moves_its_slider_and_shows_no_level() {
    let center = Center::start();
    center.open_menu();
    center.key("XF86AudioRaiseVolume");
    center.wait_volume(0.55);
    thread::sleep(Duration::from_millis(300));
    let layers = center.session.compositor().layers();
    assert!(
        !layers.iter().any(|layer| layer.namespace == "osd"),
        "the level shows over the card"
    );
}

#[test]
fn the_media_keys_go_to_the_player() {
    let center = Center::start();
    for (key, method) in [
        ("XF86AudioPlay", "PlayPause"),
        ("XF86AudioNext", "Next"),
        ("XF86AudioPrev", "Previous"),
    ] {
        center.key(key);
        wait_called(center.player(), method);
    }
}

#[test]
fn the_screenshot_button_opens_the_screenshot_tool() {
    // With the card fading out, as it does.
    let center = Center::start_animated(1.0);
    // The empty desktop, which the tool shows darkened.
    let desktop = center.screenshot().pixel(480, 400);
    center.open_menu();
    center.click(SCREENSHOT);
    wait_until("the tool over the display", || {
        let [red, ..] = center.screenshot().pixel(480, 400);
        u32::from(red) < u32::from(desktop[0]) * 3 / 4
    });
    // Frozen once the card was gone, not while it faded.
    let frozen = center.screenshot();
    let (beside, under) = (frozen.pixel(480, 400), frozen.pixel(700, 320));
    assert!(
        beside.iter().zip(under).all(|(&a, b)| a.abs_diff(b) <= 2),
        "{under:02x?} where the card was, {beside:02x?} beside it"
    );
    center.key("Escape");
    wait_until("the tool to close", || {
        center.screenshot().pixel(480, 400) == desktop
    });
}

#[test]
fn the_brightness_slider_sets_it() {
    let center = Center::start();
    center.open_menu();
    center.click((
        BRIGHTNESS_LEFT + (BRIGHTNESS_RIGHT - BRIGHTNESS_LEFT) / 4,
        BRIGHTNESS_Y,
    ));
    let set = wait_called(&center.daemon, "SetBrightness");
    let (level,) = set.parameters.get::<(f64,)>().expect("a level");
    assert!((level - 0.25).abs() < 0.06, "the brightness set to {level}");
}

#[test]
fn a_turn_of_the_wheel_over_the_brightness_is_a_step() {
    let center = Center::start();
    center.open_menu();
    let compositor = center.session.compositor();
    compositor.move_pointer(BRIGHTNESS_LEFT.midpoint(BRIGHTNESS_RIGHT), BRIGHTNESS_Y);
    compositor.scroll(0.0, 1.0);
    let stepped = wait_called(&center.daemon, "StepBrightness");
    assert_eq!(stepped.parameters.get::<(f64,)>(), Some((-0.05,)));
}

#[test]
fn each_display_has_a_slider_while_they_are_not_the_same() {
    // Each display's level, one under another.
    const SECOND_DISPLAY_Y: i32 = 370;
    let center = Center::start();
    center.daemon.properties(BRIGHTNESS_PATH).set(
        "Displays",
        vec![("eDP-1", 0.5, false), ("DP-1", 0.8, true)].to_variant(),
    );
    center.open_menu();
    center.click((
        BRIGHTNESS_LEFT + (BRIGHTNESS_RIGHT - BRIGHTNESS_LEFT) / 4,
        SECOND_DISPLAY_Y,
    ));
    let set = wait_called(&center.daemon, "SetDisplayBrightness");
    let (display, level) = set.parameters.get::<(String, f64)>().expect("a display");
    assert_eq!(display, "DP-1");
    assert!((level - 0.25).abs() < 0.06, "the brightness set to {level}");
    assert!(center.daemon.calls_to("SetBrightness").is_empty());
}

#[test]
fn displays_at_the_same_brightness_share_a_slider() {
    let center = Center::start_configured(|builder| {
        builder.config::<groups::Displays>(|displays| displays.same_brightness = true)
    });
    center.daemon.properties(BRIGHTNESS_PATH).set(
        "Displays",
        vec![("eDP-1", 0.5, false), ("DP-1", 0.8, true)].to_variant(),
    );
    center.open_menu();
    center.click((
        BRIGHTNESS_LEFT + (BRIGHTNESS_RIGHT - BRIGHTNESS_LEFT) / 4,
        BRIGHTNESS_Y,
    ));
    wait_called(&center.daemon, "SetBrightness");
    assert!(center.daemon.calls_to("SetDisplayBrightness").is_empty());
}

#[test]
fn a_brightness_set_elsewhere_shows_on_the_osd() {
    let center = Center::start();
    assert!(!center.shows(OSD, MENU_COLOR));
    center
        .session
        .session_bus()
        .connect()
        .call_sync(
            Some("org.meridian.Shell"),
            "/org/meridian/Shell",
            "org.gtk.Actions",
            "Activate",
            Some(
                &(
                    "brightness-osd",
                    vec![0.3.to_variant()],
                    std::collections::HashMap::<String, Variant>::new(),
                )
                    .to_variant(),
            ),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("the action run");
    wait_until("the level to show", || center.shows(OSD, MENU_COLOR));
}

#[test]
fn the_brightness_keys_step_it() {
    let center = Center::start();
    let brightness = || {
        center
            .daemon
            .properties(BRIGHTNESS_PATH)
            .get("Brightness")
            .and_then(|level| level.get::<f64>())
            .expect("a brightness")
    };
    center.key("XF86MonBrightnessUp");
    wait_until("the brightness up a step", || {
        (brightness() - 0.55).abs() < 1e-6
    });
    center.key("XF86MonBrightnessDown");
    wait_until("the brightness down a step", || {
        (brightness() - 0.5).abs() < 1e-6
    });
}

// A banner under the bar, and the notification listed in the Control
// Center.
const BANNER: (i32, i32) = (850, 140);
const BANNER_CLICK: (i32, i32) = (850, 120);
const BANNER_REPLY: (i32, i32) = (663, 141);
const CLEAR_ALL: (i32, i32) = (892, 358);
const LISTED_DISMISS: (i32, i32) = (908, 412);
const DISMISSED: &str = "Closed 2";

impl Center {
    fn banner_shown(&self) -> bool {
        self.shows(BANNER, MENU_COLOR)
    }
}

#[test]
fn a_banner_shows_it_for_a_while() {
    let center = Center::start();
    let _notifier = Notifier::send(&center.session, false);
    wait_until("a banner", || center.banner_shown());
    wait_until("the banner to go", || !center.banner_shown());
}

#[test]
fn the_oldest_goes_once_a_hundred_newer_are_listed() {
    let center = Center::start();
    let oldest = Notifier::send(&center.session, false);
    let connection = gio::DBusConnection::for_address_sync(
        center.session.session_bus().address(),
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None,
        gio::Cancellable::NONE,
    )
    .expect("a connection to the session bus");
    let hints: HashMap<&str, Variant> = HashMap::new();
    for count in 0..100 {
        connection
            .call_sync(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                "org.freedesktop.Notifications",
                "Notify",
                Some(
                    &(
                        "Chat",
                        0u32,
                        "",
                        format!("Message {count}"),
                        "",
                        Vec::<String>::new(),
                        &hints,
                        -1i32,
                    )
                        .to_variant(),
                ),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect("a notification sent");
    }
    oldest.wait_heard("Closed 1");
}

#[test]
fn a_critical_one_stays() {
    let center = Center::start();
    let _notifier = Notifier::send(&center.session, true);
    wait_until("a banner", || center.banner_shown());
    thread::sleep(Duration::from_secs(7));
    assert!(center.banner_shown(), "the banner went");
}

#[test]
fn a_banner_stays_while_the_pointer_is_over_it() {
    let center = Center::start();
    let _notifier = Notifier::send(&center.session, false);
    wait_until("a banner", || center.banner_shown());
    let compositor = center.session.compositor();
    compositor.move_pointer(BANNER.0, BANNER.1);
    thread::sleep(Duration::from_secs(7));
    assert!(center.banner_shown(), "the banner went under the pointer");
    compositor.move_pointer(BANNER.0, 500);
    wait_until("the banner to go", || !center.banner_shown());
}

#[test]
fn a_banner_dragged_aside_goes_and_stays_listed() {
    let center = Center::start();
    let notifier = Notifier::send(&center.session, true);
    wait_until("a banner", || center.banner_shown());
    let compositor = center.session.compositor();
    // Not far enough: back where it was.
    compositor.drag((640, BANNER.1), (700, BANNER.1));
    compositor.settle();
    assert!(center.banner_shown(), "a short drag threw the banner away");
    compositor.drag((640, BANNER.1), (950, BANNER.1));
    wait_until("the banner to go", || !center.banner_shown());
    center.open_menu();
    center.click(LISTED_DISMISS);
    notifier.wait_heard(DISMISSED);
}

#[test]
fn a_notification_dragged_aside_in_the_list_is_dismissed() {
    let center = Center::start_configured(quiet);
    let notifier = Notifier::send(&center.session, false);
    center.open_menu();
    let compositor = center.session.compositor();
    compositor.drag((600, LISTED_DISMISS.1), (950, LISTED_DISMISS.1));
    notifier.wait_heard(DISMISSED);
}

fn browser(session: &Session) -> std::path::PathBuf {
    let opened = session.directory().join("opened");
    let applications = session.directory().join("data/applications");
    fs::create_dir_all(&applications).expect("the folder of apps");
    fs::write(
        applications.join("org.example.Browser.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=Browser\n\
             Exec=sh -c \"echo $1 >> {}\" browser %u\nMimeType=x-scheme-handler/https;\n",
            opened.display()
        ),
    )
    .expect("the browser installed");
    fs::write(
        session.directory().join("config/mimeapps.list"),
        "[Default Applications]\nx-scheme-handler/https=org.example.Browser.desktop\n",
    )
    .expect("the browser made the default");
    opened
}

const LINK_BUTTON: (i32, i32) = (680, 140);
const LINK_IN_TEXT: (i32, i32) = (750, 107);

fn linked(center: &Center) -> (Notifier, std::path::PathBuf) {
    let opened = browser(&center.session);
    let notifier = Notifier::send_saying(
        &center.session,
        "Tester",
        "Read https://example.org/page",
        true,
    );
    wait_until("a banner", || center.banner_shown());
    center.session.compositor().settle();
    (notifier, opened)
}

#[track_caller]
fn wait_opened(opened: &std::path::Path, uri: &str) {
    wait_until(&format!("{uri} opened"), || {
        fs::read_to_string(opened).is_ok_and(|opened| opened.trim() == uri)
    });
}

#[test]
fn a_link_s_button_opens_it_and_the_banner_goes_leaving_it_listed() {
    let center = Center::start();
    let (notifier, opened) = linked(&center);
    center.click(LINK_BUTTON);
    wait_opened(&opened, "https://example.org/page");
    wait_until("the banner to go", || !center.banner_shown());
    center.open_menu();
    center.click(LISTED_DISMISS);
    notifier.wait_heard(DISMISSED);
}

#[test]
fn a_link_in_the_text_opens_rather_than_what_a_click_on_it_does() {
    let center = Center::start();
    let (notifier, opened) = linked(&center);
    center.click(LINK_IN_TEXT);
    wait_opened(&opened, "https://example.org/page");
    wait_until("the banner to go", || !center.banner_shown());
    assert!(
        notifier.heard.lock().expect("what it heard").is_empty(),
        "the click on the link did what a click on the notification does"
    );
}

#[test]
fn a_code_in_a_notification_is_copied_from_its_button() {
    let center = Center::start();
    let _notifier = Notifier::send_saying(
        &center.session,
        "Tester",
        "Your verification code is 482913",
        true,
    );
    wait_until("a banner", || center.banner_shown());
    center.click((668, 140));
    wait_until("the code copied", || {
        let mut paste = center.session.command("wl-paste");
        paste.arg("--no-newline");
        paste
            .output()
            .is_ok_and(|pasted| pasted.stdout == b"482913")
    });
    assert!(
        center.banner_shown(),
        "the banner went once the code was copied"
    );
}

#[test]
fn a_banner_is_answered_in_place() {
    let center = Center::start();
    let notifier = Notifier::send_offering(
        &center.session,
        "Tester",
        "Something happened",
        &["default", "Open", "inline-reply", "Reply"],
        false,
    );
    wait_until("a banner", || center.banner_shown());
    let compositor = center.session.compositor();
    center.click(BANNER_REPLY);
    // Kept while answered, past its while.
    thread::sleep(Duration::from_secs(6));
    assert!(center.banner_shown(), "the banner went while answered");
    let overhearer = Overhearer::start(&center.session, notifier.id);
    compositor.type_text("On my way");
    compositor.tap("Return");
    notifier.wait_heard("Replied On my way");
    notifier.wait_heard(DISMISSED);
    assert_eq!(overhearer.heard(), [] as [String; 0], "told to another");
    assert!(
        !notifier
            .heard
            .lock()
            .expect("what it heard")
            .iter()
            .any(|heard| heard.starts_with("Invoked")),
        "answering did what a click on it does"
    );
}

#[test]
fn a_banner_being_answered_stays_as_more_come() {
    let center = Center::start();
    let notifier = Notifier::send_offering(
        &center.session,
        "Tester",
        "Something happened",
        &["default", "Open", "inline-reply", "Reply"],
        true,
    );
    wait_until("a banner", || center.banner_shown());
    center.click(BANNER_REPLY);
    let _more: Vec<Notifier> = ["One", "Two", "Three"]
        .into_iter()
        .map(|app| Notifier::send_from(&center.session, app, true))
        .collect();
    let compositor = center.session.compositor();
    compositor.settle();
    compositor.type_text("Later");
    compositor.tap("Return");
    notifier.wait_heard("Replied Later");
}

fn wait_felt(center: &Center, felt: &mut Vec<String>, enough: impl Fn(&[String]) -> bool) {
    wait_until("the motor felt", || {
        felt.extend(center.session.compositor().felt());
        enough(felt)
    });
}

#[test]
fn a_notification_that_sounds_buzzes_and_a_critical_one_urgently() {
    let center = Center::start();
    center.session.compositor().fake(Fake::Motor(true));
    let mut felt = Vec::new();
    let _notifier = Notifier::send(&center.session, false);
    wait_felt(&center, &mut felt, |felt| !felt.is_empty());
    assert_eq!(felt, ["notification"]);
    felt.clear();
    let _critical = Notifier::send_from(&center.session, "Clock", true);
    wait_felt(&center, &mut felt, |felt| !felt.is_empty());
    assert_eq!(felt[0], "urgent");
}

#[test]
fn an_app_s_notifications_buzz_unless_set_not_to() {
    let center = Center::start_configured(|builder| {
        builder.config::<groups::Notifications>(|notifications| {
            notifications.apps_without_vibration = vec!["tester".to_owned()];
        })
    });
    center.session.compositor().fake(Fake::Motor(true));
    let mut felt = Vec::new();
    let _quiet = Notifier::send(&center.session, false);
    wait_until("a banner", || center.banner_shown());
    let _chat = Notifier::send_from(&center.session, "Chat", false);
    wait_felt(&center, &mut felt, |felt| !felt.is_empty());
    thread::sleep(Duration::from_millis(300));
    felt.extend(center.session.compositor().felt());
    assert_eq!(felt, ["notification"], "Chat's alone");
}

#[test]
fn a_ringing_call_buzzes_on_until_it_is_answered() {
    let center = Center::start();
    center.session.compositor().fake(Fake::Motor(true));
    let notifier = Notifier::send_ringing(&center.session);
    let mut felt = Vec::new();
    wait_felt(&center, &mut felt, |felt| felt.len() > 3);
    assert!(felt.iter().all(|feel| feel == "urgent"), "{felt:?}");
    // Answered, the calling app takes its notification away.
    center
        .session
        .session_bus()
        .connect()
        .call_sync(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "CloseNotification",
            Some(&(notifier.id,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("the notification closed");
    notifier.wait_heard("Closed 3");
    let _ = center.session.compositor().felt();
    thread::sleep(Duration::from_millis(3500));
    let after = center.session.compositor().felt();
    assert!(after.len() < 3, "buzzed on: {after:?}");
}

#[test]
fn a_critical_notification_acted_on_buzzes_no_more() {
    let center = Center::start();
    center.session.compositor().fake(Fake::Motor(true));
    let notifier = Notifier::send(&center.session, true);
    let mut felt = Vec::new();
    wait_felt(&center, &mut felt, |felt| !felt.is_empty());
    wait_until("a banner", || center.banner_shown());
    center.click(BANNER_CLICK);
    notifier.wait_heard("Invoked default");
    thread::sleep(Duration::from_millis(1600));
    felt.extend(center.session.compositor().felt());
    assert!(felt.len() < 3, "buzzed on: {felt:?}");
}

#[test]
fn a_click_on_the_banner_does_what_it_offers() {
    let center = Center::start();
    let notifier = Notifier::send(&center.session, false);
    let overhearer = Overhearer::start(&center.session, notifier.id);
    wait_until("a banner", || center.banner_shown());
    center.click(BANNER_CLICK);
    notifier.wait_heard("Invoked default");
    notifier.wait_heard(DISMISSED);
    assert_eq!(overhearer.heard(), [] as [String; 0], "told to another");
    let heard = notifier.heard.lock().expect("what it heard").clone();
    assert_eq!(
        heard
            .iter()
            .position(|line| line == "Token")
            .map(|at| at + 1),
        heard.iter().position(|line| line == "Invoked default"),
        "a token handed just before the action: {heard:?}"
    );
}

#[test]
fn a_click_on_a_banner_offering_nothing_brings_up_its_app() {
    let center = Center::start();
    let started = center.session.directory().join("notes.started");
    let applications = center.session.directory().join("data/applications");
    fs::create_dir_all(&applications).expect("the applications folder");
    fs::write(
        applications.join("org.example.Notes.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=Notes\nExec=sh -c \"echo >> {}\"\n",
            started.display()
        ),
    )
    .expect("the notes' app");
    // A button of its own, but nothing for a click on it.
    let notifier = Notifier::send_offering(
        &center.session,
        "Notes",
        "Something happened",
        &["reply", "Reply"],
        false,
    );
    wait_until("a banner", || center.banner_shown());
    center.click(BANNER_CLICK);
    wait_until("the app started", || started.exists());
    notifier.wait_heard(DISMISSED);
    let heard = notifier.heard.lock().expect("what it heard").clone();
    assert!(
        !heard.iter().any(|line| line.starts_with("Invoked")),
        "an action invoked: {heard:?}"
    );
}

#[test]
fn a_banner_fades_out_as_it_goes() {
    let center = Center::start_animated(0.25);
    let notifier = Notifier::send(&center.session, false);
    wait_until("a banner", || center.banner_shown());
    // Past its way in.
    thread::sleep(Duration::from_secs(1));
    let backdrop = center.screenshot().pixel(BANNER.0, 500);
    center.click(BANNER_CLICK);
    let far = |pixel: [u8; 3], from: [u8; 3]| {
        pixel
            .iter()
            .zip(from)
            .any(|(&channel, from)| channel.abs_diff(from) > 16)
    };
    let mut between = false;
    wait_until("the banner to go", || {
        let pixel = center.screenshot().pixel(BANNER.0, BANNER.1);
        between |= far(pixel, [0x29, 0x31, 0x31]) && far(pixel, backdrop);
        !far(pixel, backdrop)
    });
    assert!(between, "the banner went at once");
    notifier.wait_heard(DISMISSED);
}

#[test]
fn a_banner_comes_in_from_the_edge_of_the_display_and_goes_back_there() {
    let center = Center::start_animated(0.25);
    // Right of where a banner rests, drawn over by one fading in or out
    // there.
    let backdrop = center.screenshot().pixel(955, BANNER.1);
    let at_edge = || !close_to(center.screenshot().pixel(955, BANNER.1), backdrop, 16);
    let notifier = Notifier::send(&center.session, false);
    let mut coming = false;
    wait_until("a banner", || {
        coming |= at_edge();
        center.banner_shown() && !at_edge()
    });
    assert!(coming, "the banner came in where it rests");
    thread::sleep(Duration::from_secs(1));
    center
        .session
        .compositor()
        .click(BANNER_CLICK.0, BANNER_CLICK.1);
    let mut going = false;
    wait_until("the banner to go", || {
        going |= at_edge();
        !center.banner_shown() && !at_edge()
    });
    assert!(going, "the banner went where it rested");
    notifier.wait_heard(DISMISSED);
}

#[test]
fn banners_make_room_for_one_coming_bit_by_bit() {
    let center = Center::start_animated(0.25);
    let lowest = || {
        let image = center.screenshot();
        (BANNER.1..i32::try_from(image.height).expect("a height"))
            .rev()
            .find(|&y| close_to(image.pixel(BANNER.0, y), MENU_COLOR, 8))
    };
    let _first = Notifier::send(&center.session, false);
    let mut last = None;
    wait_until("a banner at rest", || {
        thread::sleep(Duration::from_millis(300));
        let now = lowest();
        now.is_some() && std::mem::replace(&mut last, now) == now
    });
    let one = last.expect("a banner");
    let _second = Notifier::send_from(&center.session, "Other", false);
    let mut between = false;
    wait_until("two banners", || {
        let now = lowest().expect("a banner");
        between |= now > one + 10 && now < one + 90;
        now > one + 100
    });
    assert!(between, "the first banner went down at once");
}

#[test]
fn an_action_button() {
    let center = Center::start();
    let notifier = Notifier::send(&center.session, false);
    wait_until("a banner", || center.banner_shown());
    center.click(BANNER_REPLY);
    notifier.wait_heard("Invoked reply");
}

#[test]
fn do_not_disturb_keeps_it_to_the_list() {
    let center = Center::start_configured(quiet);
    let notifier = Notifier::send(&center.session, false);
    center.session.compositor().settle();
    assert!(!center.banner_shown(), "a banner showed");
    center.open_menu();
    center.click(CLEAR_ALL);
    notifier.wait_heard(DISMISSED);
}

#[test]
fn clear_all_closes_the_card_up_to_the_end() {
    let session = Session::builder()
        .system_bus()
        .dark()
        .size(960, 1000)
        .config::<groups::ControlCenter>(|c| c.layout = tiles(LAID_OUT))
        .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Scheme)
        .animated(0.25)
        .start();
    let _shell = session.client(session.command(SHELL));
    let bus = session.session_bus();
    let connection = bus.connect();
    wait_until("the notifications served", || {
        bus.has_owner(&connection, "org.freedesktop.Notifications")
    });
    let notifier = Notifier::send(&session, false);
    let compositor = session.compositor();
    bar_shown(compositor);
    compositor.click(930, 16);
    let card_bottom = || {
        let image = compositor.screenshot();
        (0..1000)
            .rev()
            .find(|&y| close_to(image.pixel(760, y), MENU_COLOR, 8))
    };
    let mut last = None;
    wait_until("the card at rest", || {
        thread::sleep(Duration::from_millis(300));
        let now = card_bottom();
        now.is_some() && std::mem::replace(&mut last, now) == now
    });
    let listed = last.expect("a card");
    // Clear All, beside the heading over the list.
    compositor.click(892, 333);
    let mut seen = Vec::new();
    wait_until("the card closed up", || {
        let now = card_bottom().expect("a card");
        seen.push(now);
        listed - now > 100 && {
            thread::sleep(Duration::from_millis(300));
            card_bottom() == Some(now)
        }
    });
    // Collapses smoothly in one motion instead of stopping short of the
    // heading and dropping it after.
    let closed = seen[seen.len() - 1];
    assert!(
        seen.windows(2)
            .all(|pair| pair[0] != pair[1] || pair[0] == listed || pair[0] == closed),
        "the card stopped on its way up: {seen:?}"
    );
    notifier.wait_heard(DISMISSED);
}

#[test]
fn clear_all_dismisses_every_one() {
    let center = Center::start_configured(quiet);
    let notifiers: Vec<Notifier> = ["Tester", "Tester", "Other"]
        .into_iter()
        .map(|app| Notifier::send_from(&center.session, app, false))
        .collect();
    center.open_menu();
    center.click(CLEAR_ALL);
    for notifier in &notifiers {
        notifier.wait_heard(DISMISSED);
    }
}

#[test]
fn one_is_dismissed_from_the_list() {
    let center = Center::start();
    let notifier = Notifier::send(&center.session, true);
    wait_until("a banner", || center.banner_shown());
    center.open_menu();
    center.click(LISTED_DISMISS);
    notifier.wait_heard(DISMISSED);
}

#[test]
fn a_notification_s_dismiss_hovered_on_glass_lights_up_as_much_as_without() {
    let center = Center::start_configured(SessionBuilder::dark);
    let _notifier = Notifier::send(&center.session, true);
    wait_until("a banner", || center.banner_shown());
    center.open_menu();
    // Found by its color without glass.
    set_glass(&center, true);
    let compositor = center.session.compositor();
    let (x, y) = LISTED_DISMISS;
    compositor.move_pointer(x, y + 60);
    compositor.settle();
    let before = center.screenshot();
    compositor.move_pointer(x - 1, y);
    compositor.move_pointer(x, y);
    compositor.settle();
    let luminance = |[red, green, blue]: [u8; 3]| {
        (0.2126 * f64::from(red) + 0.7152 * f64::from(green) + 0.0722 * f64::from(blue)) / 255.0
    };
    let mut lit = Vec::new();
    wait_until("the dismiss button to light up", || {
        let after = center.screenshot();
        lit = (x - 14..=x + 14)
            .map(|x| luminance(after.pixel(x, y - 10)) - luminance(before.pixel(x, y - 10)))
            .filter(|&lighter| lighter > 0.015)
            .collect();
        lit.len() > 6
    });
    lit.sort_by(f64::total_cmp);
    let lighter = lit[lit.len() / 2];
    // Set into the glass, its lighter fill would light it up by 0.024; its
    // own lights it up by 0.035.
    assert!(
        lighter > 0.03,
        "the dismiss button lights up by only {lighter}"
    );
}

fn listed(count: usize, check: impl FnOnce(&Image, i32, i32)) {
    let session = Session::builder()
        .system_bus()
        .dark()
        .size(960, 1000)
        .config::<groups::ControlCenter>(|c| c.layout = tiles(LAID_OUT))
        .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Scheme)
        .start();
    let _shell = session.client(session.command(SHELL));
    let bus = session.session_bus();
    let connection = bus.connect();
    wait_until("the notifications served", || {
        bus.has_owner(&connection, "org.freedesktop.Notifications")
    });
    // From apps of their own, each listed whole.
    let _notifiers: Vec<Notifier> = (0..count)
        .map(|app| Notifier::send_from(&session, &format!("Tester {app}"), false))
        .collect();
    let compositor = session.compositor();
    // Wherever the banners went, the notifications are listed.
    bar_shown(compositor);
    compositor.click(930, 16);
    let x = 760;
    let card_bottom = || {
        let image = compositor.screenshot();
        (0..1000)
            .rev()
            .find(|&y| close_to(image.pixel(x, y), MENU_COLOR, 8))
    };
    wait_until("the card", || card_bottom().is_some());
    // Come to rest, with the card and its rows all the way in.
    let mut last = None;
    wait_until("the card at rest", || {
        compositor.settle();
        let now = card_bottom();
        std::mem::replace(&mut last, now) == now
    });
    let bottom = last.expect("a card");
    let image = compositor.screenshot();
    let list_bottom = (0..bottom)
        .rev()
        .find(|&y| !close_to(image.pixel(x, y), MENU_COLOR, 8))
        .expect("the notifications");
    check(&image, bottom, list_bottom);
}

#[test]
fn notifications_are_listed_again_once_the_shell_starts_again() {
    let session = Session::builder()
        .system_bus()
        .dark()
        .size(960, 1000)
        .config::<groups::ControlCenter>(|c| c.layout = tiles(LAID_OUT))
        .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Scheme)
        .start();
    let compositor = session.compositor();
    let bus = session.session_bus();
    let connection = bus.connect();
    let served = || bus.has_owner(&connection, "org.freedesktop.Notifications");
    let card_bottom = || {
        let image = compositor.screenshot();
        (0..1000)
            .rev()
            .find(|&y| close_to(image.pixel(760, y), MENU_COLOR, 8))
    };
    let open_card = || {
        bar_shown(compositor);
        compositor.click(930, 16);
        wait_until("the card", || card_bottom().is_some());
        compositor.settle();
        card_bottom().expect("a card")
    };
    let shell = session.client(session.command(SHELL));
    wait_until("the notifications served", served);
    let empty = open_card();
    drop(Notifier::send(&session, false));
    // Written down off the main loop, a moment after it came.
    let kept = session.directory().join("state/meridian/notifications");
    wait_until("the notification kept", || {
        fs::read(&kept).is_ok_and(|kept| kept.windows(5).any(|word| word == b"Hello"))
    });
    drop(shell);
    wait_until("the shell gone", || !served());
    let _shell = session.client(session.command(SHELL));
    wait_until("the notifications served again", served);
    let listed = open_card();
    assert!(
        listed > empty + 100,
        "the card ends at {listed}, as at {empty}"
    );
}

#[test]
fn the_card_ends_right_under_the_notifications() {
    // The card's padding, less its rim.
    listed(1, |_, bottom, list_bottom| {
        assert_eq!(bottom - list_bottom, 11);
    });
}

#[test]
fn a_notification_cut_off_by_the_list_s_end_keeps_its_corners() {
    listed(8, |image, _, list_bottom| {
        let middle = list_bottom - 14;
        // From inside the card, past its side.
        let left = (MENU.0..760)
            .find(|&x| !close_to(image.pixel(x, middle), MENU_COLOR, 8))
            .expect("the notification's side");
        // At its cut, faded nearly to the card: its side there is nearer
        // the card than the notification further in.
        let cut = list_bottom + 2;
        let corner = image.pixel(left, cut)[0];
        let inside = image.pixel(left + 6, cut)[0];
        assert!(
            corner.abs_diff(MENU_COLOR[0]) < corner.abs_diff(inside),
            "{corner} between the card's {} and {inside}",
            MENU_COLOR[0]
        );
    });
}

#[test]
fn the_banners_step_aside_for_the_control_center() {
    let center = Center::start();
    let _notifier = Notifier::send(&center.session, true);
    wait_until("a banner", || center.banner_shown());
    center.open_menu();
    // The media tile, where the banner would be over it.
    assert!(!center.banner_shown(), "the banner is over the menu");
    center.click((300, 300));
    wait_until("the banner to come back", || center.banner_shown());
}

impl Center {
    fn sounds_asked(&self) -> Vec<(String, String)> {
        self.daemon
            .calls()
            .into_iter()
            .filter(|call| call.method.starts_with("Play"))
            .map(|call| {
                let (name,) = call.parameters.get::<(String,)>().expect("a name");
                (call.method, name)
            })
            .collect()
    }

    #[track_caller]
    fn wait_sound(&self, method: &str, name: &str) {
        wait_until(&format!("{method} {name}"), || {
            self.sounds_asked()
                .iter()
                .any(|(asked, played)| asked == method && played == name)
        });
    }
}

/// Gives the shell a moment to have read the services, so that what a
/// test changes next is a change to it.
fn let_services_be_read() {
    thread::sleep(Duration::from_millis(500));
}

#[test]
fn a_notification_plays_the_message_sound() {
    let center = Center::start();
    let _notifier = Notifier::send(&center.session, false);
    center.wait_sound("Play", "message-new-instant");
}

#[test]
fn an_app_kept_quiet_shows_a_banner_without_a_sound() {
    let center = Center::start_configured(|builder| {
        builder.config::<groups::Notifications>(|notifications| {
            notifications.apps_without_sound = vec!["tester".to_owned()];
        })
    });
    let _notifier = Notifier::send(&center.session, false);
    wait_until("a banner", || center.banner_shown());
    thread::sleep(Duration::from_millis(500));
    assert_eq!(center.sounds_asked(), []);
}

#[test]
fn an_app_turned_off_shows_nothing() {
    let center = Center::start_configured(|builder| {
        builder.config::<groups::Notifications>(|notifications| {
            notifications.apps_off = vec!["tester".to_owned()];
        })
    });
    let _notifier = Notifier::send(&center.session, false);
    thread::sleep(Duration::from_millis(800));
    assert!(!center.banner_shown(), "a banner shown");
    assert_eq!(center.sounds_asked(), []);
}

#[test]
fn a_volume_key_asks_for_its_sound_once_the_volume_is_set() {
    let center = Center::start();
    center.key("XF86AudioRaiseVolume");
    center.wait_sound("PlayIfQuiet", "audio-volume-change");
    let methods: Vec<String> = center
        .daemon
        .calls()
        .into_iter()
        .map(|call| call.method)
        .filter(|method| method == "SetVolume" || method == "PlayIfQuiet")
        .collect();
    assert_eq!(methods, ["SetVolume", "PlayIfQuiet"]);
}

#[test]
fn the_charger_is_heard_plugged_and_pulled() {
    let center = Center::start();
    let upower = center.battery.properties(UPOWER_PATH);
    let_services_be_read();
    upower.set("OnBattery", true.to_variant());
    center.wait_sound("Play", "power-unplug");
    upower.set("OnBattery", false.to_variant());
    center.wait_sound("Play", "power-plug");
}

#[test]
fn a_battery_running_low_is_told_of_and_saves_power_until_it_charges() {
    let center = Center::start();
    let battery = center.battery.properties(BATTERY_PATH);
    let profiles = center.profiles.properties(PROFILES_PATH);
    let mode = || {
        profiles
            .get("ActiveProfile")
            .and_then(|mode| mode.get::<String>())
            .unwrap_or_default()
    };
    let_services_be_read();
    battery.set("Percentage", 19.0.to_variant());
    center.wait_sound("Play", "battery-low");
    wait_until("Power Saver", || mode() == "power-saver");
    battery.set("Percentage", 4.0.to_variant());
    center.wait_sound("Play", "battery-caution");
    // Charging.
    battery.set("State", 1u32.to_variant());
    wait_until("the mode before", || mode() == "balanced");
}

#[test]
fn a_mode_picked_while_saving_power_is_kept_once_it_charges() {
    let center = Center::start();
    let battery = center.battery.properties(BATTERY_PATH);
    let profiles = center.profiles.properties(PROFILES_PATH);
    let mode = || {
        profiles
            .get("ActiveProfile")
            .and_then(|mode| mode.get::<String>())
            .unwrap_or_default()
    };
    let_services_be_read();
    battery.set("Percentage", 15.0.to_variant());
    wait_until("Power Saver", || mode() == "power-saver");
    profiles.set("ActiveProfile", "performance".to_variant());
    battery.set("State", 1u32.to_variant());
    let_services_be_read();
    assert_eq!(mode(), "performance");
}

fn bar_pixels(center: &Center, hue: fn([u8; 3]) -> bool) -> usize {
    let image = center.screenshot();
    (700..960)
        .flat_map(|x| (0..30).map(move |y| (x, y)))
        .filter(|&(x, y)| hue(image.pixel(x, y)))
        .count()
}

fn reddish([r, g, b]: [u8; 3]) -> bool {
    r > g.saturating_add(80) && r > b.saturating_add(60)
}

fn greenish([r, g, b]: [u8; 3]) -> bool {
    g > r.saturating_add(60) && g > b.saturating_add(20)
}

#[test]
fn the_battery_on_the_bar_is_red_nearly_empty_and_green_charging() {
    let center = Center::start();
    let battery = center.battery.properties(BATTERY_PATH);
    let_services_be_read();
    assert_eq!(bar_pixels(&center, reddish), 0);
    battery.set("Percentage", 4.0.to_variant());
    wait_until("a red battery", || bar_pixels(&center, reddish) > 4);
    battery.set("State", 1u32.to_variant());
    wait_until("a green battery", || bar_pixels(&center, greenish) > 4);
    assert_eq!(bar_pixels(&center, reddish), 0);
}

fn pill_text(center: &Center) -> usize {
    let image = center.screenshot();
    (652..740)
        .flat_map(|x| (60..80).map(move |y| (x, y)))
        .filter(|&(x, y)| image.pixel(x, y).iter().all(|&channel| channel > 0xC0))
        .count()
}

#[test]
fn the_card_tells_how_long_the_battery_has_left_while_it_is_known() {
    let center = Center::start();
    let battery = center.battery.properties(BATTERY_PATH);
    center
        .battery
        .properties(UPOWER_PATH)
        .set("OnBattery", true.to_variant());
    let_services_be_read();
    center.open_menu();
    let beside = center.screenshot().pixel(520, 300);
    let percentage = pill_text(&center);
    battery.set("TimeToEmpty", 9000i64.to_variant());
    wait_until("the time left", || pill_text(&center) > percentage + 20);
    assert_eq!(
        center.screenshot().pixel(520, 300),
        beside,
        "the card grew wider"
    );
    // Charging, it tells the time to full, and nothing while unknown.
    battery.set("State", 1u32.to_variant());
    wait_until("no time told", || pill_text(&center) < percentage + 20);
    center.session.compositor().settle();
    let charging = pill_text(&center);
    battery.set("TimeToFull", 1800i64.to_variant());
    wait_until("the time to full", || pill_text(&center) > charging + 20);
}

#[test]
fn a_battery_held_at_its_limit_while_plugged_in_tells_no_time_left() {
    let center = Center::start();
    let upower = center.battery.properties(UPOWER_PATH);
    upower.set("OnBattery", true.to_variant());
    let_services_be_read();
    center.open_menu();
    let percentage = pill_text(&center);
    center
        .battery
        .properties(BATTERY_PATH)
        .set("TimeToEmpty", 7_948_800i64.to_variant());
    wait_until("the time left", || pill_text(&center) > percentage + 20);
    upower.set("OnBattery", false.to_variant());
    wait_until("no time told", || pill_text(&center) < percentage + 20);
}

#[test]
fn the_network_is_heard_lost_and_found() {
    let center = Center::start();
    let manager = center.network().properties(NM);
    let_services_be_read();
    manager.set("State", 20u32.to_variant());
    center.wait_sound("Play", "network-connectivity-lost");
    manager.set("State", 70u32.to_variant());
    center.wait_sound("Play", "network-connectivity-established");
}

#[test]
fn a_network_growing_stronger_or_faster_is_not_read_again() {
    let center = Center::start();
    let network = center.network();
    wait_until("the network read", || {
        !network.calls_to("ListConnections").is_empty()
    });
    let_services_be_read();
    let read = network.calls_to("ListConnections").len();
    network.properties(HOME).set("Strength", 30u8.to_variant());
    network.properties(CAFE).set("Strength", 90u8.to_variant());
    network
        .properties_of(WIFI, "org.freedesktop.NetworkManager.Device.Wireless")
        .set("Bitrate", 866_700u32.to_variant());
    let_services_be_read();
    assert_eq!(
        network.calls_to("ListConnections").len(),
        read,
        "read again for a strength or a bitrate"
    );
    network.properties(WIFI).set("State", 50u32.to_variant());
    wait_until("the network read again", || {
        network.calls_to("ListConnections").len() > read
    });
}

#[test]
fn an_app_that_sent_one_is_listed_for_its_settings() {
    let center = Center::start();
    let _notifier = Notifier::send(&center.session, false);
    wait_until("the app listed", || !notifying(&center).is_empty());
    assert_eq!(
        notifying(&center),
        [groups::NotifyingApp {
            name: "tester".to_owned(),
            id: "tester.desktop".to_owned(),
        }],
        "not the entry of the app installed under its name"
    );
}

/// An app that names itself in its notifications but not its desktop
/// entry has the settings of the app installed under that name, so that
/// its notifications naming the entry and those not are one app's.
#[test]
fn an_app_naming_no_entry_has_the_settings_of_the_one_installed_by_its_name() {
    let center = Center::start();
    let _notifier = Notifier::send_from(&center.session, "Clock", false);
    wait_until("the app listed under its entry", || {
        let names: Vec<String> = (notifying(&center).into_iter())
            .map(|app| app.name)
            .collect();
        names == ["org-example-clock"]
    });
}

#[test]
fn the_lock_screen_is_told_how_many_wait_from_the_apps_it_may_show() {
    let center = Center::start_configured(|builder| {
        builder.config::<groups::Notifications>(|notifications| {
            notifications.apps_hidden_when_locked = vec!["private".to_owned()];
        })
    });
    let connection = center.session.session_bus().connect();
    let waiting = || -> Vec<(String, u32)> {
        let (apps,): (Vec<(String, String, u32)>,) = connection
            .call_sync(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                "org.meridian.Notifications",
                "LockScreen",
                None,
                Some(glib::VariantTy::new("(a(ssu))").expect("a type")),
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .expect("the lock screen told")
            .get()
            .expect("apps and counts");
        apps.into_iter()
            .map(|(app, _, count)| (app, count))
            .collect()
    };
    let _notifiers: Vec<Notifier> = ["Tester", "Private", "Tester"]
        .into_iter()
        .map(|app| Notifier::send_from(&center.session, app, false))
        .collect();
    assert_eq!(waiting(), [("Tester".to_owned(), 2)]);
    (center.session.config())
        .update(|notifications: &mut groups::Notifications| notifications.on_lock_screen = false)
        .expect("the notification settings written");
    wait_until("none for the lock screen", || waiting().is_empty());
}

#[test]
fn an_app_s_notifications_go_together_until_all_are_asked_for() {
    // Under the newest of three from Tester, below one from Other.
    const MORE: (i32, i32) = (757, 529);
    let session = Session::builder()
        .system_bus()
        .dark()
        .size(960, 1000)
        .config::<groups::ControlCenter>(|c| c.layout = tiles(LAID_OUT))
        .config::<groups::Panel>(|panel| panel.style = groups::EdgeStyle::Scheme)
        .start();
    let _shell = session.client(session.command(SHELL));
    let bus = session.session_bus();
    let connection = bus.connect();
    wait_until("the notifications served", || {
        bus.has_owner(&connection, "org.freedesktop.Notifications")
    });
    let _testers: Vec<Notifier> = (0..3).map(|_| Notifier::send(&session, false)).collect();
    let _other = Notifier::send_from(&session, "Other", false);
    let compositor = session.compositor();
    bar_shown(compositor);
    compositor.click(930, 16);
    let card_bottom = || {
        let image = compositor.screenshot();
        (0..1000)
            .rev()
            .find(|&y| close_to(image.pixel(760, y), MENU_COLOR, 8))
    };
    wait_until("the card", || card_bottom().is_some());
    compositor.settle();
    let grouped = card_bottom().expect("a card");
    compositor.click(MORE.0, MORE.1);
    wait_until("the rest of Tester's listed", || {
        card_bottom().is_some_and(|bottom| bottom > grouped + 20)
    });
}

#[test]
fn do_not_disturb_comes_on_for_the_quiet_hours_and_goes_as_they_end() {
    let now = jiff::ZonedDateTime::now();
    let minute =
        u32::try_from(i32::from(now.hour()) * 60 + i32::from(now.minute())).expect("a minute");
    let center = Center::start_configured(|builder| {
        builder.config::<groups::Notifications>(move |notifications| {
            notifications.do_not_disturb_scheduled = true;
            notifications.do_not_disturb_from = (minute + 1439) % 1440;
            notifications.do_not_disturb_until = (minute + 2) % 1440;
        })
    });
    let quiet = || {
        center
            .session
            .config()
            .get::<groups::Toggles>()
            .do_not_disturb
    };
    wait_until("Do Not Disturb on", quiet);
    // The quiet hours end as they start: they are no more.
    (center.session.config())
        .update::<groups::Notifications>(|notifications| {
            notifications.do_not_disturb_until = (minute + 1439) % 1440;
        })
        .expect("the hours changed");
    wait_until("Do Not Disturb off", || !quiet());
}

#[test]
fn the_dark_style_comes_on_for_its_hours_and_goes_as_they_end() {
    let now = jiff::ZonedDateTime::now();
    let minute =
        u32::try_from(i32::from(now.hour()) * 60 + i32::from(now.minute())).expect("a minute");
    let center = Center::start_configured(|builder| {
        builder.config(move |appearance: &mut groups::Appearance| {
            appearance.dark_style_scheduled = true;
            appearance.dark_style_from = (minute + 1439) % 1440;
            appearance.dark_style_until = (minute + 2) % 1440;
        })
    });
    wait_until("the dark style", || center.dark());
    (center.session.config())
        .update(|appearance: &mut groups::Appearance| {
            appearance.dark_style_until = (minute + 1439) % 1440;
        })
        .expect("the appearance written");
    wait_until("the light style", || !center.dark());
}

#[test]
fn a_notification_dismissed_from_the_list_slides_aside_and_closes_up() {
    // Across the listed card, from the menu at its left.
    const ROW: i32 = 402;
    const BACKDROP: [u8; 3] = [0xD0, 0xD0, 0xD0];
    let center = Center::start_animated(0.25);
    let notifier = Notifier::send(&center.session, true);
    wait_until("a banner", || center.banner_shown());
    center.open_menu();
    center.session.compositor().settle();
    let left_edge =
        |image: &Image| (MENU.0..700).find(|&x| !close_to(image.pixel(x, ROW), MENU_COLOR, 3));
    let listed = left_edge(&center.screenshot()).expect("the listed card");
    center.click(LISTED_DISMISS);
    let mut aside = false;
    wait_until("the menu to close up over the card", || {
        let image = center.screenshot();
        aside |= left_edge(&image).is_some_and(|edge| edge > listed + 4);
        close_to(image.pixel(760, ROW), BACKDROP, 3)
    });
    assert!(aside, "the card went without moving");
    notifier.wait_heard(DISMISSED);
}

#[test]
fn escape_closes_the_menu() {
    let center = Center::start();
    center.open_menu();
    center.key("Escape");
    wait_until("the menu to close", || !center.menu_shown());
}

fn dark_runs(image: &Image, x: i32) -> Vec<(i32, i32)> {
    let height = i32::try_from(image.height).expect("a height");
    let mut runs: Vec<(i32, i32)> = Vec::new();
    for y in 0..height {
        let pixel = image.pixel(x, y);
        if !close_to(pixel, MENU_COLOR, 12) && !close_to(pixel, OSD_FILLED, 12) {
            continue;
        }
        match runs.last_mut() {
            Some((_, bottom)) if *bottom == y - 1 => *bottom = y,
            _ => runs.push((y, y)),
        }
    }
    runs
}

#[test]
fn the_level_shows_clear_of_a_large_dock_that_keeps_no_room() {
    let center = Center::start_configured(|builder| {
        builder.config::<groups::Dock>(|dock| {
            dock.visibility = groups::DockVisibility::Dodge;
            dock.icon_size = 80;
        })
    });
    center.key("XF86AudioLowerVolume");
    // Down a column through the left of the pill and of the dock's plate.
    let x = 400;
    wait_until("the level over the dock", || {
        let runs: Vec<_> = dark_runs(&center.session.compositor().screenshot(), x)
            .into_iter()
            .filter(|(top, bottom)| bottom - top > 10)
            .collect();
        matches!(runs[..], [.., (_, pill), (plate, _)] if plate - pill > 8)
    });
}

#[test]
fn a_tile_lights_up_whole_under_the_pointer() {
    let center = Center::start();
    center.open_menu();
    // Left of its round icon, and right of its title.
    let (left, right) = ((584, 123), (741, 123));
    let resting = center.screenshot().pixel(left.0, left.1);
    center
        .session
        .compositor()
        .move_pointer(NETWORK_PAGE.0, NETWORK_PAGE.1);
    wait_until("the whole tile lit", || {
        let image = center.screenshot();
        let lit = image.pixel(left.0, left.1);
        lit != resting && close_to(lit, image.pixel(right.0, right.1), 2)
    });
}

fn symbols(center: &Center) -> Vec<u32> {
    let image = center.screenshot();
    let pixels = (840..956)
        .flat_map(|x| (4..28).map(move |y| (x, y)))
        .map(|(x, y)| image.pixel(x, y))
        .collect::<Vec<_>>();
    let mut counts = std::collections::HashMap::<[u8; 3], u32>::new();
    for pixel in &pixels {
        *counts.entry(*pixel).or_default() += 1;
    }
    let bar = counts
        .into_iter()
        .max_by_key(|&(_, count)| count)
        .map_or([0; 3], |(color, _)| color);
    pixels
        .iter()
        .map(|pixel| {
            pixel
                .iter()
                .zip(bar)
                .map(|(&channel, bar)| u32::from(channel.abs_diff(bar)))
                .sum()
        })
        .collect()
}

fn symbols_shown(center: &Center) -> u32 {
    symbols(center).iter().sum()
}

#[test]
fn a_symbol_put_in_the_place_of_another_fades_in_as_that_one_fades_out() {
    let center = Center::start_animated(0.25);
    let before = symbols(&center);
    center
        .daemon
        .properties(AUDIO_PATH)
        .set("Muted", true.to_variant());
    let seen = (0..40)
        .map(|_| {
            thread::sleep(Duration::from_millis(40));
            symbols(&center)
        })
        .collect::<Vec<_>>();
    let after = &seen[seen.len() - 1];
    // Pixels of the one symbol alone, in part there.
    let partly = |frame: &[u32], of: &[u32], not: &[u32]| {
        (0..frame.len())
            .filter(|&at| of[at] > 300 && not[at] < 30)
            .filter(|&at| frame[at] > 60 && frame[at] + 60 < of[at])
            .count()
    };
    assert!(
        seen.iter()
            .any(|frame| partly(frame, &before, after) > 2 && partly(frame, after, &before) > 2),
        "the one was gone before the other came: {:?}",
        seen.iter()
            .map(|frame| (partly(frame, &before, after), partly(frame, after, &before)))
            .collect::<Vec<_>>()
    );
}

#[test]
fn the_symbol_of_a_network_being_joined_pulses() {
    let center = Center::start_animated(1.0);
    let network = center.network();
    network
        .properties(NM)
        .set("PrimaryConnectionType", "".to_variant());
    network.properties(WIRED).set("State", 30u32.to_variant());
    network.properties(WIFI).set("State", 50u32.to_variant());
    let before = symbols_shown(&center);
    wait_until("the symbol of no network yet", || {
        symbols_shown(&center) != before
    });
    // It fades in over the one before it.
    thread::sleep(Duration::from_millis(500));
    let seen = (0..80)
        .map(|_| {
            thread::sleep(Duration::from_millis(40));
            symbols_shown(&center)
        })
        .collect::<Vec<_>>();
    let most = seen.iter().copied().max().unwrap_or(0);
    let least = seen.iter().copied().min().unwrap_or(0);
    let swing = most - least;
    let mut faint = false;
    let mut times = 0;
    for &shown in &seen {
        if !faint && shown < most - swing * 7 / 10 {
            (faint, times) = (true, times + 1);
        } else if faint && shown > most - swing * 2 / 10 {
            faint = false;
        }
    }
    assert!(
        swing > most / 30 && times >= 2,
        "faint {times} times: {seen:?}"
    );
}

const SONG_OSD: (i32, i32) = (520, 642);
const SONG_COVER: (i32, i32) = (400, 623);

impl Center {
    fn next_song(&self) {
        self.next_song_covered(false);
    }

    fn next_song_covered(&self, covered: bool) {
        let cover = covered.then(|| self.session.directory().join("cover.png"));
        self.next_song_cover(cover.as_deref());
    }

    fn next_song_cover(&self, cover: Option<&std::path::Path>) {
        let url =
            cover.map(|cover| glib::filename_to_uri(cover, None).expect("the cover's address"));
        self.next_song_cover_at(url.as_deref());
    }

    fn next_song_cover_at(&self, url: Option<&str>) {
        let mut metadata = HashMap::from([
            ("xesam:title", "Another Song".to_variant()),
            ("xesam:artist", vec!["Someone Else"].to_variant()),
        ]);
        if let Some(url) = url {
            metadata.insert("mpris:artUrl", url.to_variant());
        }
        self.player_properties()
            .set("Metadata", metadata.to_variant());
    }

    fn icon_cover(&self) -> std::path::PathBuf {
        let cover = self.session.directory().join("icon-cover.png");
        fs::copy(self.session.directory().join(PLAYER_ICON), &cover).expect("the icon copied");
        cover
    }

    fn player_properties(&self) -> &Properties {
        self.player()
            .properties_of(PLAYER_PATH, "org.mpris.MediaPlayer2.Player")
    }

    fn shows_no_song(&self) -> bool {
        let deadline = std::time::Instant::now() + Duration::from_millis(1200);
        while std::time::Instant::now() < deadline {
            if self.shows(SONG_OSD, MENU_COLOR) {
                return false;
            }
            thread::sleep(Duration::from_millis(100));
        }
        true
    }
}

#[test]
fn a_song_gone_on_to_shows_over_the_dock_and_goes() {
    let center = Center::start();
    assert!(center.shows_no_song(), "the first song seen shown");
    center.next_song();
    wait_until("the song to show", || center.shows(SONG_OSD, MENU_COLOR));
    wait_until("the song to go", || !center.shows(SONG_OSD, MENU_COLOR));
}

#[test]
fn a_cover_told_after_its_song_shows_with_it() {
    let center = Center::start();
    assert!(center.shows_no_song(), "the first song seen shown");
    center.next_song();
    wait_until("the song to show", || center.shows(SONG_OSD, MENU_COLOR));
    center.next_song_covered(true);
    wait_until("its cover", || center.shows(SONG_COVER, [255, 0, 0]));
}

#[test]
fn a_song_played_again_after_a_pause_shows() {
    let center = Center::start();
    assert!(center.shows_no_song(), "the first song seen shown");
    center
        .player_properties()
        .set("PlaybackStatus", "Paused".to_variant());
    assert!(center.shows_no_song(), "a song shown as it paused");
    center
        .player_properties()
        .set("PlaybackStatus", "Playing".to_variant());
    wait_until("the song to show", || center.shows(SONG_COVER, [255, 0, 0]));
}

#[test]
fn a_song_waits_a_moment_for_its_cover_and_no_longer() {
    let center = Center::start();
    assert!(center.shows_no_song(), "the first song seen shown");
    // Never fetched: a server that takes the connection and says nothing.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = silent.local_addr().expect("its port").port();
    let desktop = center.screenshot().pixel(SONG_OSD.0, SONG_OSD.1);
    center.next_song_cover_at(Some(&format!("https://127.0.0.1:{port}/slow-cover.png")));
    thread::sleep(Duration::from_millis(150));
    assert_eq!(
        center.screenshot().pixel(SONG_OSD.0, SONG_OSD.1),
        desktop,
        "shown before its cover was read"
    );
    wait_until("the song without its cover", || {
        center.shows(SONG_OSD, MENU_COLOR)
    });
    assert!(
        center.shows(SONG_COVER, MENU_COLOR),
        "the glyph for no cover shown while it is read"
    );
}

#[test]
fn a_song_whose_cover_cannot_be_read_shows_the_glyph_for_none() {
    let center = Center::start();
    assert!(center.shows_no_song(), "the first song seen shown");
    let cover = center.session.directory().join("no-such-cover.png");
    center.next_song_cover(Some(&cover));
    wait_until("the song", || center.shows(SONG_OSD, MENU_COLOR));
    assert!(
        !center.shows(SONG_COVER, MENU_COLOR),
        "nothing in the cover's place"
    );
}

#[test]
fn a_song_whose_cover_is_its_player_s_own_icon_shows_the_glyph_for_none() {
    let center = Center::start();
    assert!(center.shows_no_song(), "the first song seen shown");
    center.next_song_cover(Some(&center.icon_cover()));
    wait_until("the song with the glyph for no cover", || {
        center.shows(SONG_OSD, MENU_COLOR)
            && !center.shows(SONG_COVER, MENU_COLOR)
            && !center.shows(SONG_COVER, PLAYER_ICON_COLOR)
    });
    for _ in 0..10 {
        assert!(
            !center.shows(SONG_COVER, PLAYER_ICON_COLOR),
            "the player's icon shown as the cover"
        );
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn the_card_shows_the_glyph_for_no_cover_for_a_player_s_own_icon() {
    let center = Center::start();
    center.open_menu();
    wait_until("the cover", || center.shows(COVER, [255, 0, 0]));
    center.next_song_cover(Some(&center.icon_cover()));
    wait_until("the cover to go", || !center.shows(COVER, [255, 0, 0]));
    for _ in 0..10 {
        assert!(
            !center.shows(COVER, PLAYER_ICON_COLOR),
            "the player's icon shown as the cover"
        );
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn with_the_card_open_a_song_shows_only_there() {
    let center = Center::start();
    let_services_be_read();
    center.open_menu();
    center.next_song();
    assert!(center.shows_no_song(), "a song shown over the dock");
}

#[test]
fn a_song_shows_nothing_while_its_player_is_in_front() {
    let center = Center::start();
    let _player = Window::open(center.session.compositor(), "tester");
    center.session.compositor().wait_window("tester");
    let_services_be_read();
    center.next_song();
    assert!(center.shows_no_song(), "a song shown over its player");
}

#[test]
fn a_song_shows_nothing_over_a_window_filling_the_display() {
    let center = Center::start();
    let _film = Window::open(center.session.compositor(), "Film");
    let film = center.session.compositor().wait_window("Film").id;
    center.session.compositor().fullscreen(film, true);
    let_services_be_read();
    center.next_song();
    assert!(center.shows_no_song(), "a song shown over a full screen");
}

fn pill_bounds(center: &Center) -> Option<(i32, i32, i32, i32)> {
    let image = center.screenshot();
    let mut bounds: Option<(i32, i32, i32, i32)> = None;
    // Above the dock's plate, which is much the same color.
    for y in 420..555 {
        for x in 0..960 {
            if close_to(image.pixel(x, y), MENU_COLOR, 4) {
                let (left, top, right, bottom) = bounds.unwrap_or((x, y, x, y));
                bounds = Some((left.min(x), top.min(y), right.max(x), bottom.max(y)));
            }
        }
    }
    bounds
}

#[test]
fn a_level_shown_over_a_song_takes_its_own_size() {
    let center = Center::start();
    center.key("XF86AudioLowerVolume");
    wait_until("the level to show", || center.shows(OSD, MENU_COLOR));
    center.session.compositor().settle();
    let level = pill_bounds(&center);
    wait_until("the level to go", || !center.shows(OSD, MENU_COLOR));

    center.next_song();
    wait_until("the song to show", || center.shows(SONG_OSD, MENU_COLOR));
    center.key("XF86AudioLowerVolume");
    wait_until("the level as large as by itself", || {
        pill_bounds(&center) == level
    });
}

#[test]
fn the_notifications_move_down_for_add_controls_rather_than_jump() {
    let center = Center::started(&[], false, None, SIZE, |builder| {
        quiet(builder.animated(0.25))
    });
    let _notifier = Notifier::send(&center.session, false);
    center.open_menu();
    // The top of what is listed, down the side Clear All is on.
    let list_top = |center: &Center| {
        let image = center.screenshot();
        (340..760).find(|&y| !close_to(image.pixel(CLEAR_ALL.0, y), MENU_COLOR, 8))
    };
    let mut seen = vec![list_top(&center).expect("the list")];
    center.click(EDIT);
    wait_until("the list moved down", || {
        let top = list_top(&center).expect("the list");
        seen.push(top);
        top > seen[0] + 30 && seen[seen.len() - 2] == top
    });
    let last = seen[seen.len() - 1];
    assert!(
        seen.iter().any(|&top| top > seen[0] + 5 && top < last - 5),
        "it jumped: {seen:?}"
    );
}

#[test]
fn a_banner_casts_its_shadow_all_round() {
    for glass in [false, true] {
        let center = Center::start_configured(|builder| {
            (builder.light()).config(move |set: &mut groups::Glass| set.enabled = glass)
        });
        let _notifier = Notifier::send(&center.session, true);
        let compositor = center.session.compositor();
        let banners = || {
            compositor
                .layers()
                .into_iter()
                .find(|layer| layer.namespace == "notifications")
        };
        wait_until("a banner", || banners().is_some());
        compositor.settle();
        let layer = banners().unwrap();
        let image = center.screenshot();
        let light = |(x, y): (i32, i32)| -> u32 {
            image
                .pixel(x, y)
                .iter()
                .map(|&channel| u32::from(channel))
                .sum()
        };
        let (middle, across) = (layer.x + layer.width / 2, layer.y + layer.height / 2);
        let background = light((layer.x - 2, across));
        // Lighter than what is behind, glass or not; its shadow is darker.
        let card = |x: i32, y: i32| light((x, y)) > background + 8;
        let left = (layer.x..middle)
            .find(|&x| card(x, across))
            .expect("the card");
        // Down the card's padding, clear of what is on it.
        let down = left + 8;
        let top = (layer.y..across)
            .find(|&y| card(down, y))
            .expect("the card");
        let bottom = (across..layer.y + layer.height)
            .find(|&y| !card(down, y))
            .expect("past the card");
        for (side, place) in [
            ("left", (left - 8, across)),
            ("top", (down, top - 6)),
            ("bottom", (down, bottom + 12)),
        ] {
            assert!(
                light(place) + 5 < background,
                "glass {glass}: no shadow at the {side}, {} against {background}",
                light(place)
            );
        }
    }
}

#[test]
fn a_drag_beside_a_banner_leaves_it() {
    let center = Center::start();
    let notifier = Notifier::send(&center.session, true);
    wait_until("a banner", || center.banner_shown());
    let compositor = center.session.compositor();
    compositor.settle();
    let layer = compositor
        .layers()
        .into_iter()
        .find(|layer| layer.namespace == "notifications")
        .expect("the banners");
    let image = center.screenshot();
    let light = |(x, y): (i32, i32)| -> u32 {
        image
            .pixel(x, y)
            .iter()
            .map(|&channel| u32::from(channel))
            .sum()
    };
    let across = layer.y + layer.height / 2;
    let background = light((layer.x - 2, across));
    // Dark over the light background, darker than any shadow on it.
    let left = (layer.x..layer.x + layer.width / 2)
        .find(|&x| light((x, across)) < background / 2)
        .expect("the card");
    // In the room kept for its shadow.
    compositor.drag((left - 8, across), (left + 400, across));
    compositor.settle();
    compositor.click(BANNER_CLICK.0, BANNER_CLICK.1);
    notifier.wait_heard("Invoked default");
}

fn set_glass(center: &Center, on: bool) {
    (center.session.config())
        .update(|glass: &mut groups::Glass| glass.enabled = on)
        .expect("the glass settings written");
    thread::sleep(Duration::from_millis(700));
}

const BLUETOOTH_PLATE: (i32, i32) = (904, 123);
const BLUETOOTH_EDGE: (i32, i32) = (904, 97);

fn bluetooth_off(center: &Center) {
    center.click(BLUETOOTH_TOGGLE);
    wait_set(center.bluez(), "Powered", &false.to_variant());
    center
        .bluez()
        .properties(ADAPTER)
        .set("Powered", false.to_variant());
}

#[test]
fn a_tile_on_glass_is_tinted_while_on() {
    let center = Center::start();
    center.open_menu();
    set_glass(&center, true);
    let on = center
        .screenshot()
        .pixel(BLUETOOTH_PLATE.0, BLUETOOTH_PLATE.1);
    bluetooth_off(&center);
    wait_until("the tile plain", || {
        let off = center
            .screenshot()
            .pixel(BLUETOOTH_PLATE.0, BLUETOOTH_PLATE.1);
        on[2] > off[2] + 20
    });
}

#[test]
fn without_glass_a_tile_on_is_plain_and_its_round_icon_the_accent() {
    // In its round icon, clear of its symbol.
    const ROUND: (i32, i32) = (BLUETOOTH_TOGGLE.0 - 14, BLUETOOTH_TOGGLE.1);
    let center = Center::start();
    center.open_menu();
    let image = center.screenshot();
    let on = image.pixel(BLUETOOTH_PLATE.0, BLUETOOTH_PLATE.1);
    assert!(
        close_to(image.pixel(BLUETOOTH_EDGE.0, BLUETOOTH_EDGE.1), on, 3),
        "a rim on the tile"
    );
    assert!(center.lit(ROUND), "its round icon is not the accent");
    bluetooth_off(&center);
    wait_until("the round icon plain", || !center.lit(ROUND));
    // Off the tile, which it would light.
    let compositor = center.session.compositor();
    compositor.move_pointer(ROUND.0, ROUND.1 + 200);
    compositor.settle();
    let off = center
        .screenshot()
        .pixel(BLUETOOTH_PLATE.0, BLUETOOTH_PLATE.1);
    assert!(close_to(on, off, 3), "tinted while on: {on:?} and {off:?}");
}

#[test]
fn a_round_icon_lit_on_glass_lets_it_through_and_answers_the_pointer() {
    // In its round icon, clear of its symbol.
    const ROUND: (i32, i32) = (BLUETOOTH_TOGGLE.0 - 14, BLUETOOTH_TOGGLE.1);
    // The blue of the accent as it reads alone, in the session's teal.
    const ACCENT_BLUE: u8 = 0xE3;
    let center = Center::start();
    center.open_menu();
    set_glass(&center, true);
    let compositor = center.session.compositor();
    compositor.move_pointer(ROUND.0, ROUND.1 + 200);
    compositor.settle();
    let rest = center.screenshot().pixel(ROUND.0, ROUND.1);
    assert!(
        rest[2] < ACCENT_BLUE - 8 && rest[2] > ACCENT_BLUE - 80,
        "not the accent with glass under it: {rest:?}"
    );
    compositor.move_pointer(ROUND.0, ROUND.1);
    wait_until("the round icon to answer the pointer", || {
        compositor.settle();
        center.screenshot().pixel(ROUND.0, ROUND.1)[2] > rest[2] + 2
    });
}

#[test]
fn a_small_tile_fills_its_column_lit_whole_while_on() {
    let center = Center::start();
    center.open_menu();
    // Toward its end, past where a circle as tall would stop, and past it
    // in the gap between columns.
    assert!(center.lit((DARK_STYLE.0 - 36, DARK_STYLE.1)));
    assert!(!center.lit((DARK_STYLE.0 - 46, DARK_STYLE.1)));
}

#[test]
fn the_screenshot_goes_to_the_start_with_no_battery() {
    const AT_THE_START: (i32, i32) = (601, 70);
    let center = Center::start();
    center
        .battery
        .properties(BATTERY_PATH)
        .set("IsPresent", false.to_variant());
    let desktop = center.screenshot().pixel(480, 400);
    center.open_menu();
    center.click(AT_THE_START);
    wait_until("the tool over the display", || {
        let [red, ..] = center.screenshot().pixel(480, 400);
        u32::from(red) < u32::from(desktop[0]) * 3 / 4
    });
}

#[test]
fn the_player_and_the_sliders_take_their_sizes_by_a_corner_badge() {
    // At the far corner of the player, and of the volume's tile.
    const PLAYER_BADGE: (i32, i32) = (742, 262);
    const SOUND_BADGE: (i32, i32) = (921, 323);
    let center = Center::start();
    center.open_menu();
    center.click_and_settle(EDIT);
    center.click_and_settle(SOUND_BADGE);
    wait_until("the sound across the card", || {
        layout(&center).contains("('sound', 'wide')")
    });
    center.click_and_settle(PLAYER_BADGE);
    wait_until("the player across the card", || {
        layout(&center).contains("('media', 'wide')")
    });
    set_layout(&center, "[('media', 'medium')]");
    center.session.compositor().settle();
    // One row tall, its cover round, with only the button that plays.
    assert!(center.shows((610, 123), [255, 0, 0]), "the cover");
    assert!(
        !center.shows((593, 101), [255, 0, 0]),
        "the cover is not round"
    );
}

#[test]
fn a_narrow_display_has_the_card_across_it() {
    let center = Center::start_sized(400, 760);
    center.click((370, 16));
    wait_until("the card", || center.shows((22, MENU.1), MENU_COLOR));
    center.session.compositor().settle();
    let edges = center.card_edges();
    assert!(edges.0 >= 12 && edges.1 < 388, "{edges:?}");
}

fn plate_shown(image: &Image, height: i32) -> bool {
    let y = height - 40;
    !close_to(image.pixel(470, y), image.pixel(20, y), 3)
}

#[test]
fn the_dock_gives_way_only_while_the_card_reaches_it() {
    const HEIGHT: i32 = 800;
    let center = Center::started(&[], false, None, (960, HEIGHT), quiet);
    let plate = |shown: bool, what: &str| {
        wait_until(what, || {
            center.session.compositor().settle();
            plate_shown(&center.screenshot(), HEIGHT) == shown
        });
    };
    plate(true, "the dock out");
    center.open_menu();
    center.session.compositor().settle();
    assert!(
        plate_shown(&center.screenshot(), HEIGHT),
        "the dock went from a card above it"
    );
    let _sent: Vec<Notifier> = ["A", "B", "C", "D", "E", "F"]
        .iter()
        .map(|app| Notifier::send_from(&center.session, app, false))
        .collect();
    plate(false, "the dock gone from under the card");
    center.click((100, 300));
    plate(true, "the dock back with the card closed");
}

#[test]
fn a_press_where_the_dock_was_reaches_the_card() {
    const HEIGHT: i32 = 800;
    let center = Center::started(&[], false, None, (960, HEIGHT), quiet);
    let sent: Vec<Notifier> = ["A", "B", "C", "D", "E", "F"]
        .iter()
        .map(|app| Notifier::send_from(&center.session, app, false))
        .collect();
    center.open_menu();
    wait_until("the dock gone from under the card", || {
        center.session.compositor().settle();
        !plate_shown(&center.screenshot(), HEIGHT)
    });
    // In the list, on the plate's way.
    center.click((600, HEIGHT - 60));
    wait_until("a row told of the press", || {
        sent.iter()
            .any(|notifier| !notifier.heard.lock().expect("what it heard").is_empty())
    });
}

#[test]
fn the_notifications_scroll_at_the_foot_of_the_display() {
    let center = Center::started(&[], false, None, (960, 600), quiet);
    let _sent: Vec<Notifier> = ["A", "B", "C", "D", "E", "F"]
        .iter()
        .map(|app| Notifier::send_from(&center.session, app, false))
        .collect();
    // Under the card's foot, the room left at the display's, where its
    // shadow falls.
    let under = (900, 592);
    let desktop = center.screenshot().pixel(under.0, under.1);
    center.open_menu();
    assert!(center.shows((900, 575), MENU_COLOR), "the card short of it");
    assert!(
        close_to(center.screenshot().pixel(under.0, under.1), desktop, 32),
        "the card past the foot of the display"
    );
}

fn two_pages() -> Center {
    Center::start_panel_dark(|c| {
        c.visible_rows = 2;
        c.layout = tiles(
            "[('dark-style', 'medium'), ('keep-awake', 'medium'), \
                 ('do-not-disturb', 'medium'), ('performance-overlay', 'medium'), \
                 ('rotation-lock', 'medium')]",
        );
    })
}
const FIRST_ON_PAGE: (i32, i32) = (707, 123);

fn rotation_locked(center: &Center) -> bool {
    center.toggles().rotation_locked
}

#[test]
fn tiles_past_the_rows_go_on_to_the_next_page_the_wheel_turns_to() {
    let center = two_pages();
    center.open_menu();
    let compositor = center.session.compositor();
    center.click(FIRST_ON_PAGE);
    wait_until("the first page's first tile pressed", || !center.dark());
    assert!(!rotation_locked(&center));
    compositor.move_pointer(FIRST_ON_PAGE.0, FIRST_ON_PAGE.1);
    compositor.scroll(0.0, 15.0);
    compositor.settle();
    center.click(FIRST_ON_PAGE);
    wait_until("the second page's first tile pressed", || {
        rotation_locked(&center)
    });
}

#[test]
fn a_finger_swiping_over_a_tile_turns_the_page_rather_than_press_it() {
    let center = two_pages();
    let compositor = center.session.compositor();
    compositor.fake(meridian_testing::Fake::Touchscreen(true));
    center.open_menu();
    compositor.touch_drag(&[((880, 123), (580, 123))], false);
    compositor.settle();
    assert!(!rotation_locked(&center), "the swipe pressed a tile");
    assert!(center.dark(), "the swipe pressed a tile");
    compositor.tap_touch(FIRST_ON_PAGE.0, FIRST_ON_PAGE.1);
    wait_until("the second page's first tile pressed", || {
        rotation_locked(&center)
    });
}

#[test]
fn the_card_opens_on_the_first_page_again() {
    let center = two_pages();
    center.open_menu();
    let compositor = center.session.compositor();
    compositor.move_pointer(FIRST_ON_PAGE.0, FIRST_ON_PAGE.1);
    compositor.scroll(0.0, 15.0);
    compositor.settle();
    center.key("Escape");
    wait_until("the menu to close", || !center.menu_shown());
    center.open_menu();
    center.click(FIRST_ON_PAGE);
    wait_until("the first page's first tile pressed", || !center.dark());
}

#[test]
fn a_tile_held_at_the_side_of_the_card_turns_the_page_and_keeps_within_the_last() {
    // Where the pointer is, at the card's right, and where the round icon of
    // the tile is as far right as it goes on the last page.
    const SIDE: (i32, i32) = (940, 123);
    const AT_THE_END: i32 = 789;
    let center = two_pages();
    center.open_menu();
    center.click_and_settle(EDIT);
    let compositor = center.session.compositor();
    compositor.hold_dragged(FIRST_ON_PAGE, SIDE);
    // Its own place on the second page is left empty under it.
    wait_until("the page turned", || {
        center.shows((NETWORK_PAGE.0, FIRST_ON_PAGE.1), MENU_COLOR)
    });
    wait_until("the tile back within the card", || {
        dark_style_at(&center, FIRST_ON_PAGE.1).is_some_and(|x| (x - AT_THE_END).abs() <= 3)
    });
    compositor.release();
    wait_until("the tile kept on the second page", || {
        layout(&center).ends_with("('dark-style', 'medium')]")
    });
}

#[test]
fn a_tile_let_go_before_the_wait_at_the_side_stays_on_its_page() {
    let center = two_pages();
    center.open_menu();
    center.click_and_settle(EDIT);
    let compositor = center.session.compositor();
    let kept = layout(&center);
    compositor.drag(FIRST_ON_PAGE, (940, 123));
    wait_until("the tile moved along the row", || layout(&center) != kept);
    let moved = layout(&center);
    assert!(
        moved.starts_with("[('keep-awake', 'medium'), ('dark-style', 'medium')"),
        "not at the row's far end: {moved}"
    );
}

#[test]
fn a_tile_that_is_on_keeps_to_its_round_icon_where_tiles_are_not_tinted() {
    // In its round icon, clear of its symbol.
    const ROUND: (i32, i32) = (BLUETOOTH_TOGGLE.0 - 14, BLUETOOTH_TOGGLE.1);
    let center = Center::start_panel(|c| c.tint_tiles = false);
    center.open_menu();
    set_glass(&center, true);
    let on = center
        .screenshot()
        .pixel(BLUETOOTH_PLATE.0, BLUETOOTH_PLATE.1);
    let round = center.screenshot().pixel(ROUND.0, ROUND.1);
    bluetooth_off(&center);
    wait_until("its round icon no longer lit", || {
        !close_to(center.screenshot().pixel(ROUND.0, ROUND.1), round, 20)
    });
    // Off the tile, not to read it under the pointer.
    let compositor = center.session.compositor();
    compositor.move_pointer(10, 500);
    compositor.settle();
    let off = center
        .screenshot()
        .pixel(BLUETOOTH_PLATE.0, BLUETOOTH_PLATE.1);
    assert!(close_to(on, off, 3), "tinted: {on:?} against {off:?}");
}

#[test]
fn the_top_row_has_a_background_only_where_that_is_kept() {
    // Toward the top of the battery's background and in the Settings
    // button's, clear of their icons: the card's bare color without one.
    const BESIDE_BATTERY: (i32, i32) = (616, EDIT.1 - 12);
    const IN_BUTTON: (i32, i32) = (833, EDIT.1 - 13);
    let center = Center::start();
    let_services_be_read();
    center.open_menu();
    assert!(
        center.shows(BESIDE_BATTERY, MENU_COLOR) && center.shows(IN_BUTTON, MENU_COLOR),
        "a background by default"
    );
    change_panel(&center, |c| c.top_row_glass = true);
    wait_until("the backgrounds", || {
        !center.shows(BESIDE_BATTERY, MENU_COLOR) && !center.shows(IN_BUTTON, MENU_COLOR)
    });
}

#[test]
fn dots_show_the_page_only_while_there_are_pages() {
    // Under the two rows, the dots' row and its middle.
    const ROW: i32 = 220;
    const MIDDLE: i32 = 757;
    let center = two_pages();
    center.open_menu();
    let compositor = center.session.compositor();
    compositor.settle();
    // How much of the shown page's long dot is left of the middle, and
    // how much right of it.
    let long = || {
        let shot = center.screenshot();
        let lit = |xs: std::ops::Range<i32>| xs.filter(|&x| shot.pixel(x, ROW)[0] > 200).count();
        (lit(MIDDLE - 40..MIDDLE), lit(MIDDLE..MIDDLE + 40))
    };
    let (left, right) = long();
    assert!(
        left > right && left + right > 20,
        "the first not long: {left} {right}"
    );
    compositor.move_pointer(FIRST_ON_PAGE.0, FIRST_ON_PAGE.1);
    compositor.scroll(0.0, 15.0);
    wait_until("the second long", || {
        compositor.settle();
        let (left, right) = long();
        right > left && left + right > 20
    });
    set_layout(
        &center,
        "[('dark-style', 'medium'), ('keep-awake', 'medium'), ('do-not-disturb', 'medium'), \
         ('performance-overlay', 'medium')]",
    );
    wait_until("the dots gone", || {
        let shot = center.screenshot();
        (MIDDLE - 40..MIDDLE + 40).all(|x| close_to(shot.pixel(x, ROW), MENU_COLOR, 3))
    });
}

#[test]
fn a_finger_sets_a_slider_on_a_later_page() {
    let center = Center::start_panel(|c| {
        c.visible_rows = 2;
        c.layout = tiles(
            "[('dark-style', 'medium'), ('keep-awake', 'medium'), ('do-not-disturb', 'medium'), \
             ('performance-overlay', 'medium'), ('sound', 'medium')]",
        );
    });
    let compositor = center.session.compositor();
    compositor.fake(meridian_testing::Fake::Touchscreen(true));
    let_services_be_read();
    center.open_menu();
    compositor.touch_drag(&[((880, 123), (580, 123))], false);
    compositor.settle();
    let before = center.volume();
    compositor.touch_drag(&[((650, 123), (710, 123))], false);
    wait_until("the volume set", || (center.volume() - before).abs() > 0.01);
}

#[test]
fn pages_dragged_by_the_mouse_off_the_card_go_on_following_it_and_turn() {
    let center = two_pages();
    center.open_menu();
    let compositor = center.session.compositor();
    // Less than half a page by the card's edge, more than half by the end.
    compositor.hold_dragged(FIRST_ON_PAGE, (150, 123));
    compositor.settle();
    compositor.release();
    compositor.settle();
    center.click(FIRST_ON_PAGE);
    wait_until("the second page's first tile pressed", || {
        rotation_locked(&center)
    });
}

#[test]
fn a_tile_goes_past_the_card_s_side_only_where_there_is_a_page_that_way() {
    fn round_with_pointer_at(center: &Center, x: i32) -> Option<i32> {
        let compositor = center.session.compositor();
        compositor.hold_dragged(FIRST_ON_PAGE, (x, FIRST_ON_PAGE.1));
        compositor.settle();
        let at = dark_style_at(center, FIRST_ON_PAGE.1);
        compositor.hold_dragged((x, FIRST_ON_PAGE.1), FIRST_ON_PAGE);
        compositor.release();
        compositor.settle();
        at
    }
    // Its round icon at rest, and where it is as far right as it goes
    // within the card.
    const REST: i32 = 605;
    const WITHIN: i32 = 788;
    let first = two_pages();
    first.open_menu();
    first.click_and_settle(EDIT);
    let held = round_with_pointer_at(&first, 650).expect("Dark Style carried");
    assert!(
        (held - REST).abs() <= 3,
        "past the side with no page: {held}"
    );
    let past = round_with_pointer_at(&first, 940).expect("Dark Style carried");
    assert!(past > WITHIN + 30, "held back from the next page: {past}");

    let second = Center::start_panel_dark(|c| {
        c.visible_rows = 2;
        c.layout = tiles(
            "[('keep-awake', 'medium'), ('do-not-disturb', 'medium'), \
                 ('performance-overlay', 'medium'), ('rotation-lock', 'medium'), \
                 ('dark-style', 'medium')]",
        );
    });
    second.open_menu();
    let compositor = second.session.compositor();
    compositor.move_pointer(FIRST_ON_PAGE.0, FIRST_ON_PAGE.1);
    compositor.scroll(0.0, 15.0);
    compositor.settle();
    second.click_and_settle(EDIT);
    let before = round_with_pointer_at(&second, 665).expect("Dark Style carried");
    assert!(
        before < REST - 20,
        "held back from the page before: {before}"
    );
    let held = round_with_pointer_at(&second, 940).expect("Dark Style carried");
    assert!(
        (held - WITHIN).abs() <= 3,
        "past the side with no page: {held}"
    );
}

/// The stream tile where the network's would be, the display's after it
/// taking its place until a PC is paired.
const STREAM_LAYOUT: &str = "[('stream', 'medium'), ('display', 'medium'), ('sound', 'medium')]";
const STREAM_PAGE: (i32, i32) = NETWORK_PAGE;
const STREAM_TOGGLE: (i32, i32) = NETWORK_TOGGLE;

fn pair_with_desk(session: &Session) -> (std::path::PathBuf, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let directory = session.directory();
    let (started, heard) = (
        directory.join("stream-started"),
        directory.join("stream-heard"),
    );
    let program = directory.join("bin/meridian-stream");
    fs::create_dir_all(directory.join("bin")).expect("the session's programs");
    fs::write(
        &program,
        format!(
            "#!/bin/sh\necho \"$@\" > '{started}'\necho password\nwhile read line; do\n  echo \"$line\" >> '{heard}'\n  case \"$line\" in\n    password*) echo playing ;;\n    bye) exit 0 ;;\n  esac\ndone\n",
            started = started.display(),
            heard = heard.display(),
        ),
    )
    .expect("the stand-in written");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("it runs");
    let pcs = directory.join("data/meridian-stream/pcs");
    fs::create_dir_all(&pcs).expect("the PCs' folder");
    fs::write(pcs.join("ab12"), "Desk\ndesk.lan\nauto\n\nfaster\n2").expect("the PC's file");
    (started, heard)
}

fn read(path: &std::path::Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn a_pc_paired_with_is_connected_to_from_its_tile_with_the_password() {
    let center = Center::start_panel(|c| c.layout = tiles(STREAM_LAYOUT));
    center.open_menu();
    let unpaired = center.screenshot().pixel(STREAM_PAGE.0, STREAM_PAGE.1);
    let (started, heard) = pair_with_desk(&center.session);
    wait_until("the stream tile, once a PC is paired", || {
        center.screenshot().pixel(STREAM_PAGE.0, STREAM_PAGE.1) != unpaired
    });
    let off = center.screenshot().pixel(STREAM_TOGGLE.0, STREAM_TOGGLE.1);
    center.click_and_settle(STREAM_PAGE);
    center.click(choice(0));
    wait_until("the PC asked for its password", || {
        read(&started) == "connect --status --size auto --quality faster -- desk.lan\n"
    });
    // The card for the password has the keyboard.
    thread::sleep(Duration::from_millis(500));
    center.session.compositor().type_text("hunter2");
    center.key("Return");
    wait_until("the password given", || {
        read(&heard) == "password hunter2\n"
    });
    center.open_menu();
    wait_until("the tile lit while the stream plays", || {
        center.screenshot().pixel(STREAM_TOGGLE.0, STREAM_TOGGLE.1) != off
    });
}

#[test]
fn settings_connects_to_a_pc_through_the_shell() {
    let center = Center::start();
    let (started, _) = pair_with_desk(&center.session);
    let bus = center.session.session_bus();
    bus.connect()
        .call_sync(
            Some("org.meridian.Shell"),
            "/org/meridian/Shell",
            "org.gtk.Actions",
            "Activate",
            Some(
                &(
                    "stream-connect",
                    vec!["ab12".to_variant()],
                    HashMap::<String, Variant>::new(),
                )
                    .to_variant(),
            ),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("the shell takes the action");
    wait_until("the stream started", || {
        read(&started).ends_with("desk.lan\n")
    });
}

fn quiet(builder: SessionBuilder) -> SessionBuilder {
    builder.config::<groups::Toggles>(|toggles| toggles.do_not_disturb = true)
}

fn notifying(center: &Center) -> Vec<groups::NotifyingApp> {
    center.session.config().get::<groups::NotifyingApps>().apps
}

#[test]
fn a_sandboxed_app_changes_only_its_own_notifications_and_posts_as_itself() {
    let center = Center::start();
    let notifier = Notifier::send(&center.session, false);
    let said = boxed(
        &center.session,
        &format!(
            r#"
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
def call(method, parameters, answer=None):
    return bus.call_sync("org.freedesktop.Notifications", "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications", method, parameters,
        answer and GLib.VariantType(answer), Gio.DBusCallFlags.NONE, -1, None)
def notify(replaces, hints):
    return call("Notify", GLib.Variant("(susssasa{{sv}}i)",
        ("", replaces, "", "Boxed", "", [], hints, -1)), "(u)").unpack()[0]
call("CloseNotification", GLib.Variant("(u)", ({id},)))
claimed = {{"desktop-entry": GLib.Variant("s", "org.meridian.Settings")}}
new = notify({id}, claimed)
own = notify(new, {{}})
try:
    bus.call_sync("org.freedesktop.Notifications", "/org/freedesktop/Notifications",
        "org.meridian.Notifications", "LockScreen", None, None, Gio.DBusCallFlags.NONE, -1, None)
    waiting = "told"
except GLib.Error as error:
    waiting = Gio.dbus_error_get_remote_error(error)
print(new, own, waiting)
"#,
            id = notifier.id
        ),
    );
    let said: Vec<&str> = said.split_whitespace().collect();
    let ids: Vec<u32> = said[..2]
        .iter()
        .map(|id| id.parse().expect("an id"))
        .collect();
    assert_eq!(
        said[2], "org.freedesktop.DBus.Error.AccessDenied",
        "told which apps have notifications waiting"
    );
    assert_ne!(ids[0], notifier.id, "another app's replaced");
    assert_eq!(ids[1], ids[0], "its own not replaced");
    assert_eq!(
        notify_replacing(&center.session, notifier.id),
        notifier.id,
        "gone, or not replaced from another program outside a sandbox"
    );
    let names: Vec<String> = (notifying(&center).into_iter())
        .map(|app| app.name)
        .collect();
    assert!(
        names.contains(&"org-example-boxed".to_owned())
            && !names.contains(&"org-meridian-settings".to_owned()),
        "{names:?}"
    );
}

#[test]
fn a_notification_from_a_caller_gone_at_once_is_shown() {
    let center = Center::start();
    let posted = std::process::Command::new("python3")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            center.session.session_bus().address(),
        )
        .args([
            "-c",
            r#"
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
message = Gio.DBusMessage.new_method_call("org.freedesktop.Notifications",
    "/org/freedesktop/Notifications", "org.freedesktop.Notifications", "Notify")
message.set_body(GLib.Variant("(susssasa{sv}i)", ("Gone", 0, "", "Hello", "", [], {}, -1)))
message.set_flags(Gio.DBusMessageFlags.NO_REPLY_EXPECTED)
bus.send_message(message, Gio.DBusSendMessageFlags.NONE)
bus.flush_sync(None)
bus.close_sync(None)
"#,
        ])
        .status()
        .expect("python3 runs");
    assert!(posted.success());
    let connection = center.session.session_bus().connect();
    wait_until("the notification listed", || {
        connection
            .call_sync(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                "org.meridian.Notifications",
                "LockScreen",
                None,
                Some(glib::VariantTy::new("(a(ssu))").expect("a type")),
                gio::DBusCallFlags::NONE,
                -1,
                gio::Cancellable::NONE,
            )
            .ok()
            .and_then(|apps| apps.get::<(Vec<(String, String, u32)>,)>())
            .is_some_and(|(apps,)| {
                apps.iter()
                    .any(|(app, _, count)| app == "Gone" && *count == 1)
            })
    });
}

fn notify_with_hints(session: &Session, hints: &[(&str, &str)]) {
    let connection = session.session_bus().connect();
    let hints: HashMap<&str, Variant> = hints
        .iter()
        .map(|&(key, value)| (key, value.to_variant()))
        .collect();
    connection
        .call_sync(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "Notify",
            Some(
                &(
                    "Tester",
                    0u32,
                    "",
                    "Alert",
                    "",
                    Vec::<String>::new(),
                    hints,
                    -1i32,
                )
                    .to_variant(),
            ),
            Some(glib::VariantTy::new("(u)").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("the notification sent");
}

fn daemon_sound_args(daemon: &Service, method: &str) -> Vec<String> {
    daemon
        .calls_to(method)
        .into_iter()
        .filter_map(|call| call.parameters.get::<(String,)>().map(|(arg,)| arg))
        .collect()
}

#[test]
fn sandboxed_notifications_drop_sound_file_and_reject_invalid_sound_names() {
    let center = Center::start();
    notify_with_hints(&center.session, &[("sound-file", "/tmp/host-alert.wav")]);
    wait_until("unsandboxed sound-file played", || {
        daemon_sound_args(&center.daemon, "PlayFile")
            .iter()
            .any(|file| file == "/tmp/host-alert.wav")
    });
    notify_with_hints(&center.session, &[("sound-name", "../secret")]);
    notify_with_hints(&center.session, &[("sound-name", "/tmp/evil.wav")]);
    boxed(
        &center.session,
        r#"
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
def notify(hints):
    bus.call_sync("org.freedesktop.Notifications", "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications", "Notify",
        GLib.Variant("(susssasa{sv}i)", ("", 0, "", "Boxed", "", [], hints, -1)),
        GLib.VariantType("(u)"), Gio.DBusCallFlags.NONE, -1, None)
notify({"sound-file": GLib.Variant("s", "/etc/hostname")})
notify({"sound-file": GLib.Variant("s", "file:///etc/hostname"),
        "sound-name": GLib.Variant("s", "message-new-email")})
notify({"sound-name": GLib.Variant("s", "../evil")})
notify({"sound-name": GLib.Variant("s", "device-added")})
"#,
    );
    wait_until("valid sandboxed sound-name played", || {
        daemon_sound_args(&center.daemon, "Play")
            .iter()
            .any(|name| name == "device-added")
    });
    let files = daemon_sound_args(&center.daemon, "PlayFile");
    assert_eq!(files, ["/tmp/host-alert.wav"]);
    let names = daemon_sound_args(&center.daemon, "Play");
    assert!(
        names.iter().any(|name| name == "message-new-email"),
        "{names:?}"
    );
    assert!(
        !names
            .iter()
            .any(|name| matches!(name.as_str(), "../secret" | "/tmp/evil.wav" | "../evil")),
        "invalid sound names reached daemon: {names:?}"
    );
}

fn notify_call(session: &Session, replaces: u32, ringing: bool) -> u32 {
    let connection = session.session_bus().connect();
    let mut hints = HashMap::from([
        ("urgency", (u8::from(ringing) + 1).to_variant()),
        ("suppress-sound", true.to_variant()),
    ]);
    if ringing {
        hints.insert("category", "call.incoming".to_variant());
    }
    connection
        .call_sync(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "Notify",
            Some(
                &(
                    "Phone",
                    replaces,
                    "",
                    if ringing {
                        "Incoming call"
                    } else {
                        "Missed call"
                    },
                    "",
                    Vec::<String>::new(),
                    hints,
                    -1i32,
                )
                    .to_variant(),
            ),
            Some(glib::VariantTy::new("(u)").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("the call notification sent")
        .get::<(u32,)>()
        .expect("its id")
        .0
}

#[test]
fn replacing_a_ringing_call_with_a_missed_call_stops_vibration() {
    let center = Center::start();
    center.session.compositor().fake(Fake::Motor(true));
    let id = notify_call(&center.session, 0, true);
    let mut felt = Vec::new();
    wait_felt(&center, &mut felt, |felt| !felt.is_empty());
    assert_eq!(felt[0], "urgent");

    let replaced = notify_call(&center.session, id, false);
    assert_eq!(replaced, id);
    thread::sleep(Duration::from_millis(100));
    let _ = center.session.compositor().felt();

    thread::sleep(Duration::from_millis(3500));
    let after = center.session.compositor().felt();
    assert!(
        !after.iter().any(|feel| feel == "urgent"),
        "replaced call kept vibrating urgently: {after:?}"
    );
}

#[test]
fn replacing_a_ringing_call_repeatedly_keeps_one_ring_loop() {
    let center = Center::start();
    center.session.compositor().fake(Fake::Motor(true));
    let id = notify_call(&center.session, 0, true);
    let mut felt = Vec::new();
    wait_felt(&center, &mut felt, |felt| !felt.is_empty());
    for _ in 0..6 {
        thread::sleep(Duration::from_millis(100));
        assert_eq!(notify_call(&center.session, id, true), id);
    }
    // Wait past the last replacement's 3-pulse burst (1400 ms) and before the
    // first loop's 3000 ms repeat arrives.
    thread::sleep(Duration::from_millis(1700));
    let _ = center.session.compositor().felt();

    thread::sleep(Duration::from_millis(2400));
    let after = center.session.compositor().felt();
    let urgent = after.iter().filter(|feel| *feel == "urgent").count();
    assert!(
        (1..=3).contains(&urgent),
        "expected one active ring burst (1..=3 urgent pulses), got {urgent}: {after:?}"
    );
}

fn notify_with_image(session: &Session) -> u32 {
    let connection = session.session_bus().connect();
    let image = (2_i32, 2_i32, 8_i32, true, 8_i32, 4_i32, vec![255_u8; 16]);
    let hints = HashMap::from([
        ("image-data", image.to_variant()),
        ("suppress-sound", true.to_variant()),
    ]);
    connection
        .call_sync(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "Notify",
            Some(
                &(
                    "Photos",
                    0u32,
                    "",
                    "Album",
                    "Ready",
                    Vec::<String>::new(),
                    hints,
                    -1i32,
                )
                    .to_variant(),
            ),
            Some(glib::VariantTy::new("(u)").expect("a type")),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("notification with image sent")
        .get::<(u32,)>()
        .expect("its id")
        .0
}

fn close_notification(session: &Session, id: u32) {
    session
        .session_bus()
        .connect()
        .call_sync(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
            "CloseNotification",
            Some(&(id,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .expect("notification closed");
}

#[test]
fn notification_images_are_written_privately_and_cleaned_up_on_close() {
    use std::os::unix::fs::MetadataExt;

    let center = Center::start();
    let dir = center
        .session
        .directory()
        .join("runtime")
        .join("meridian")
        .join("notifications");
    let pngs = || -> Vec<std::path::PathBuf> {
        fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("png"))
            .collect()
    };

    let id = notify_with_image(&center.session);
    wait_until("notification PNG staged", || !pngs().is_empty());
    let written = pngs();
    assert_eq!(written.len(), 1, "{written:?}");
    let dir_mode = fs::metadata(&dir).expect("dir metadata").mode() & 0o777;
    assert_eq!(
        dir_mode, 0o700,
        "notifications dir mode was {dir_mode:o}, expected 700"
    );
    let file_mode = fs::metadata(&written[0]).expect("file metadata").mode() & 0o777;
    assert_eq!(
        file_mode, 0o600,
        "notification PNG mode was {file_mode:o}, expected 600"
    );
    let bytes = fs::read(&written[0]).expect("png bytes");
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    close_notification(&center.session, id);
    wait_until("notification PNG removed on close", || pngs().is_empty());

    let burst: Vec<u32> = (0..5).map(|_| notify_with_image(&center.session)).collect();
    for burst_id in burst {
        close_notification(&center.session, burst_id);
    }
    let sentinel = notify_with_image(&center.session);
    wait_until("only sentinel PNG remains", || {
        let kept = pngs();
        kept.len() == 1
            && kept[0]
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&format!("{sentinel}-")))
    });
    close_notification(&center.session, sentinel);
    wait_until("all notification PNGs removed", || pngs().is_empty());
}
