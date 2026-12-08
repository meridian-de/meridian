//! `ModemManager` on the system bus with one modem, for testing what shows
//! a modem's signal and its network and what sets the modem and its SIM.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use meridian_loop::bus::PROPERTIES;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::{Call, Reply, Service, Session, value};

pub const MODEM_PATH: &str = "/org/freedesktop/ModemManager1/Modem/0";
const SIM_PATH: &str = "/org/freedesktop/ModemManager1/SIM/0";
const SECOND_SIM_PATH: &str = "/org/freedesktop/ModemManager1/SIM/1";
/// The number of the modem's SIM.
pub const ICCID: &str = "8949000000000000001";
const MODEM: &str = "org.freedesktop.ModemManager1.Modem";
const MODEM_3GPP: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp";
/// The PIN and the PUK of the modem's SIM.
pub const PIN: &str = "1234";
pub const PUK: &str = "12345678";
const MODEM_XML: &str = r#"<node><interface name="org.freedesktop.ModemManager1.Modem">
  <method name="SetCurrentModes"><arg type="(uu)" direction="in"/></method>
  <method name="SetPrimarySimSlot"><arg type="u" direction="in"/></method>
  <property name="CurrentModes" type="(uu)" access="read"/>
  <property name="PrimarySimSlot" type="u" access="read"/>
</interface></node>"#;
const MODEM_3GPP_XML: &str = r#"<node><interface name="org.freedesktop.ModemManager1.Modem.Modem3gpp">
  <method name="Scan"><arg type="aa{sv}" direction="out"/></method>
  <method name="Register"><arg type="s" direction="in"/></method>
  <property name="OperatorName" type="s" access="read"/>
</interface></node>"#;
/// The networks the modem finds in reach, by code and name: the one it is
/// on, one it can go to, and one that turns its SIM away.
pub const NETWORKS: [(&str, &str); 3] = [
    ("26201", "Home Mobile"),
    ("26202", "Near Mobile"),
    ("26203", "Shut Mobile"),
];
const SIM_XML: &str = r#"<node><interface name="org.freedesktop.ModemManager1.Sim">
  <method name="SendPin"><arg type="s" direction="in"/></method>
  <method name="SendPuk"><arg type="s" direction="in"/><arg type="s" direction="in"/></method>
  <method name="EnablePin"><arg type="s" direction="in"/><arg type="b" direction="in"/></method>
  <method name="ChangePin"><arg type="s" direction="in"/><arg type="s" direction="in"/></method>
  <property name="SimIdentifier" type="s" access="read"/>
  <property name="OperatorIdentifier" type="s" access="read"/>
  <property name="OperatorName" type="s" access="read"/>
</interface></node>"#;
const OBJECT_MANAGER_XML: &str = r#"<node><interface name="org.freedesktop.DBus.ObjectManager">
  <method name="GetManagedObjects"><arg type="a{oa{sa{sv}}}" direction="out"/></method>
</interface></node>"#;

type Interfaces = HashMap<String, HashMap<String, OwnedValue>>;

pub struct ModemManager {
    service: Service,
    modem: Arc<Mutex<Interfaces>>,
}

impl ModemManager {
    /// With a modem registered on Home Mobile over LTE, its signal at 64%,
    /// and Home Mobile's SIM in it.
    pub fn start(session: &Session) -> Self {
        Self::start_with_sim(session, ICCID, "26201")
    }

    /// As [`ModemManager::start`], the SIM numbered `iccid` and of the
    /// operator whose network has `code`.
    pub fn start_with_sim(session: &Session, iccid: &str, code: &str) -> Self {
        Self::started(session, iccid, code, false)
    }

    /// With a modem whose SIM waits for its PIN, three tries left at it.
    /// The SIM takes its PIN and its PUK and turns others down; the test
    /// has the modem go on from there.
    pub fn start_locked(session: &Session) -> Self {
        Self::started(session, ICCID, "26201", true)
    }

    /// As [`ModemManager::start`], the modem with a second slot holding
    /// Second Mobile's SIM.
    pub fn start_with_two_sims(session: &Session) -> Self {
        let started = Self::started(session, ICCID, "26201", false);
        let slots: Vec<OwnedObjectPath> = [SIM_PATH, SECOND_SIM_PATH]
            .map(|sim| OwnedObjectPath::try_from(sim).expect("an object path"))
            .to_vec();
        started.set("PrimarySimSlot", value(1u32));
        started.set("SimSlots", value(slots));
        started
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the modem's objects, one after another"
    )]
    fn started(session: &Session, iccid: &str, code: &str, locked: bool) -> Self {
        let interface = |properties: Vec<(&str, OwnedValue)>| {
            properties
                .into_iter()
                .map(|(name, prop)| (name.to_owned(), prop))
                .collect::<HashMap<String, OwnedValue>>()
        };
        let modem = Arc::new(Mutex::new(HashMap::from([
            (
                MODEM.to_owned(),
                interface(vec![
                    ("State", value(if locked { 2i32 } else { 8 })),
                    ("UnlockRequired", value(if locked { 2u32 } else { 1 })),
                    (
                        "UnlockRetries",
                        value(HashMap::from([(2u32, 3u32), (4, 10)])),
                    ),
                    ("SignalQuality", value((64u32, true))),
                    ("AccessTechnologies", value(1u32 << 14)),
                    // Up to LTE, to 3G, or 2G alone.
                    ("SupportedModes", value(vec![(14u32, 0u32), (6, 0), (2, 0)])),
                    ("CurrentModes", value((14u32, 0u32))),
                    ("OwnNumbers", value(vec!["+4915100000001"])),
                    ("EquipmentIdentifier", value("490154203237518")),
                    (
                        "Sim",
                        value(OwnedObjectPath::try_from(SIM_PATH).expect("an object path")),
                    ),
                ]),
            ),
            (
                MODEM_3GPP.to_owned(),
                interface(vec![
                    ("RegistrationState", value(1u32)),
                    ("OperatorName", value("Home Mobile")),
                    ("EnabledFacilityLocks", value(u32::from(locked))),
                ]),
            ),
        ])));
        let managed = Arc::clone(&modem);
        let keep = |modem: &Arc<Mutex<Interfaces>>| {
            let modem = Arc::clone(modem);
            move |interface: &str, name: &str, prop: OwnedValue| {
                modem
                    .lock()
                    .expect("the modem")
                    .entry(interface.to_owned())
                    .or_default()
                    .insert(name.to_owned(), prop);
            }
        };
        let (set, registered, locks) = (keep(&modem), keep(&modem), keep(&modem));
        let service = Service::builder("org.freedesktop.ModemManager1")
            .object(
                "/org/freedesktop/ModemManager1",
                OBJECT_MANAGER_XML,
                move |_| {
                    let path = OwnedObjectPath::try_from(MODEM_PATH).expect("an object path");
                    let modem = clone_interfaces(&managed.lock().expect("the modem"));
                    Ok(Reply::with((HashMap::from([(path, modem)]),)))
                },
            )
            .object_with_properties(MODEM_PATH, MODEM_XML, [], move |call, properties| {
                let (name, prop) = if call.method == "SetCurrentModes" {
                    let chosen: (u32, u32) = call.args();
                    ("CurrentModes", value(chosen))
                } else {
                    let slot: u32 = call.args();
                    ("PrimarySimSlot", value(slot))
                };
                set(MODEM, name, prop.try_clone().expect("property has no fd"));
                properties.set(name, prop);
                Ok(Reply::empty())
            })
            .object_with_properties(MODEM_PATH, MODEM_3GPP_XML, [], move |call, properties| {
                if call.method == "Scan" {
                    return Ok(Reply::with((networks(),)));
                }
                let code: String = call.args();
                if code == NETWORKS[2].0 {
                    return Err((
                        "org.freedesktop.ModemManager1.Error.MobileEquipment.NotAllowed".to_owned(),
                        "not allowed".to_owned(),
                    ));
                }
                let name = (NETWORKS.iter())
                    .find(|(listed, _)| *listed == code)
                    .map_or("Home Mobile", |(_, name)| name);
                registered(MODEM_3GPP, "OperatorName", value(name));
                properties.set("OperatorName", value(name));
                Ok(Reply::empty())
            })
            .properties(
                SECOND_SIM_PATH,
                SIM_XML,
                [
                    ("SimIdentifier", value("8949000000000000002")),
                    ("OperatorIdentifier", value("26207")),
                    ("OperatorName", value("Second Mobile")),
                ],
            )
            .object_with_properties(
                SIM_PATH,
                SIM_XML,
                [
                    ("SimIdentifier", value(iccid)),
                    ("OperatorIdentifier", value(code)),
                    ("OperatorName", value("Home Mobile")),
                ],
                move |call, properties| {
                    let (given, enable_locked) = match call.method.as_str() {
                        "SendPuk" | "ChangePin" => {
                            let (first, _): (String, String) = call.args();
                            (first, None)
                        }
                        "EnablePin" => {
                            let (pin, locked): (String, bool) = call.args();
                            (pin, Some(locked))
                        }
                        _ => (call.args::<String>(), None),
                    };
                    let right = if call.method == "SendPuk" { PUK } else { PIN };
                    if given == right {
                        if let Some(locked) = enable_locked {
                            locks(MODEM_3GPP, "EnabledFacilityLocks", value(u32::from(locked)));
                            // Whoever follows the modem reads it again.
                            properties.set(
                                "SimIdentifier",
                                properties.get("SimIdentifier").expect("its number"),
                            );
                        }
                        Ok(Reply::empty())
                    } else {
                        Err((
                            "org.freedesktop.ModemManager1.Error.MobileEquipment.IncorrectPassword"
                                .to_owned(),
                            "incorrect password".to_owned(),
                        ))
                    }
                },
            )
            .start(session.system_bus().address());
        Self { service, modem }
    }

    /// What the SIM was asked to do by `method`.
    pub fn sim_calls(&self, method: &str) -> Vec<Call> {
        self.service.calls_to(method)
    }

    /// The service itself, for what it was asked.
    pub fn service(&self) -> &Service {
        &self.service
    }

    /// Has the SIM wait for its PIN, or no longer.
    pub fn set_locked(&self, locked: bool) {
        self.set("UnlockRequired", value(if locked { 2u32 } else { 1 }));
        self.set("State", value(if locked { 2i32 } else { 8 }));
    }

    /// Sets a property of the modem, telling whoever follows it.
    pub fn set(&self, name: &str, prop: OwnedValue) {
        self.set_of(MODEM, name, prop);
    }

    /// Sets a property of the modem's network, telling whoever follows it.
    pub fn set_network(&self, name: &str, prop: OwnedValue) {
        self.set_of(MODEM_3GPP, name, prop);
    }

    fn set_of(&self, interface: &str, name: &str, prop: OwnedValue) {
        let sent = prop.try_clone().expect("property has no fd");
        self.modem
            .lock()
            .expect("the modem")
            .entry(interface.to_owned())
            .or_default()
            .insert(name.to_owned(), prop);
        let changed: HashMap<&str, &Value<'_>> = HashMap::from([(name, &*sent)]);
        self.service.emit(
            MODEM_PATH,
            PROPERTIES,
            "PropertiesChanged",
            &(interface, changed, Vec::<&str>::new()),
        );
    }
}

fn clone_interfaces(interfaces: &Interfaces) -> Interfaces {
    interfaces
        .iter()
        .map(|(interface, properties)| {
            let copied = properties
                .iter()
                .map(|(name, prop)| (name.clone(), prop.try_clone().expect("property has no fd")))
                .collect();
            (interface.clone(), copied)
        })
        .collect()
}

fn networks() -> Vec<HashMap<String, OwnedValue>> {
    NETWORKS
        .iter()
        .zip([(2u32, 1u32 << 14), (1, 1 << 5), (3, 1 << 14)])
        .map(|(&(code, name), (status, technology))| {
            HashMap::from([
                ("operator-code".to_owned(), value(code)),
                ("operator-long".to_owned(), value(name)),
                ("status".to_owned(), value(status)),
                ("access-technology".to_owned(), value(technology)),
            ])
        })
        .collect()
}
