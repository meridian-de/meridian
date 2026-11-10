//! `ModemManager` on the system bus with one modem, for testing what shows
//! a modem's signal and its network.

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
/// The number of the modem's SIM.
pub const ICCID: &str = "8949000000000000001";
const MODEM: &str = "org.freedesktop.ModemManager1.Modem";
const MODEM_3GPP: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp";
/// The PIN and the PUK of the modem's SIM.
pub const PIN: &str = "1234";
pub const PUK: &str = "12345678";
const SIM_XML: &str = r#"<node><interface name="org.freedesktop.ModemManager1.Sim">
  <method name="SendPin"><arg type="s" direction="in"/></method>
  <method name="SendPuk"><arg type="s" direction="in"/><arg type="s" direction="in"/></method>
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
                ]),
            ),
        ])));
        let managed = Arc::clone(&modem);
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
            .object_with_properties(
                SIM_PATH,
                SIM_XML,
                &[
                    ("SimIdentifier", iccid.to_variant()),
                    ("OperatorIdentifier", code.to_variant()),
                    ("OperatorName", "Home Mobile".to_variant()),
                ],
                |call, _| {
                    let code = call.parameters.child_value(0);
                    let right = if call.method == "SendPuk" { PUK } else { PIN };
                    if code.str() == Some(right) {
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
