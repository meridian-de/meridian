//! Mobile modems as `ModemManager` tells of them on the system bus: how far
//! along each is, its SIM and what unlocks it, the network it is registered
//! on, how strong its signal is and the technology it reaches the network
//! over; the access points operators give out; and the connection
//! `NetworkManager` keeps for a SIM.

mod connection;
mod providers;

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

use glib::variant::{ObjectPath, ToVariant};

pub use self::{
    connection::{Gsm, Settings},
    providers::{AccessPoint, access_points, installed_access_points},
};

const SERVICE: &str = "org.freedesktop.ModemManager1";
const PATH: &str = "/org/freedesktop/ModemManager1";
const MODEM: &str = "org.freedesktop.ModemManager1.Modem";
const MODEM_3GPP: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp";
const SIM: &str = "org.freedesktop.ModemManager1.Sim";

type Properties = HashMap<String, glib::Variant>;
type Objects = HashMap<ObjectPath, HashMap<String, Properties>>;

/// How far along a modem is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
    /// It cannot be used: broken, or still starting.
    #[default]
    Unusable,
    NoSim,
    /// Its SIM waits for a PIN or a PUK.
    Locked,
    /// Its radio is off.
    Off,
    /// On, and on no network yet.
    Searching,
    Registered,
}

impl State {
    fn from_raw(state: i32, failed: u32) -> Self {
        match state {
            // The SIM missing, or an eSIM with nothing on it.
            -1 if matches!(failed, 2 | 5) => Self::NoSim,
            2 => Self::Locked,
            3..=5 => Self::Off,
            6 | 7 => Self::Searching,
            8..=11 => Self::Registered,
            _ => Self::Unusable,
        }
    }
}

/// What a modem waits for before its SIM can be used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Lock {
    #[default]
    None,
    Pin,
    /// The SIM's PUK, after too many wrong PINs.
    Puk,
    /// A code other than the SIM's own, as a modem tied to one operator
    /// asks for.
    Other,
}

impl Lock {
    fn from_raw(lock: u32) -> Self {
        match lock {
            0 | 1 => Self::None,
            2 => Self::Pin,
            4 => Self::Puk,
            _ => Self::Other,
        }
    }
}

/// What a modem reaches its network over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Technology {
    Gsm,
    Gprs,
    Edge,
    Umts,
    Hsdpa,
    Hsupa,
    Hspa,
    HspaPlus,
    Cdma1x,
    Evdo,
    Lte,
    LteM,
    NbIot,
    Nr5g,
}

const TECHNOLOGIES: [(u32, Technology); 16] = [
    (1 << 15, Technology::Nr5g),
    (1 << 14, Technology::Lte),
    (1 << 16, Technology::LteM),
    (1 << 17, Technology::NbIot),
    (1 << 9, Technology::HspaPlus),
    (1 << 8, Technology::Hspa),
    (1 << 7, Technology::Hsupa),
    (1 << 6, Technology::Hsdpa),
    (1 << 13, Technology::Evdo),
    (1 << 12, Technology::Evdo),
    (1 << 11, Technology::Evdo),
    (1 << 5, Technology::Umts),
    (1 << 10, Technology::Cdma1x),
    (1 << 4, Technology::Edge),
    (1 << 3, Technology::Gprs),
    (1 << 2 | 1 << 1, Technology::Gsm),
];

impl Technology {
    fn fastest(technologies: u32) -> Option<Self> {
        TECHNOLOGIES
            .iter()
            .find(|(bits, _)| technologies & bits != 0)
            .map(|&(_, technology)| technology)
    }

    /// The few letters that stand for it beside the signal's bars.
    pub fn letters(self) -> &'static str {
        match self {
            Self::Gsm | Self::Gprs => "G",
            Self::Edge => "E",
            Self::Umts | Self::Evdo => "3G",
            Self::Hsdpa | Self::Hsupa | Self::Hspa => "H",
            Self::HspaPlus => "H+",
            Self::Cdma1x => "1X",
            Self::Lte | Self::LteM | Self::NbIot => "LTE",
            Self::Nr5g => "5G",
        }
    }

    /// Its own name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Gsm => "GSM",
            Self::Gprs => "GPRS",
            Self::Edge => "EDGE",
            Self::Umts => "UMTS",
            Self::Hsdpa => "HSDPA",
            Self::Hsupa => "HSUPA",
            Self::Hspa => "HSPA",
            Self::HspaPlus => "HSPA+",
            Self::Cdma1x => "CDMA 1x",
            Self::Evdo => "EV-DO",
            Self::Lte => "LTE",
            Self::LteM => "LTE-M",
            Self::NbIot => "NB-IoT",
            Self::Nr5g => "5G",
        }
    }
}

/// A modem as it is now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Modem {
    /// Its object's path, which `NetworkManager` gives its device as `Udi`.
    pub path: String,
    pub state: State,
    pub lock: Lock,
    /// How many tries are left at what `lock` waits for, when the modem
    /// tells.
    pub tries: Option<u32>,
    /// How strong the signal is, in percent.
    pub signal: u8,
    pub technology: Option<Technology>,
    /// Whether the network it is registered on is another operator's.
    pub roaming: bool,
    /// The network it is registered on, by name.
    pub operator: String,
    /// The SIM in use, once it is read.
    pub sim: Option<Sim>,
}

/// A SIM card, or an eSIM's profile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sim {
    pub path: String,
    /// The number of the card itself, which nothing else has.
    pub iccid: String,
    /// Its operator's country and network codes, as one number.
    pub operator_code: String,
    pub operator: String,
}

fn get<T: glib::variant::FromVariant>(properties: &Properties, key: &str) -> Option<T> {
    properties.get(key)?.get()
}

fn modems(objects: &Objects) -> Vec<(Modem, Option<String>)> {
    let mut modems: Vec<(Modem, Option<String>)> = objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let modem = interfaces.get(MODEM)?;
            let network = interfaces.get(MODEM_3GPP);
            let registration = network.and_then(|network| get::<u32>(network, "RegistrationState"));
            let sim = get::<ObjectPath>(modem, "Sim")
                .map(|sim| sim.as_str().to_owned())
                .filter(|sim| sim != "/");
            let lock: u32 = get(modem, "UnlockRequired").unwrap_or(0);
            let read = Modem {
                path: path.as_str().to_owned(),
                lock: Lock::from_raw(lock),
                tries: get::<HashMap<u32, u32>>(modem, "UnlockRetries")
                    .and_then(|tries| tries.get(&lock).copied()),
                state: State::from_raw(
                    get(modem, "State").unwrap_or(0),
                    get(modem, "StateFailedReason").unwrap_or(0),
                ),
                signal: get::<(u32, bool)>(modem, "SignalQuality").map_or(0, |(signal, _)| {
                    u8::try_from(signal.min(100)).unwrap_or(100)
                }),
                technology: Technology::fastest(get(modem, "AccessTechnologies").unwrap_or(0)),
                // `MMModem3gppRegistrationState`'s roaming ones.
                roaming: matches!(registration, Some(5 | 7 | 10)),
                operator: network
                    .and_then(|network| get(network, "OperatorName"))
                    .unwrap_or_default(),
                sim: None,
            };
            Some((read, sim))
        })
        .collect();
    modems.sort_by(|(a, _), (b, _)| a.path.cmp(&b.path));
    modems
}

fn sim(path: &str, properties: &Properties) -> Sim {
    let text = |key: &str| get::<String>(properties, key).unwrap_or_default();
    Sim {
        path: path.to_owned(),
        iccid: text("SimIdentifier"),
        operator_code: text("OperatorIdentifier"),
        operator: text("OperatorName"),
    }
}

/// The SIMs read so far, by their paths. One at a path stays as it is until
/// it is taken out, so each is read once.
type Sims = RefCell<HashMap<String, Sim>>;

async fn read_sim(connection: &gio::DBusConnection, path: &str) -> Option<Sim> {
    let reply = connection
        .call_future(
            Some(SERVICE),
            path,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&(SIM,).to_variant()),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            -1,
        )
        .await;
    match reply {
        Ok(reply) => reply
            .get::<(Properties,)>()
            .map(|(properties,)| sim(path, &properties)),
        Err(error) => {
            tracing::debug!("the SIM at {path} is not read: {error}");
            None
        }
    }
}

async fn call_sim(
    connection: &gio::DBusConnection,
    sim: &str,
    method: &str,
    parameters: glib::Variant,
) -> Result<(), glib::Error> {
    connection
        .call_future(
            Some(SERVICE),
            sim,
            SIM,
            method,
            Some(&parameters),
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            -1,
        )
        .await
        .map(drop)
}

/// Unlocks the SIM at the path `sim` with its PIN.
///
/// # Errors
/// When the PIN is wrong, which costs a try, or the modem cannot be asked.
pub async fn send_pin(
    connection: &gio::DBusConnection,
    sim: &str,
    pin: &str,
) -> Result<(), glib::Error> {
    call_sim(connection, sim, "SendPin", (pin,).to_variant()).await
}

/// Unlocks the SIM at the path `sim` with its PUK, giving it `pin` as its
/// new PIN.
///
/// # Errors
/// When the PUK is wrong, which costs a try, or the modem cannot be asked.
pub async fn send_puk(
    connection: &gio::DBusConnection,
    sim: &str,
    puk: &str,
    pin: &str,
) -> Result<(), glib::Error> {
    call_sim(connection, sim, "SendPuk", (puk, pin).to_variant()).await
}

async fn read_with(connection: &gio::DBusConnection, sims: &Sims) -> Vec<Modem> {
    let reply = connection
        .call_future(
            Some(SERVICE),
            PATH,
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
            None,
            None,
            gio::DBusCallFlags::NO_AUTO_START,
            -1,
        )
        .await;
    let found = match reply {
        Ok(reply) => reply
            .get::<(Objects,)>()
            .map(|(objects,)| modems(&objects))
            .unwrap_or_default(),
        Err(error) => {
            tracing::debug!("ModemManager's modems are not read: {error}");
            Vec::new()
        }
    };
    sims.borrow_mut()
        .retain(|path, _| found.iter().any(|(_, sim)| sim.as_ref() == Some(path)));
    let mut read = Vec::new();
    for (mut modem, path) in found {
        if let Some(path) = path {
            let kept = sims.borrow().get(&path).cloned();
            modem.sim = if kept.is_some() {
                kept
            } else {
                let sim = read_sim(connection, &path).await;
                if let Some(sim) = &sim {
                    sims.borrow_mut().insert(path, sim.clone());
                }
                sim
            };
        }
        read.push(modem);
    }
    read
}

/// The modems as they are now: none without `ModemManager`, which is never
/// started for the asking.
pub async fn read(connection: &gio::DBusConnection) -> Vec<Modem> {
    read_with(connection, &Sims::default()).await
}

/// Follows `ModemManager`, telling of its modems once they are read and each
/// time they are other than last told: as it comes and goes, and whatever it
/// says changed while it runs.
pub struct Watch {
    connection: gio::DBusConnection,
    changed: Box<dyn Fn(Vec<Modem>)>,
    told: RefCell<Option<Vec<Modem>>>,
    sims: Sims,
    reading: RefCell<Option<glib::JoinHandle<()>>>,
    following: RefCell<Option<gio::SignalSubscription>>,
    unwatch: RefCell<Option<Box<dyn FnOnce()>>>,
}

impl Watch {
    /// Follows it over `connection`, which is to the system bus.
    pub fn start(
        connection: &gio::DBusConnection,
        changed: impl Fn(Vec<Modem>) + 'static,
    ) -> Rc<Self> {
        let watch = Rc::new(Self {
            connection: connection.clone(),
            changed: Box::new(changed),
            told: RefCell::default(),
            sims: Sims::default(),
            reading: RefCell::default(),
            following: RefCell::default(),
            unwatch: RefCell::default(),
        });
        let read = |weak: Weak<Self>| {
            move || {
                if let Some(watch) = weak.upgrade() {
                    watch.read();
                }
            }
        };
        let told = read(Rc::downgrade(&watch));
        watch.following.replace(Some(connection.subscribe_to_signal(
            Some(SERVICE),
            None,
            None,
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |_| told(),
        )));
        let (appeared, vanished) = (read(Rc::downgrade(&watch)), read(Rc::downgrade(&watch)));
        let id = gio::bus_watch_name_on_connection(
            connection,
            SERVICE,
            gio::BusNameWatcherFlags::NONE,
            move |_, _, _| appeared(),
            move |_, _| vanished(),
        );
        watch
            .unwatch
            .replace(Some(Box::new(move || gio::bus_unwatch_name(id))));
        watch
    }

    fn read(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let connection = self.connection.clone();
        let reading = glib::spawn_future_local(async move {
            let Some(watch) = weak.upgrade() else {
                return;
            };
            let modems = read_with(&connection, &watch.sims).await;
            if watch.told.borrow().as_ref() != Some(&modems) {
                watch.told.replace(Some(modems.clone()));
                (watch.changed)(modems);
            }
        });
        if let Some(earlier) = self.reading.replace(Some(reading)) {
            earlier.abort();
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(reading) = self.reading.take() {
            reading.abort();
        }
        if let Some(unwatch) = self.unwatch.take() {
            unwatch();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(
        path: &str,
        interfaces: &[(&str, &[(&str, glib::Variant)])],
    ) -> (ObjectPath, HashMap<String, Properties>) {
        (
            ObjectPath::try_from(path.to_owned()).expect("an object path"),
            interfaces
                .iter()
                .map(|(interface, properties)| {
                    (
                        (*interface).to_owned(),
                        properties
                            .iter()
                            .map(|(name, value)| ((*name).to_owned(), value.clone()))
                            .collect(),
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn the_fastest_technology_a_modem_tells_of_is_the_one_named() {
        let named = |bits: u32| Technology::fastest(bits).map(Technology::letters);
        assert_eq!(named(0), None);
        assert_eq!(named(1 << 1), Some("G"));
        assert_eq!(named(1 << 3 | 1 << 4), Some("E"));
        assert_eq!(named(1 << 5), Some("3G"));
        assert_eq!(named(1 << 5 | 1 << 6 | 1 << 7), Some("H"));
        assert_eq!(named(1 << 8 | 1 << 9), Some("H+"));
        assert_eq!(named(1 << 10), Some("1X"));
        assert_eq!(named(1 << 10 | 1 << 12), Some("3G"));
        assert_eq!(named(1 << 9 | 1 << 14), Some("LTE"));
        assert_eq!(named(1 << 14 | 1 << 15), Some("5G"));
        assert_eq!(
            Technology::fastest(1 << 6 | 1 << 7).map(Technology::name),
            Some("HSUPA")
        );
    }

    #[test]
    fn a_modem_is_read_with_its_network() {
        let objects: Objects = [
            object(
                "/org/freedesktop/ModemManager1/Modem/1",
                &[
                    (
                        MODEM,
                        &[
                            ("State", 11i32.to_variant()),
                            ("SignalQuality", (64u32, true).to_variant()),
                            ("AccessTechnologies", (1u32 << 14).to_variant()),
                            ("UnlockRequired", 1u32.to_variant()),
                            (
                                "UnlockRetries",
                                HashMap::from([(2u32, 3u32), (4, 10)]).to_variant(),
                            ),
                            (
                                "Sim",
                                ObjectPath::try_from("/org/freedesktop/ModemManager1/SIM/3")
                                    .expect("an object path")
                                    .to_variant(),
                            ),
                        ],
                    ),
                    (
                        MODEM_3GPP,
                        &[
                            ("RegistrationState", 5u32.to_variant()),
                            ("OperatorName", "Far Mobile".to_variant()),
                        ],
                    ),
                ],
            ),
            object(
                "/org/freedesktop/ModemManager1/Modem/0",
                &[(
                    MODEM,
                    &[
                        ("State", (-1i32).to_variant()),
                        ("StateFailedReason", 2u32.to_variant()),
                        ("UnlockRequired", 4u32.to_variant()),
                        (
                            "UnlockRetries",
                            HashMap::from([(2u32, 0u32), (4, 10)]).to_variant(),
                        ),
                        (
                            "Sim",
                            ObjectPath::try_from("/")
                                .expect("an object path")
                                .to_variant(),
                        ),
                    ],
                )],
            ),
            object("/org/freedesktop/ModemManager1/Other", &[("other", &[])]),
        ]
        .into();
        assert_eq!(
            modems(&objects),
            [
                (
                    Modem {
                        path: "/org/freedesktop/ModemManager1/Modem/0".to_owned(),
                        state: State::NoSim,
                        lock: Lock::Puk,
                        tries: Some(10),
                        ..Modem::default()
                    },
                    None
                ),
                (
                    Modem {
                        path: "/org/freedesktop/ModemManager1/Modem/1".to_owned(),
                        state: State::Registered,
                        lock: Lock::None,
                        tries: None,
                        signal: 64,
                        technology: Some(Technology::Lte),
                        roaming: true,
                        operator: "Far Mobile".to_owned(),
                        sim: None,
                    },
                    Some("/org/freedesktop/ModemManager1/SIM/3".to_owned())
                ),
            ]
        );
    }

    #[test]
    fn a_sim_is_read_with_its_operator() {
        let properties: Properties = [
            ("SimIdentifier", "8949000000000000001"),
            ("OperatorIdentifier", "26201"),
            ("OperatorName", "Home Mobile"),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_variant()))
        .collect();
        assert_eq!(
            sim("/sim", &properties),
            Sim {
                path: "/sim".to_owned(),
                iccid: "8949000000000000001".to_owned(),
                operator_code: "26201".to_owned(),
                operator: "Home Mobile".to_owned(),
            }
        );
    }

    #[test]
    fn a_modem_is_as_far_along_as_its_state_says() {
        let states =
            [-1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11].map(|state| State::from_raw(state, 0));
        assert_eq!(State::from_raw(-1, 2), State::NoSim);
        assert_eq!(State::from_raw(-1, 3), State::Unusable);
        assert_eq!(
            states,
            [
                State::Unusable,
                State::Unusable,
                State::Unusable,
                State::Locked,
                State::Off,
                State::Off,
                State::Off,
                State::Searching,
                State::Searching,
                State::Registered,
                State::Registered,
                State::Registered,
                State::Registered,
            ]
        );
    }
}
