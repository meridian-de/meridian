//! `ModemManager` on the system bus with one modem, for testing what shows
//! a modem's signal and its network and what sets the modem and its SIM.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use glib::{
    Variant,
    variant::{ObjectPath, ToVariant},
};

use crate::{Call, Service, Session};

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

type Interfaces = HashMap<String, HashMap<String, Variant>>;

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
        let slots: Vec<ObjectPath> = [SIM_PATH, SECOND_SIM_PATH]
            .map(|sim| ObjectPath::try_from(sim).expect("an object path"))
            .to_vec();
        started.set("PrimarySimSlot", 1u32.to_variant());
        started.set("SimSlots", slots.to_variant());
        started
    }

    #[expect(
        clippy::too_many_lines,
        reason = "the modem's objects, one after another"
    )]
    fn started(session: &Session, iccid: &str, code: &str, locked: bool) -> Self {
        let interface = |properties: &[(&str, Variant)]| {
            properties
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect::<HashMap<String, Variant>>()
        };
        let modem = Arc::new(Mutex::new(HashMap::from([
            (
                MODEM.to_owned(),
                interface(&[
                    ("State", if locked { 2i32 } else { 8 }.to_variant()),
                    ("UnlockRequired", if locked { 2u32 } else { 1 }.to_variant()),
                    (
                        "UnlockRetries",
                        HashMap::from([(2u32, 3u32), (4, 10)]).to_variant(),
                    ),
                    ("SignalQuality", (64u32, true).to_variant()),
                    ("AccessTechnologies", (1u32 << 14).to_variant()),
                    // Up to LTE, to 3G, or 2G alone.
                    (
                        "SupportedModes",
                        vec![(14u32, 0u32), (6, 0), (2, 0)].to_variant(),
                    ),
                    ("CurrentModes", (14u32, 0u32).to_variant()),
                    ("OwnNumbers", vec!["+4915100000001"].to_variant()),
                    ("EquipmentIdentifier", "490154203237518".to_variant()),
                    (
                        "Sim",
                        ObjectPath::try_from(SIM_PATH)
                            .expect("an object path")
                            .to_variant(),
                    ),
                ]),
            ),
            (
                MODEM_3GPP.to_owned(),
                interface(&[
                    ("RegistrationState", 1u32.to_variant()),
                    ("OperatorName", "Home Mobile".to_variant()),
                    ("EnabledFacilityLocks", u32::from(locked).to_variant()),
                ]),
            ),
        ])));
        let managed = Arc::clone(&modem);
        let keep = |modem: &Arc<Mutex<Interfaces>>| {
            let modem = Arc::clone(modem);
            move |interface: &str, name: &str, value: Variant| {
                modem
                    .lock()
                    .expect("the modem")
                    .entry(interface.to_owned())
                    .or_default()
                    .insert(name.to_owned(), value);
            }
        };
        let (set, registered, locks) = (keep(&modem), keep(&modem), keep(&modem));
        let service = Service::builder("org.freedesktop.ModemManager1")
            .object(
                "/org/freedesktop/ModemManager1",
                OBJECT_MANAGER_XML,
                move |_| {
                    let path = ObjectPath::try_from(MODEM_PATH).expect("an object path");
                    let modem = managed.lock().expect("the modem").clone();
                    Ok(Some((HashMap::from([(path, modem)]),).to_variant()))
                },
            )
            .object_with_properties(MODEM_PATH, MODEM_XML, &[], move |call, properties| {
                let name = if call.method == "SetCurrentModes" {
                    "CurrentModes"
                } else {
                    "PrimarySimSlot"
                };
                let value = call.parameters.child_value(0);
                set(MODEM, name, value.clone());
                properties.set(name, value);
                Ok(None)
            })
            .object_with_properties(MODEM_PATH, MODEM_3GPP_XML, &[], move |call, properties| {
                if call.method == "Scan" {
                    return Ok(Some((networks(),).to_variant()));
                }
                let code = call.parameters.child_value(0);
                let code = code.str().unwrap_or_default();
                if code == NETWORKS[2].0 {
                    return Err((
                        "org.freedesktop.ModemManager1.Error.MobileEquipment.NotAllowed".to_owned(),
                        "not allowed".to_owned(),
                    ));
                }
                let name = (NETWORKS.iter())
                    .find(|(listed, _)| *listed == code)
                    .map_or("Home Mobile", |(_, name)| name);
                registered(MODEM_3GPP, "OperatorName", name.to_variant());
                properties.set("OperatorName", name.to_variant());
                Ok(None)
            })
            .properties(
                SECOND_SIM_PATH,
                SIM_XML,
                &[
                    ("SimIdentifier", "8949000000000000002".to_variant()),
                    ("OperatorIdentifier", "26207".to_variant()),
                    ("OperatorName", "Second Mobile".to_variant()),
                ],
            )
            .object_with_properties(
                SIM_PATH,
                SIM_XML,
                &[
                    ("SimIdentifier", iccid.to_variant()),
                    ("OperatorIdentifier", code.to_variant()),
                    ("OperatorName", "Home Mobile".to_variant()),
                ],
                move |call, properties| {
                    let code = call.parameters.child_value(0);
                    let right = if call.method == "SendPuk" { PUK } else { PIN };
                    if code.str() == Some(right) {
                        if call.method == "EnablePin" {
                            let locked = call.parameters.child_value(1).get::<bool>();
                            let locked = u32::from(locked == Some(true));
                            locks(MODEM_3GPP, "EnabledFacilityLocks", locked.to_variant());
                            // Whoever follows the modem reads it again.
                            properties.set(
                                "SimIdentifier",
                                properties.get("SimIdentifier").expect("its number"),
                            );
                        }
                        Ok(None)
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
        self.set("UnlockRequired", if locked { 2u32 } else { 1 }.to_variant());
        self.set("State", if locked { 2i32 } else { 8 }.to_variant());
    }

    /// Sets a property of the modem, telling whoever follows it.
    pub fn set(&self, name: &str, value: Variant) {
        self.set_of(MODEM, name, value);
    }

    /// Sets a property of the modem's network, telling whoever follows it.
    pub fn set_network(&self, name: &str, value: Variant) {
        self.set_of(MODEM_3GPP, name, value);
    }

    fn set_of(&self, interface: &str, name: &str, value: Variant) {
        let changed = glib::VariantDict::new(None);
        changed.insert_value(name, &value);
        self.modem
            .lock()
            .expect("the modem")
            .entry(interface.to_owned())
            .or_default()
            .insert(name.to_owned(), value);
        self.service.emit(
            MODEM_PATH,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            Some(&Variant::tuple_from_iter([
                interface.to_variant(),
                changed.end(),
                Vec::<String>::new().to_variant(),
            ])),
        );
    }
}

fn networks() -> Vec<HashMap<String, Variant>> {
    NETWORKS
        .iter()
        .zip([(2u32, 1u32 << 14), (1, 1 << 5), (3, 1 << 14)])
        .map(|(&(code, name), (status, technology))| {
            HashMap::from([
                ("operator-code".to_owned(), code.to_variant()),
                ("operator-long".to_owned(), name.to_variant()),
                ("status".to_owned(), status.to_variant()),
                ("access-technology".to_owned(), technology.to_variant()),
            ])
        })
        .collect()
}
