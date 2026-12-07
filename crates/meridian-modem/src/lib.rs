//! Mobile modems as `ModemManager` tells of them on the system bus: how far
//! along each is, its SIM and what unlocks it, the network it is registered
//! on, how strong its signal is and the technology it reaches the network
//! over; what it can be told (the generations to use, the network to
//! register on, the SIM slot in use, a SIM's PIN); the access points
//! operators give out; and the connection `NetworkManager` keeps for a SIM.

mod connection;
mod modes;
mod providers;

use std::{
    cell::RefCell,
    collections::HashMap,
    pin::{Pin, pin},
    time::Duration,
};

use futures_util::{Stream, StreamExt, future::Either};
use meridian_loop::bus::{Properties, get};
use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection, Proxy,
    proxy::{CacheProperties, MethodFlags},
    zvariant::{DynamicType, OwnedObjectPath, Type},
};

pub use self::{
    connection::{Gsm, Settings},
    modes::{Generation, Modes},
    providers::{AccessPoint, access_points, installed_access_points},
};

const SERVICE: &str = "org.freedesktop.ModemManager1";
const PATH: &str = "/org/freedesktop/ModemManager1";
const MODEM: &str = "org.freedesktop.ModemManager1.Modem";
const MODEM_3GPP: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp";
const SIM: &str = "org.freedesktop.ModemManager1.Sim";

type Objects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;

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
    /// What it can be kept to, one for each generation, the newest first.
    pub modes: Vec<Modes>,
    /// The generations it may use now.
    pub mode: Option<Modes>,
    /// What each of its SIM slots holds, for a modem that tells of them.
    pub slots: Vec<Option<Sim>>,
    /// The place in `slots` of the one in use.
    pub slot: usize,
    /// Its own phone numbers, when the SIM tells them.
    pub numbers: Vec<String>,
    pub imei: String,
    /// Whether its SIM asks for the PIN each time it starts.
    pub pin_lock: bool,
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

#[derive(Debug, PartialEq)]
struct Found {
    modem: Modem,
    sim: Option<String>,
    slots: Vec<Option<String>>,
}

fn modems(objects: &Objects) -> Vec<Found> {
    // An empty slot is told as the root.
    let held = |sim: OwnedObjectPath| Some(sim.as_str().to_owned()).filter(|sim| sim != "/");
    let mut modems: Vec<Found> = objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let modem = interfaces.get(MODEM)?;
            let network = interfaces.get(MODEM_3GPP);
            let registration = network.and_then(|network| get::<u32>(network, "RegistrationState"));
            let of_network = |key: &str| network.and_then(|network| get::<String>(network, key));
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
                operator: of_network("OperatorName").unwrap_or_default(),
                sim: None,
                modes: modes::up_to(
                    &get::<Vec<(u32, u32)>>(modem, "SupportedModes").unwrap_or_default(),
                ),
                mode: get(modem, "CurrentModes").map(Modes::from_raw),
                slots: Vec::new(),
                // Counted from one, and none for a modem with one slot.
                slot: get::<u32>(modem, "PrimarySimSlot")
                    .and_then(|slot| usize::try_from(slot).ok())
                    .map_or(0, |slot| slot.saturating_sub(1)),
                numbers: get(modem, "OwnNumbers").unwrap_or_default(),
                imei: of_network("Imei")
                    .filter(|imei| !imei.is_empty())
                    .or_else(|| get(modem, "EquipmentIdentifier"))
                    .unwrap_or_default(),
                // `MMModem3gppFacility`'s SIM lock.
                pin_lock: network
                    .and_then(|network| get::<u32>(network, "EnabledFacilityLocks"))
                    .is_some_and(|locks| locks & 1 != 0),
            };
            Some(Found {
                modem: read,
                sim: get::<OwnedObjectPath>(modem, "Sim").and_then(held),
                slots: get::<Vec<OwnedObjectPath>>(modem, "SimSlots")
                    .unwrap_or_default()
                    .into_iter()
                    .map(held)
                    .collect(),
            })
        })
        .collect();
    modems.sort_by(|a, b| a.modem.path.cmp(&b.modem.path));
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

type Sims = RefCell<HashMap<String, Sim>>;

const ANSWER_WITHIN: Duration = Duration::from_secs(25);

async fn ask_within<R: DeserializeOwned + Type>(
    connection: &Connection,
    (path, interface): (&str, &str),
    method: &str,
    body: &(impl Serialize + DynamicType),
    within: Duration,
) -> zbus::Result<R> {
    let proxy: Proxy<'_> = zbus::proxy::Builder::new(connection)
        .destination(SERVICE)?
        .path(path)?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let calling = proxy.call_with_flags::<_, _, R>(method, MethodFlags::NoAutoStart.into(), body);
    let (calling, waiting) = (pin!(calling), pin!(async_io::Timer::after(within)));
    match futures_util::future::select(calling, waiting).await {
        Either::Left((reply, _)) => {
            reply?.ok_or_else(|| zbus::Error::Failure(format!("{method} gave no answer")))
        }
        Either::Right(_) => Err(zbus::Error::Failure(format!(
            "ModemManager did not answer {method} in time"
        ))),
    }
}

async fn ask<R: DeserializeOwned + Type>(
    connection: &Connection,
    at: (&str, &str),
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> zbus::Result<R> {
    ask_within(connection, at, method, body, ANSWER_WITHIN).await
}

async fn read_sim(connection: &Connection, path: &str) -> Option<Sim> {
    let read: zbus::Result<(Properties,)> = ask(
        connection,
        (path, "org.freedesktop.DBus.Properties"),
        "GetAll",
        &(SIM,),
    )
    .await;
    match read {
        Ok((properties,)) => Some(sim(path, &properties)),
        Err(error) => {
            tracing::debug!("the SIM at {path} is not read: {error}");
            None
        }
    }
}

async fn call_sim(
    connection: &Connection,
    sim: &str,
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> zbus::Result<()> {
    ask(connection, (sim, SIM), method, body).await
}

/// Unlocks the SIM at the path `sim` with its PIN.
///
/// # Errors
/// When the PIN is wrong, which costs a try, or the modem cannot be asked.
pub async fn send_pin(connection: &Connection, sim: &str, pin: &str) -> zbus::Result<()> {
    call_sim(connection, sim, "SendPin", &(pin,)).await
}

/// Unlocks the SIM at the path `sim` with its PUK, giving it `pin` as its
/// new PIN.
///
/// # Errors
/// When the PUK is wrong, which costs a try, or the modem cannot be asked.
pub async fn send_puk(
    connection: &Connection,
    sim: &str,
    puk: &str,
    pin: &str,
) -> zbus::Result<()> {
    call_sim(connection, sim, "SendPuk", &(puk, pin)).await
}

fn sim_complete(sim: &Sim) -> bool {
    !sim.iccid.is_empty() && !sim.operator_code.is_empty()
}

async fn sim_at(connection: &Connection, sims: &Sims, path: String) -> Option<Sim> {
    let kept = sims
        .borrow()
        .get(&path)
        .filter(|sim| sim_complete(sim))
        .cloned();
    if kept.is_some() {
        return kept;
    }
    let sim = read_sim(connection, &path).await;
    if let Some(sim) = &sim {
        sims.borrow_mut().insert(path, sim.clone());
    }
    sim
}

/// A network a modem found in reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    /// Its country and network codes, as one number.
    pub code: String,
    pub name: String,
    /// The fastest technology it was found over.
    pub technology: Option<Technology>,
    /// Whether it is the one the modem is registered on.
    pub current: bool,
    /// Whether the SIM is turned away by it.
    pub forbidden: bool,
}

fn networks(found: &[Properties]) -> Vec<Network> {
    let mut networks: Vec<Network> = Vec::new();
    for network in found {
        let text = |key: &str| get::<String>(network, key).filter(|text| !text.is_empty());
        let Some(code) = text("operator-code") else {
            continue;
        };
        // `MMModem3gppNetworkAvailability`.
        let status: u32 = get(network, "status").unwrap_or(0);
        let technology = Technology::fastest(get(network, "access-technology").unwrap_or(0));
        let rank = |technology: Option<Technology>| {
            TECHNOLOGIES
                .iter()
                .rev()
                .position(|&(_, listed)| Some(listed) == technology)
        };
        if let Some(seen) = networks.iter_mut().find(|seen| seen.code == code) {
            seen.current |= status == 2;
            seen.forbidden &= status == 3;
            if rank(technology) > rank(seen.technology) {
                seen.technology = technology;
            }
            continue;
        }
        networks.push(Network {
            name: text("operator-long")
                .or_else(|| text("operator-short"))
                .unwrap_or_else(|| code.clone()),
            code,
            technology,
            current: status == 2,
            forbidden: status == 3,
        });
    }
    networks.sort_by_cached_key(|network| {
        (
            !network.current,
            network.forbidden,
            network.name.to_lowercase(),
        )
    });
    networks
}

/// Has the modem at the path `modem` look for the networks in reach.
///
/// # Errors
/// When the modem cannot look now, as many cannot while they carry data.
pub async fn scan(connection: &Connection, modem: &str) -> zbus::Result<Vec<Network>> {
    // It goes through every band it has, which takes minutes on some.
    let (found,): (Vec<Properties>,) = ask_within(
        connection,
        (modem, MODEM_3GPP),
        "Scan",
        &(),
        Duration::from_mins(5),
    )
    .await?;
    Ok(networks(&found))
}

/// Registers the modem on the network with `code`, or on the one it finds
/// best itself for none.
///
/// # Errors
/// When the network turns the SIM away or the modem cannot be asked.
pub async fn register(connection: &Connection, modem: &str, code: &str) -> zbus::Result<()> {
    ask(connection, (modem, MODEM_3GPP), "Register", &(code,)).await
}

/// Keeps the modem to the generations of `kept_to`.
///
/// # Errors
/// When the modem refuses them or cannot be asked.
pub async fn set_modes(connection: &Connection, modem: &str, kept_to: Modes) -> zbus::Result<()> {
    ask(
        connection,
        (modem, MODEM),
        "SetCurrentModes",
        &(kept_to.raw(),),
    )
    .await
}

/// Has the modem use the SIM in its slot at the place `slot`; it starts
/// again to do so.
///
/// # Errors
/// When the modem cannot change slots or cannot be asked.
pub async fn use_slot(connection: &Connection, modem: &str, slot: usize) -> zbus::Result<()> {
    // Counted from one.
    let slot = u32::try_from(slot + 1).unwrap_or(u32::MAX);
    ask(connection, (modem, MODEM), "SetPrimarySimSlot", &(slot,)).await
}

/// Has the SIM at the path `sim` ask for its PIN each time it starts, or
/// no longer; either takes the PIN.
///
/// # Errors
/// When the PIN is wrong, which costs a try, or the modem cannot be asked.
pub async fn lock_with_pin(
    connection: &Connection,
    sim: &str,
    pin: &str,
    locked: bool,
) -> zbus::Result<()> {
    call_sim(connection, sim, "EnablePin", &(pin, locked)).await
}

/// Gives the SIM at the path `sim` the PIN `new` in place of `old`.
///
/// # Errors
/// When `old` is wrong, which costs a try, or the modem cannot be asked.
pub async fn change_pin(
    connection: &Connection,
    sim: &str,
    old: &str,
    new: &str,
) -> zbus::Result<()> {
    call_sim(connection, sim, "ChangePin", &(old, new)).await
}

fn invalidate_changed_locks(sims: &Sims, found: &[Found], previous: Option<&[Modem]>) {
    let Some(previous) = previous else {
        return;
    };
    let mut cached = sims.borrow_mut();
    for entry in found {
        let lock_changed = previous
            .iter()
            .find(|prior| prior.path == entry.modem.path)
            .is_some_and(|prior| prior.lock != entry.modem.lock);
        if !lock_changed {
            continue;
        }
        for path in entry.sim.iter().chain(entry.slots.iter().flatten()) {
            cached.remove(path);
        }
    }
}

async fn read_with(connection: &Connection, sims: &Sims, previous: Option<&[Modem]>) -> Vec<Modem> {
    let reply: zbus::Result<(Objects,)> = ask(
        connection,
        (PATH, "org.freedesktop.DBus.ObjectManager"),
        "GetManagedObjects",
        &(),
    )
    .await;
    let found = match reply {
        Ok((objects,)) => modems(&objects),
        Err(error) => {
            tracing::debug!("ModemManager's modems are not read: {error}");
            Vec::new()
        }
    };
    sims.borrow_mut().retain(|path, _| {
        found.iter().any(|found| {
            found
                .sim
                .iter()
                .chain(found.slots.iter().flatten())
                .any(|sim| sim == path)
        })
    });
    invalidate_changed_locks(sims, &found, previous);
    let mut read = Vec::new();
    for Found {
        mut modem,
        sim,
        slots,
    } in found
    {
        if let Some(path) = sim {
            modem.sim = sim_at(connection, sims, path).await;
        }
        for slot in slots {
            modem.slots.push(match slot {
                Some(path) => sim_at(connection, sims, path).await,
                None => None,
            });
        }
        read.push(modem);
    }
    read
}

/// The modems as they are now: none without `ModemManager`, which is never
/// started for the asking.
pub async fn read(connection: &Connection) -> Vec<Modem> {
    read_with(connection, &Sims::default(), None).await
}

enum Notice {
    Presence,
    Signal(String),
}

type Told = Pin<Box<dyn Stream<Item = Notice>>>;

fn invalidate_for_notice(sims: &Sims, notice: &Notice) {
    match notice {
        Notice::Presence => sims.borrow_mut().clear(),
        Notice::Signal(path) => {
            sims.borrow_mut().remove(path);
        }
    }
}

/// The modems each time they are other than last told: once they are read,
/// then as `ModemManager` comes and goes, and whatever it says changed while
/// it runs.
pub struct Changes {
    connection: Connection,
    told: Told,
    last: Option<Vec<Modem>>,
    sims: Sims,
}

/// Follows `ModemManager` over `connection`, which is to the system bus.
///
/// # Errors
/// When it cannot be listened to.
pub async fn follow(connection: &Connection) -> zbus::Result<Changes> {
    let said = meridian_loop::bus::signals_of(connection, SERVICE)
        .await?
        .filter_map(|signal| {
            let path = signal.header().path().and_then(|path| {
                let path = path.as_str();
                (path == PATH
                    || path
                        .strip_prefix(PATH)
                        .is_some_and(|rest| rest.starts_with('/')))
                .then(|| Notice::Signal(path.to_owned()))
            });
            std::future::ready(path)
        });
    let came_or_went = meridian_loop::bus::presence(connection, SERVICE)
        .await?
        .map(|_| Notice::Presence);
    Ok(Changes {
        connection: connection.clone(),
        told: Box::pin(futures_util::stream::select(came_or_went, said)),
        last: None,
        sims: Sims::default(),
    })
}

impl Changes {
    /// The modems once they are other than last told; none once the bus is
    /// gone.
    pub async fn next(&mut self) -> Option<Vec<Modem>> {
        loop {
            let notice = self.told.next().await?;
            invalidate_for_notice(&self.sims, &notice);
            // Read again from the start while more is told meanwhile.
            let modems = loop {
                let reading = pin!(read_with(
                    &self.connection,
                    &self.sims,
                    self.last.as_deref()
                ));
                match futures_util::future::select(reading, self.told.next()).await {
                    Either::Left((modems, _)) => break modems,
                    Either::Right((Some(notice), _)) => invalidate_for_notice(&self.sims, &notice),
                    Either::Right((None, _)) => return None,
                }
            };
            if self.last.as_ref() != Some(&modems) {
                self.last = Some(modems.clone());
                return Some(modems);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use meridian_loop::bus::owned;
    use zbus::zvariant::{ObjectPath, OwnedValue};

    fn object(
        path: &str,
        interfaces: &[(&str, &[(&str, OwnedValue)])],
    ) -> (OwnedObjectPath, HashMap<String, Properties>) {
        (
            OwnedObjectPath::try_from(path.to_owned()).expect("an object path"),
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

    fn path(path: &str) -> OwnedValue {
        owned(ObjectPath::try_from(path.to_owned()).expect("an object path"))
    }

    #[test]
    fn a_network_found_over_several_technologies_is_listed_once() {
        let found = |code: &str, name: &str, status: u32, technology: u32| -> Properties {
            [
                ("operator-code", owned(code)),
                ("operator-long", owned(name)),
                ("status", owned(status)),
                ("access-technology", owned(technology)),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect()
        };
        let listed = networks(&[
            found("26203", "Other Mobile", 3, 1 << 14),
            found("26202", "Near Mobile", 1, 1 << 5),
            found("26201", "Home Mobile", 1, 1 << 1),
            found("26201", "Home Mobile", 2, 1 << 14),
            found("26202", "", 1, 1 << 14),
        ]);
        let network = |code: &str, name: &str, current, forbidden| Network {
            code: code.to_owned(),
            name: name.to_owned(),
            technology: Some(Technology::Lte),
            current,
            forbidden,
        };
        assert_eq!(
            listed,
            [
                network("26201", "Home Mobile", true, false),
                network("26202", "Near Mobile", false, false),
                network("26203", "Other Mobile", false, true),
            ]
        );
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
                            ("State", owned(11i32)),
                            ("SignalQuality", owned((64u32, true))),
                            ("AccessTechnologies", owned(1u32 << 14)),
                            ("UnlockRequired", owned(1u32)),
                            (
                                "UnlockRetries",
                                owned(HashMap::from([(2u32, 3u32), (4, 10)])),
                            ),
                            ("Sim", path("/org/freedesktop/ModemManager1/SIM/3")),
                            (
                                "SimSlots",
                                owned(
                                    ["/", "/org/freedesktop/ModemManager1/SIM/3"]
                                        .map(|slot| {
                                            ObjectPath::try_from(slot).expect("an object path")
                                        })
                                        .to_vec(),
                                ),
                            ),
                            ("PrimarySimSlot", owned(2u32)),
                            ("SupportedModes", owned(vec![(4u32 | 8, 8u32), (4, 0)])),
                            ("CurrentModes", owned((4u32 | 8, 8u32))),
                            ("OwnNumbers", owned(vec!["+4915100000000"])),
                            ("EquipmentIdentifier", owned("490154203237518")),
                        ],
                    ),
                    (
                        MODEM_3GPP,
                        &[
                            ("RegistrationState", owned(5u32)),
                            ("OperatorName", owned("Far Mobile")),
                            ("EnabledFacilityLocks", owned(1u32 | 4)),
                        ],
                    ),
                ],
            ),
            object("/org/freedesktop/ModemManager1/Other", &[("other", &[])]),
        ]
        .into();
        assert_eq!(
            modems(&objects),
            [Found {
                modem: Modem {
                    path: "/org/freedesktop/ModemManager1/Modem/1".to_owned(),
                    state: State::Registered,
                    lock: Lock::None,
                    tries: None,
                    signal: 64,
                    technology: Some(Technology::Lte),
                    roaming: true,
                    operator: "Far Mobile".to_owned(),
                    sim: None,
                    modes: vec![Modes::from_raw((4 | 8, 8)), Modes::from_raw((4, 0))],
                    mode: Some(Modes::from_raw((4 | 8, 8))),
                    slots: Vec::new(),
                    slot: 1,
                    numbers: vec!["+4915100000000".to_owned()],
                    imei: "490154203237518".to_owned(),
                    pin_lock: true,
                },
                sim: Some("/org/freedesktop/ModemManager1/SIM/3".to_owned()),
                slots: vec![
                    None,
                    Some("/org/freedesktop/ModemManager1/SIM/3".to_owned())
                ],
            },]
        );
    }

    #[test]
    fn a_modem_without_a_sim_is_read_as_having_none() {
        let objects: Objects = [object(
            "/org/freedesktop/ModemManager1/Modem/0",
            &[(
                MODEM,
                &[
                    ("State", owned(-1i32)),
                    ("StateFailedReason", owned(2u32)),
                    ("UnlockRequired", owned(4u32)),
                    (
                        "UnlockRetries",
                        owned(HashMap::from([(2u32, 0u32), (4, 10)])),
                    ),
                    ("Sim", path("/")),
                ],
            )],
        )]
        .into();
        assert_eq!(
            modems(&objects),
            [Found {
                modem: Modem {
                    path: "/org/freedesktop/ModemManager1/Modem/0".to_owned(),
                    state: State::NoSim,
                    lock: Lock::Puk,
                    tries: Some(10),
                    ..Modem::default()
                },
                sim: None,
                slots: Vec::new(),
            }]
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
        .map(|(name, value)| (name.to_owned(), owned(value)))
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

    struct TestBus {
        address: String,
        daemon: std::process::Child,
        dir: std::path::PathBuf,
    }

    impl TestBus {
        fn start() -> Self {
            use std::{
                io::{BufRead, BufReader},
                process::{Command, Stdio},
                sync::atomic::{AtomicU64, Ordering},
            };

            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "meridian-modem-bus-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed),
            ));
            std::fs::create_dir_all(&dir).expect("create bus dir");
            let config = dir.join("bus.conf");
            std::fs::write(
                &config,
                format!(
                    "<busconfig><type>session</type><listen>unix:tmpdir={}</listen>\
                     <policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/>\
                     <allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
                    dir.display()
                ),
            )
            .expect("write bus config");
            let mut daemon = Command::new("dbus-daemon")
                .arg(format!("--config-file={}", config.display()))
                .args(["--nofork", "--nopidfile", "--print-address"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn dbus-daemon");
            let mut address = String::new();
            BufReader::new(daemon.stdout.take().expect("daemon stdout"))
                .read_line(&mut address)
                .expect("read bus address");
            Self {
                address: address.trim().to_owned(),
                daemon,
                dir,
            }
        }
    }

    impl Drop for TestBus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    struct FakeMmState {
        locked: bool,
        signal: u32,
        iccid: String,
        operator_code: String,
        operator_name: String,
        sim_reads: usize,
    }

    struct FakeObjectManager(std::sync::Arc<std::sync::Mutex<FakeMmState>>);

    #[zbus::interface(name = "org.freedesktop.DBus.ObjectManager")]
    impl FakeObjectManager {
        fn get_managed_objects(&self) -> Objects {
            let state = self.0.lock().expect("lock state");
            let (modem_state, lock) = if state.locked {
                (3i32, 2u32)
            } else {
                (11i32, 1u32)
            };
            [object(
                "/org/freedesktop/ModemManager1/Modem/0",
                &[
                    (
                        MODEM,
                        &[
                            ("State", owned(modem_state)),
                            ("SignalQuality", owned((state.signal, true))),
                            ("UnlockRequired", owned(lock)),
                            ("Sim", path("/org/freedesktop/ModemManager1/SIM/0")),
                        ],
                    ),
                    (MODEM_3GPP, &[("RegistrationState", owned(1u32))]),
                ],
            )]
            .into()
        }
    }

    struct FakeModem(std::sync::Arc<std::sync::Mutex<FakeMmState>>);

    #[zbus::interface(name = "org.freedesktop.ModemManager1.Modem")]
    impl FakeModem {
        #[zbus(property)]
        fn unlock_required(&self) -> u32 {
            if self.0.lock().expect("lock state").locked {
                2
            } else {
                1
            }
        }

        #[zbus(property)]
        fn signal_quality(&self) -> (u32, bool) {
            (self.0.lock().expect("lock state").signal, true)
        }
    }

    struct FakeSim(std::sync::Arc<std::sync::Mutex<FakeMmState>>);

    #[zbus::interface(name = "org.freedesktop.ModemManager1.Sim")]
    impl FakeSim {
        #[zbus(property)]
        fn sim_identifier(&self) -> String {
            let mut state = self.0.lock().expect("lock state");
            state.sim_reads += 1;
            state.iccid.clone()
        }

        #[zbus(property)]
        fn operator_identifier(&self) -> String {
            self.0.lock().expect("lock state").operator_code.clone()
        }

        #[zbus(property)]
        fn operator_name(&self) -> String {
            self.0.lock().expect("lock state").operator_name.clone()
        }

        async fn send_pin(
            &self,
            pin: &str,
            #[zbus(object_server)] server: &zbus::ObjectServer,
        ) -> zbus::fdo::Result<()> {
            assert_eq!(pin, "1234");
            {
                let mut state = self.0.lock().expect("lock state");
                state.locked = false;
                state.operator_code = "26201".to_owned();
                state.operator_name = "Home Mobile".to_owned();
            }
            let iface = server
                .interface::<_, FakeModem>("/org/freedesktop/ModemManager1/Modem/0")
                .await
                .expect("modem iface");
            iface
                .get()
                .await
                .unlock_required_changed(iface.signal_emitter())
                .await
                .expect("emit unlock");
            Ok(())
        }
    }

    async fn next_modems(changes: &mut Changes) -> Vec<Modem> {
        let next = pin!(changes.next());
        let timeout = pin!(async_io::Timer::after(Duration::from_secs(3)));
        match futures_util::future::select(next, timeout).await {
            Either::Left((Some(modems), _)) => modems,
            Either::Left((None, _)) => panic!("modem stream ended"),
            Either::Right(_) => panic!("timed out waiting for modem state"),
        }
    }

    async fn start_fake_mm(
        address: &str,
        state: &std::sync::Arc<std::sync::Mutex<FakeMmState>>,
    ) -> Connection {
        use std::sync::Arc;

        zbus::connection::Builder::address(address)
            .expect("server builder")
            .serve_at(PATH, FakeObjectManager(Arc::clone(state)))
            .expect("serve manager")
            .serve_at(
                "/org/freedesktop/ModemManager1/Modem/0",
                FakeModem(Arc::clone(state)),
            )
            .expect("serve modem")
            .serve_at(
                "/org/freedesktop/ModemManager1/SIM/0",
                FakeSim(Arc::clone(state)),
            )
            .expect("serve sim")
            .name(SERVICE)
            .expect("service name")
            .build()
            .await
            .expect("server connect")
    }

    #[test]
    fn sim_cache_refreshes_on_pin_unlock_and_sim_property_signal() {
        use std::sync::{Arc, Mutex};

        let bus = TestBus::start();
        let state = Arc::new(Mutex::new(FakeMmState {
            locked: true,
            signal: 40,
            iccid: "8949000000000000001".to_owned(),
            operator_code: String::new(),
            operator_name: String::new(),
            sim_reads: 0,
        }));
        async_io::block_on(async {
            let server = start_fake_mm(&bus.address, &state).await;
            let client = zbus::connection::Builder::address(bus.address.as_str())
                .expect("client builder")
                .build()
                .await
                .expect("client connect");
            let mut changes = follow(&client).await.expect("follow");

            let locked = next_modems(&mut changes).await;
            assert_eq!(locked[0].lock, Lock::Pin);
            assert_eq!(locked[0].sim.as_ref().expect("sim").operator_code, "");

            send_pin(&client, "/org/freedesktop/ModemManager1/SIM/0", "1234")
                .await
                .expect("send pin");
            let unlocked = next_modems(&mut changes).await;
            assert_eq!(unlocked[0].lock, Lock::None);
            let sim = unlocked[0].sim.as_ref().expect("unlocked sim");
            assert_eq!(sim.operator_code, "26201");
            assert_eq!(sim.operator, "Home Mobile");

            let reads_after_unlock = state.lock().expect("lock state").sim_reads;
            state.lock().expect("lock state").signal = 80;
            let modem_iface = server
                .object_server()
                .interface::<_, FakeModem>("/org/freedesktop/ModemManager1/Modem/0")
                .await
                .expect("modem iface");
            modem_iface
                .get()
                .await
                .signal_quality_changed(modem_iface.signal_emitter())
                .await
                .expect("emit signal");
            assert_eq!(next_modems(&mut changes).await[0].signal, 80);
            assert_eq!(
                state.lock().expect("lock state").sim_reads,
                reads_after_unlock
            );

            state.lock().expect("lock state").operator_name = "Carrier Plus".to_owned();
            let sim_iface = server
                .object_server()
                .interface::<_, FakeSim>("/org/freedesktop/ModemManager1/SIM/0")
                .await
                .expect("sim iface");
            sim_iface
                .get()
                .await
                .operator_name_changed(sim_iface.signal_emitter())
                .await
                .expect("emit sim property");
            let renamed = next_modems(&mut changes).await;
            assert_eq!(
                renamed[0].sim.as_ref().expect("renamed sim").operator,
                "Carrier Plus"
            );
        });
    }
}
