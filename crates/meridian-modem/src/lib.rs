//! Mobile modems as `ModemManager` tells of them on the system bus: how far
//! along each is, the network it is registered on, how strong its signal is
//! and the technology it reaches the network over.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
};

use glib::variant::ObjectPath;

const SERVICE: &str = "org.freedesktop.ModemManager1";
const PATH: &str = "/org/freedesktop/ModemManager1";
const MODEM: &str = "org.freedesktop.ModemManager1.Modem";
const MODEM_3GPP: &str = "org.freedesktop.ModemManager1.Modem.Modem3gpp";

type Properties = HashMap<String, glib::Variant>;
type Objects = HashMap<ObjectPath, HashMap<String, Properties>>;

/// How far along a modem is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
    /// It cannot be used: without a SIM, broken, or still starting.
    #[default]
    Unusable,
    /// Its SIM waits for a PIN or a PUK.
    Locked,
    /// Its radio is off.
    Off,
    /// On, and on no network yet.
    Searching,
    Registered,
}

impl State {
    fn from_raw(state: i32) -> Self {
        match state {
            2 => Self::Locked,
            3..=5 => Self::Off,
            6 | 7 => Self::Searching,
            8..=11 => Self::Registered,
            _ => Self::Unusable,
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
    /// How strong the signal is, in percent.
    pub signal: u8,
    pub technology: Option<Technology>,
    /// Whether the network it is registered on is another operator's.
    pub roaming: bool,
    /// The network it is registered on, by name.
    pub operator: String,
}

fn get<T: glib::variant::FromVariant>(properties: &Properties, key: &str) -> Option<T> {
    properties.get(key)?.get()
}

fn modems(objects: &Objects) -> Vec<Modem> {
    let mut modems: Vec<Modem> = objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let modem = interfaces.get(MODEM)?;
            let network = interfaces.get(MODEM_3GPP);
            let registration = network.and_then(|network| get::<u32>(network, "RegistrationState"));
            Some(Modem {
                path: path.as_str().to_owned(),
                state: State::from_raw(get(modem, "State").unwrap_or(0)),
                signal: get::<(u32, bool)>(modem, "SignalQuality").map_or(0, |(signal, _)| {
                    u8::try_from(signal.min(100)).unwrap_or(100)
                }),
                technology: Technology::fastest(get(modem, "AccessTechnologies").unwrap_or(0)),
                // `MMModem3gppRegistrationState`'s roaming ones.
                roaming: matches!(registration, Some(5 | 7 | 10)),
                operator: network
                    .and_then(|network| get(network, "OperatorName"))
                    .unwrap_or_default(),
            })
        })
        .collect();
    modems.sort_by(|a, b| a.path.cmp(&b.path));
    modems
}

/// The modems as they are now: none without `ModemManager`, which is never
/// started for the asking.
pub async fn read(connection: &gio::DBusConnection) -> Vec<Modem> {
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
    match reply {
        Ok(reply) => reply
            .get::<(Objects,)>()
            .map(|(objects,)| modems(&objects))
            .unwrap_or_default(),
        Err(error) => {
            tracing::debug!("ModemManager's modems are not read: {error}");
            Vec::new()
        }
    }
}

/// Follows `ModemManager`, telling of its modems once they are read and each
/// time they are other than last told: as it comes and goes, and whatever it
/// says changed while it runs.
pub struct Watch {
    connection: gio::DBusConnection,
    changed: Box<dyn Fn(Vec<Modem>)>,
    told: RefCell<Option<Vec<Modem>>>,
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
            let modems = read(&connection).await;
            let Some(watch) = weak.upgrade() else {
                return;
            };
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
    use glib::variant::ToVariant;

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
                &[(MODEM, &[("State", (-1i32).to_variant())])],
            ),
            object("/org/freedesktop/ModemManager1/Other", &[("other", &[])]),
        ]
        .into();
        assert_eq!(
            modems(&objects),
            [
                Modem {
                    path: "/org/freedesktop/ModemManager1/Modem/0".to_owned(),
                    ..Modem::default()
                },
                Modem {
                    path: "/org/freedesktop/ModemManager1/Modem/1".to_owned(),
                    state: State::Registered,
                    signal: 64,
                    technology: Some(Technology::Lte),
                    roaming: true,
                    operator: "Far Mobile".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn a_modem_is_as_far_along_as_its_state_says() {
        let states = [-1, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11].map(State::from_raw);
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
