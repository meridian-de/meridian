use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use glib::{Variant, prelude::*, variant::ObjectPath};
use meridian_config::groups::{AccessPoint, MobileNetwork};
use meridian_testing::{ICCID, MODEM_PATH, ModemManager, NETWORKS, PIN};

use super::*;

fn mine(apn: &str) -> AccessPoint {
    AccessPoint {
        operator: "26201".to_owned(),
        name: "Mine".to_owned(),
        apn: apn.to_owned(),
        ..AccessPoint::default()
    }
}

const NM: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "/org/freedesktop/NetworkManager/Devices/1";
const SETTINGS_PATH: &str = "/org/freedesktop/NetworkManager/Settings";
const SAVED: &str = "/org/freedesktop/NetworkManager/Settings/1";
const ADDED: &str = "/org/freedesktop/NetworkManager/Settings/2";
const MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager">
  <method name="ActivateConnection">
    <arg type="o" direction="in"/><arg type="o" direction="in"/><arg type="o" direction="in"/>
    <arg type="o" direction="out"/>
  </method>
  <property name="Devices" type="ao" access="read"/>
  <property name="ActiveConnections" type="ao" access="read"/>
  <property name="WirelessEnabled" type="b" access="readwrite"/>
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
const SETTINGS_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Settings">
  <method name="ListConnections"><arg type="ao" direction="out"/></method>
  <method name="AddConnection">
    <arg type="a{sa{sv}}" direction="in"/><arg type="o" direction="out"/>
  </method>
</interface></node>"#;
const SAVED_XML: &str = r#"<node><interface name="org.freedesktop.NetworkManager.Settings.Connection">
  <method name="GetSettings"><arg type="a{sa{sv}}" direction="out"/></method>
  <method name="Update"><arg type="a{sa{sv}}" direction="in"/></method>
  <method name="Delete"/>
</interface></node>"#;

type Saved = HashMap<String, HashMap<String, Variant>>;

fn path(path: &str) -> ObjectPath {
    ObjectPath::try_from(path.to_owned()).unwrap()
}

type Kept = Arc<Mutex<Vec<(String, Variant)>>>;

fn saved(builder: ServiceBuilder, at: &'static str, kept: &Kept) -> ServiceBuilder {
    let kept = Arc::clone(kept);
    builder.object_with_properties(at, SAVED_XML, &[], move |call, properties| {
        let mut kept = kept.lock().unwrap();
        let place = kept.iter().position(|(path, _)| path == at);
        let answer = match (call.method.as_str(), place) {
            ("GetSettings", Some(place)) => {
                return Ok(Some(Variant::tuple_from_iter([kept[place].1.clone()])));
            }
            ("Update", Some(place)) => {
                kept[place].1 = call.parameters.child_value(0);
                Ok(None)
            }
            ("Delete", Some(place)) => {
                kept.remove(place);
                Ok(None)
            }
            _ => Err((
                "org.freedesktop.DBus.Error.UnknownObject".to_owned(),
                format!("no connection at {at}"),
            )),
        };
        // Whoever follows the service reads it again.
        properties.set("Unsaved", false.to_variant());
        answer
    })
}

fn network_manager(session: &Session, set_up: bool) -> (Service, Kept) {
    let settings: Saved = HashMap::from([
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
    let kept: Kept = Arc::new(Mutex::new(
        set_up
            .then(|| (SAVED.to_owned(), settings.to_variant()))
            .into_iter()
            .collect(),
    ));
    let (listed, added) = (Arc::clone(&kept), Arc::clone(&kept));
    let builder = Service::builder("org.freedesktop.NetworkManager")
        .object_with_properties(
            NM,
            MANAGER_XML,
            &[
                ("Devices", vec![path(DEVICE)].to_variant()),
                ("ActiveConnections", Vec::<ObjectPath>::new().to_variant()),
                ("WirelessEnabled", true.to_variant()),
            ],
            |_, _| Ok(Some((path("/"),).to_variant())),
        )
        .object_with_properties(
            DEVICE,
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
        .object_with_properties(SETTINGS_PATH, SETTINGS_XML, &[], move |call, properties| {
            if call.method == "ListConnections" {
                let paths: Vec<ObjectPath> = (listed.lock().unwrap().iter())
                    .map(|(saved, _)| path(saved))
                    .collect();
                return Ok(Some((paths,).to_variant()));
            }
            (added.lock().unwrap()).push((ADDED.to_owned(), call.parameters.child_value(0)));
            properties.set("CanModify", true.to_variant());
            Ok(Some((path(ADDED),).to_variant()))
        });
    let service =
        saved(saved(builder, SAVED, &kept), ADDED, &kept).start(session.system_bus().address());
    (service, kept)
}

struct Page {
    settings: Settings,
    network: Service,
    modem: Option<ModemManager>,
    kept: Kept,
}

impl Page {
    fn own_points(&self) -> Vec<AccessPoint> {
        (self.settings.session.config())
            .get::<MobileNetwork>()
            .access_points
    }

    fn setting(&self, at: &str, group: &str, key: &str) -> Option<Variant> {
        let kept = self.kept.lock().unwrap();
        let (_, settings) = kept.iter().find(|(path, _)| path == at)?;
        settings.get::<Saved>()?.get(group)?.get(key).cloned()
    }

    fn modem(&self) -> &Service {
        self.modem.as_ref().expect("a modem").service()
    }

    #[track_caller]
    fn wait_told(&self, plain: &meridian_testing::Image) {
        let compositor = self.settings.session.compositor();
        compositor.settle();
        self.settings.wait_still();
        assert!(compositor.screenshot() != *plain, "nothing is told");
        self.settings.keys(&["Escape"]);
        wait_until("the question to close", || {
            compositor.screenshot() == *plain
        });
    }

    fn plain(&self, (x, y): (i32, i32)) -> meridian_testing::Image {
        let compositor = self.settings.session.compositor();
        compositor.move_pointer(x, y);
        compositor.settle();
        self.settings.wait_still();
        compositor.screenshot()
    }

    fn type_at(&self, (x, y): (i32, i32), text: &str) {
        self.settings.click(x, y);
        self.settings.session.compositor().type_text(text);
        self.settings.session.compositor().settle();
    }
}

fn started(
    set_up: bool,
    shown: &str,
    modem: impl FnOnce(&Session) -> Option<ModemManager>,
) -> Page {
    let mut services = None;
    let settings = Settings::prepared(
        Session::builder().size(1600, 1100).system_bus(),
        |session| {
            operators(session);
            services = Some((network_manager(session, set_up), modem(session)));
        },
    )
    .tall(1100);
    let ((network, kept), modem) = services.unwrap();
    let mut command = settings.session.command(SETTINGS);
    command.arg(shown);
    assert!(command.status().expect("meridian-settings runs").success());
    wait_until("the connections read", || {
        !network.calls_to("ListConnections").is_empty()
    });
    settings.session.compositor().settle();
    Page {
        settings,
        network,
        modem,
        kept,
    }
}

fn open_with(set_up: bool, modem: impl FnOnce(&Session) -> ModemManager) -> Page {
    started(set_up, "mobile-network", |session| Some(modem(session)))
}

fn open() -> Page {
    open_with(true, ModemManager::start)
}

fn operators(session: &Session) {
    let folder = session
        .directory()
        .join("data/mobile-broadband-provider-info");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join("serviceproviders.xml"),
        r#"<?xml version="1.0"?>
<!DOCTYPE serviceproviders SYSTEM "serviceproviders.2.dtd">
<serviceproviders format="2.0"><country code="de"><provider>
  <name>Home Mobile</name>
  <gsm>
    <network-id mcc="262" mnc="01"/>
    <apn value="internet"><name>Contract</name><usage type="internet"/></apn>
    <apn value="prepaid"><name>Prepaid</name><usage type="internet"/><username>pre</username><password>paid</password></apn>
  </gsm>
</provider></country></serviceproviders>"#,
    )
    .unwrap();
}

const SIDEBAR_ROW: (i32, i32) = (118, 199);
const DATA_SWITCH: (i32, i32) = (882, 86);
const ROAMING_SWITCH: (i32, i32) = (882, 141);
const NETWORK_TYPE: i32 = 259;
const OPERATOR: (i32, i32) = (600, 314);
const ACCESS_POINT: (i32, i32) = (600, 369);
const LOCK_SWITCH: (i32, i32) = (882, 487);
const SIM: i32 = 487;
const CHANGE_PIN: (i32, i32) = (342, 529);
const UNLOCK: (i32, i32) = (862, 86);
const AUTOMATIC: (i32, i32) = (480, 479);
const NEAR_MOBILE: (i32, i32) = (480, 589);
const SHUT_MOBILE: (i32, i32) = (480, 644);
const CONTRACT: (i32, i32) = (480, 512);
const PREPAID: (i32, i32) = (480, 566);
const ADD_ACCESS_POINT: (i32, i32) = (388, 657);
const CHANGE_OWN: (i32, i32) = (595, 620);
const REMOVE_OWN: (i32, i32) = (635, 620);
const APN_FIELD: (i32, i32) = (478, 549);
const SAVE: (i32, i32) = (637, 716);
const NEW_PIN: (i32, i32) = (479, 576);
const NEW_PIN_AGAIN: (i32, i32) = (479, 631);
const CHANGE: (i32, i32) = (627, 680);
const LINK_SWITCH: (i32, i32) = (882, 164);
const SIM_PATH: &str = "/org/freedesktop/ModemManager1/SIM/0";

#[track_caller]
fn wait_call(service: &Service, at: &str, method: &str) -> Variant {
    let called = || {
        (service.calls_to(method).into_iter())
            .rev()
            .find(|call| call.path == at)
    };
    wait_until(&format!("{method} called on {at}"), || called().is_some());
    called().unwrap().parameters
}

#[test]
fn mobile_data_is_switched_off_for_good_and_on_again() {
    let page = open();
    page.settings.click(DATA_SWITCH.0, DATA_SWITCH.1);
    wait_call(&page.network, DEVICE, "Disconnect");
    wait_until("the connection kept from coming up", || {
        page.setting(SAVED, "connection", "autoconnect") == Some(false.to_variant())
    });
    page.settings.session.compositor().settle();
    page.settings.click(DATA_SWITCH.0, DATA_SWITCH.1);
    let up = wait_call(&page.network, NM, "ActivateConnection");
    assert_eq!(up, (path(SAVED), path(DEVICE), path("/")).to_variant());
    wait_until("the connection coming up by itself", || {
        page.setting(SAVED, "connection", "autoconnect") == Some(true.to_variant())
    });
    assert_eq!(
        page.network.properties(DEVICE).get("Autoconnect"),
        Some(true.to_variant())
    );
}

#[test]
fn data_on_other_operators_networks_is_allowed_by_its_switch() {
    let page = open();
    page.settings.click(ROAMING_SWITCH.0, ROAMING_SWITCH.1);
    wait_until("roaming allowed", || {
        page.setting(SAVED, "gsm", "home-only") == Some(false.to_variant())
    });
    page.settings.session.compositor().settle();
    page.settings.click(ROAMING_SWITCH.0, ROAMING_SWITCH.1);
    wait_until("the connection staying at home", || {
        page.setting(SAVED, "gsm", "home-only") == Some(true.to_variant())
    });
}

#[test]
fn the_modem_is_kept_to_older_networks() {
    let page = open();
    // From LTE, the one under it: up to 3G.
    page.settings.pick(NETWORK_TYPE, &["Down"]);
    let kept_to = wait_call(page.modem(), MODEM_PATH, "SetCurrentModes");
    assert_eq!(kept_to, ((6u32, 0u32),).to_variant());
}

#[test]
fn the_modem_is_kept_to_an_operator_in_reach_and_let_choose_again() {
    let page = open();
    page.settings.click(OPERATOR.0, OPERATOR.1);
    wait_call(page.modem(), MODEM_PATH, "Scan");
    page.settings.wait_still();
    page.settings.click(NEAR_MOBILE.0, NEAR_MOBILE.1);
    let (code, _) = NETWORKS[1];
    let registered = wait_call(page.modem(), MODEM_PATH, "Register");
    assert_eq!(registered, (code,).to_variant());
    wait_until("the connection kept to the network", || {
        page.setting(SAVED, "gsm", "network-id") == Some(code.to_variant())
    });
    page.settings.wait_still();
    page.settings.click(OPERATOR.0, OPERATOR.1);
    wait_until("the networks looked for again", || {
        page.modem().calls_to("Scan").len() == 2
    });
    page.settings.wait_still();
    page.settings.click(AUTOMATIC.0, AUTOMATIC.1);
    wait_until("the modem let choose", || {
        wait_call(page.modem(), MODEM_PATH, "Register") == ("",).to_variant()
    });
    wait_until("the connection kept to no network", || {
        page.setting(SAVED, "gsm", "network-id").is_none()
    });
}

#[test]
fn an_operator_that_turns_the_sim_away_is_told_and_not_kept() {
    let page = open();
    let plain = page.plain(SHUT_MOBILE);
    page.settings.click(OPERATOR.0, OPERATOR.1);
    wait_call(page.modem(), MODEM_PATH, "Scan");
    page.settings.wait_still();
    page.settings.click(SHUT_MOBILE.0, SHUT_MOBILE.1);
    wait_call(page.modem(), MODEM_PATH, "Register");
    page.wait_told(&plain);
    assert_eq!(page.setting(SAVED, "gsm", "network-id"), None);
}

#[test]
fn mobile_data_moves_to_another_access_point_of_the_operator() {
    let page = open();
    page.settings.click(ACCESS_POINT.0, ACCESS_POINT.1);
    page.settings.click(PREPAID.0, PREPAID.1);
    wait_call(&page.network, SETTINGS_PATH, "AddConnection");
    wait_call(&page.network, SAVED, "Delete");
    let text = |key: &str| page.setting(ADDED, "gsm", key);
    assert_eq!(text("apn"), Some("prepaid".to_variant()));
    assert_eq!(text("username"), Some("pre".to_variant()));
    assert_eq!(text("password"), Some("paid".to_variant()));
    // The SIM's own still, and at home as before.
    assert_eq!(text("sim-id"), Some(ICCID.to_variant()));
    assert_eq!(text("home-only"), Some(true.to_variant()));
    let up = wait_call(&page.network, NM, "ActivateConnection");
    assert_eq!(up, (path(ADDED), path(DEVICE), path("/")).to_variant());
}

#[test]
fn an_access_point_of_one_s_own_is_kept_and_used() {
    let page = open();
    page.settings.click(ACCESS_POINT.0, ACCESS_POINT.1);
    page.settings.click(ADD_ACCESS_POINT.0, ADD_ACCESS_POINT.1);
    page.settings.session.compositor().type_text("Mine");
    page.type_at(APN_FIELD, "my.apn");
    page.settings.click(SAVE.0, SAVE.1);
    wait_until("the access point to be kept", || {
        page.own_points() == [mine("my.apn")]
    });
    wait_call(&page.network, SETTINGS_PATH, "AddConnection");
    assert_eq!(
        page.setting(ADDED, "gsm", "apn"),
        Some("my.apn".to_variant())
    );
    assert_eq!(page.setting(ADDED, "gsm", "password"), None);
}

#[test]
fn an_access_point_of_one_s_own_is_changed_and_removed() {
    let page = open();
    (page.settings.session.config())
        .update::<MobileNetwork>(|network| network.access_points = vec![mine("my.apn")])
        .unwrap();
    page.settings.click(ACCESS_POINT.0, ACCESS_POINT.1);
    page.settings.click(CHANGE_OWN.0, CHANGE_OWN.1);
    page.settings.click(APN_FIELD.0, APN_FIELD.1);
    page.settings.keys(&["End"]);
    page.settings.session.compositor().type_text(".two");
    page.settings.session.compositor().settle();
    page.settings.click(SAVE.0, SAVE.1);
    wait_until("the access point to be changed", || {
        page.own_points() == [mine("my.apn.two")]
    });
    page.settings.wait_still();
    page.settings.click(REMOVE_OWN.0, REMOVE_OWN.1);
    wait_until("the access point to be removed", || {
        page.own_points().is_empty()
    });
    // It was not the one in use, which stays.
    assert!(page.network.calls_to("AddConnection").is_empty());
}

#[test]
fn a_sim_with_no_connection_gets_one_through_the_access_point_picked() {
    let page = open_with(false, ModemManager::start);
    // Nothing to switch yet.
    page.settings.click(DATA_SWITCH.0, DATA_SWITCH.1);
    page.settings.click(ACCESS_POINT.0, ACCESS_POINT.1);
    page.settings.click(CONTRACT.0, CONTRACT.1);
    wait_call(&page.network, SETTINGS_PATH, "AddConnection");
    assert_eq!(
        page.setting(ADDED, "gsm", "apn"),
        Some("internet".to_variant())
    );
    assert_eq!(
        page.setting(ADDED, "gsm", "sim-id"),
        Some(ICCID.to_variant())
    );
    assert_eq!(
        page.setting(ADDED, "connection", "autoconnect"),
        Some(true.to_variant())
    );
    assert!(page.network.calls_to("Disconnect").is_empty());
}

#[test]
fn the_sim_is_locked_with_its_pin_and_the_pin_changed() {
    let page = open();
    page.settings.click(LOCK_SWITCH.0, LOCK_SWITCH.1);
    page.settings.session.compositor().type_text(PIN);
    page.settings.keys(&["Return"]);
    let locked = wait_call(page.modem(), SIM_PATH, "EnablePin");
    assert_eq!(locked, (PIN, true).to_variant());
    // The row to change it comes with the lock.
    page.settings.wait_still();
    page.settings.click(CHANGE_PIN.0, CHANGE_PIN.1);
    page.settings.session.compositor().type_text(PIN);
    page.type_at(NEW_PIN, "4321");
    page.type_at(NEW_PIN_AGAIN, "4321");
    page.settings.click(CHANGE.0, CHANGE.1);
    let changed = wait_call(page.modem(), SIM_PATH, "ChangePin");
    assert_eq!(changed, (PIN, "4321").to_variant());
}

#[test]
fn a_wrong_pin_is_told() {
    let page = open();
    let plain = page.plain(LOCK_SWITCH);
    page.settings.click(LOCK_SWITCH.0, LOCK_SWITCH.1);
    page.settings.session.compositor().type_text("0000");
    page.settings.keys(&["Return"]);
    wait_call(page.modem(), SIM_PATH, "EnablePin");
    page.wait_told(&plain);
}

#[test]
fn a_sim_that_waits_for_its_pin_is_unlocked_from_the_page() {
    let page = open_with(true, ModemManager::start_locked);
    page.settings.click(UNLOCK.0, UNLOCK.1);
    page.settings.session.compositor().type_text(PIN);
    page.settings.keys(&["Return"]);
    let unlocked = wait_call(page.modem(), SIM_PATH, "SendPin");
    assert_eq!(unlocked, (PIN,).to_variant());
}

#[test]
fn the_sim_in_another_slot_is_put_in_use() {
    let page = open_with(true, ModemManager::start_with_two_sims);
    page.settings.pick(SIM, &["Down"]);
    let slot = wait_call(page.modem(), MODEM_PATH, "SetPrimarySimSlot");
    assert_eq!(slot, (2u32,).to_variant());
}

#[test]
fn a_modem_has_its_page_in_the_sidebar_and_leaves_the_network_page() {
    let page = started(true, "network", |session| {
        Some(ModemManager::start(session))
    });
    // Where the Network page would list the modem.
    page.settings.click(LINK_SWITCH.0, LINK_SWITCH.1);
    page.settings.click(SIDEBAR_ROW.0, SIDEBAR_ROW.1);
    page.settings.session.compositor().settle();
    assert!(page.network.calls_to("Disconnect").is_empty());
    page.settings.click(DATA_SWITCH.0, DATA_SWITCH.1);
    wait_call(&page.network, DEVICE, "Disconnect");
}

#[test]
fn a_modem_nothing_tells_more_of_stays_on_the_network_page() {
    let page = started(true, "wifi", |_| None);
    // Under Wi-Fi, where the modem's page would be listed.
    page.settings.click(SIDEBAR_ROW.0, SIDEBAR_ROW.1);
    page.settings.session.compositor().settle();
    page.settings.click(LINK_SWITCH.0, LINK_SWITCH.1);
    wait_call(&page.network, DEVICE, "Disconnect");
}
