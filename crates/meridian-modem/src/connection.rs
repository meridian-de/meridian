//! The connection `NetworkManager` keeps for a SIM's mobile data.

use std::collections::HashMap;

use glib::variant::ToVariant;

use crate::{AccessPoint, Properties, Sim, get};

/// A saved connection's settings, as `NetworkManager` gives and takes them.
pub type Settings = HashMap<String, Properties>;

/// A connection over a modem saved in `NetworkManager`.
#[derive(Debug, Clone, PartialEq)]
pub struct Gsm {
    pub path: String,
    pub settings: Settings,
}

impl Gsm {
    /// The connections over a modem among those `saved`, each by its path.
    pub fn among(saved: &[(String, Settings)]) -> Vec<Self> {
        saved
            .iter()
            .filter(|(_, settings)| {
                (settings.get("connection"))
                    .and_then(|about| get::<String>(about, "type"))
                    .is_some_and(|kind| kind == "gsm")
            })
            .map(|(path, settings)| Self {
                path: path.clone(),
                settings: settings.clone(),
            })
            .collect()
    }

    /// Of `saved`, the connection for the SIM numbered `iccid`: the one made
    /// for it, else the first made for no SIM in particular.
    pub fn for_sim<'a>(saved: &'a [Self], iccid: Option<&str>) -> Option<&'a Self> {
        let iccid = iccid.filter(|iccid| !iccid.is_empty());
        saved
            .iter()
            .find(|gsm| iccid.is_some() && gsm.sim().as_deref() == iccid)
            .or_else(|| saved.iter().find(|gsm| gsm.sim().is_none()))
    }

    /// The settings of a connection for `sim` to `point`: coming up by
    /// itself, never on another operator's network, and for that SIM alone.
    /// It is named after the operator, or `unnamed` when neither tells one.
    pub fn settings_for(sim: &Sim, point: &AccessPoint, unnamed: &str) -> Settings {
        let name = [point.operator.as_str(), sim.operator.as_str(), unnamed]
            .into_iter()
            .find(|name| !name.is_empty())
            .unwrap_or_default();
        let mut gsm = Properties::from([
            ("home-only".to_owned(), true.to_variant()),
            ("sim-id".to_owned(), sim.iccid.to_variant()),
        ]);
        reach(&mut gsm, point);
        HashMap::from([
            (
                "connection".to_owned(),
                Properties::from([
                    ("id".to_owned(), name.to_variant()),
                    ("type".to_owned(), "gsm".to_variant()),
                    ("uuid".to_owned(), uuid()),
                    ("autoconnect".to_owned(), true.to_variant()),
                ]),
            ),
            ("gsm".to_owned(), gsm),
        ])
    }

    /// Its settings as those of a connection of its own to `point`, to take
    /// its place: `Update` would keep a password the access point before
    /// had for one that has none.
    pub fn moved_to(&self, point: &AccessPoint) -> Settings {
        let mut settings = self.settings.clone();
        settings
            .entry("connection".to_owned())
            .or_default()
            .insert("uuid".to_owned(), uuid());
        reach(settings.entry("gsm".to_owned()).or_default(), point);
        settings
    }

    fn flag(&self, group: &str, key: &str) -> Option<bool> {
        get(self.settings.get(group)?, key)
    }

    fn text(&self, key: &str) -> String {
        (self.settings.get("gsm"))
            .and_then(|gsm| get(gsm, key))
            .unwrap_or_default()
    }

    /// Whether it comes up by itself, which is what switches mobile data:
    /// taking the device down alone lasts only until `NetworkManager`
    /// starts again.
    pub fn comes_up(&self) -> bool {
        self.flag("connection", "autoconnect").unwrap_or(true)
    }

    pub fn roams(&self) -> bool {
        !self.flag("gsm", "home-only").unwrap_or(false)
    }

    /// The number of the SIM it is for, when it is for one only.
    pub fn sim(&self) -> Option<String> {
        Some(self.text("sim-id")).filter(|sim| !sim.is_empty())
    }

    /// The name of the access point it goes through.
    pub fn apn(&self) -> String {
        self.text("apn")
    }

    pub fn username(&self) -> String {
        self.text("username")
    }

    /// The code of the network it is kept to, when it is kept to one.
    pub fn network(&self) -> Option<String> {
        Some(self.text("network-id")).filter(|network| !network.is_empty())
    }

    /// Its settings with one changed, or taken out for none, as `Update`
    /// takes them. Its secrets are not among them, and `NetworkManager`
    /// keeps those it has.
    pub fn with(&self, group: &str, key: &str, value: Option<glib::Variant>) -> glib::Variant {
        let mut settings = self.settings.clone();
        let changed = settings.entry(group.to_owned()).or_default();
        match value {
            Some(value) => changed.insert(key.to_owned(), value),
            None => changed.remove(key),
        };
        (settings,).to_variant()
    }
}

fn uuid() -> glib::Variant {
    glib::uuid_string_random().as_str().to_variant()
}

fn reach(gsm: &mut Properties, point: &AccessPoint) {
    gsm.insert("apn".to_owned(), point.apn.to_variant());
    for (key, value) in [("username", &point.username), ("password", &point.password)] {
        if value.is_empty() {
            gsm.remove(key);
        } else {
            gsm.insert(key.to_owned(), value.to_variant());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gsm(path: &str, sim: Option<&str>) -> Gsm {
        let about: Properties = sim
            .map(|sim| ("sim-id".to_owned(), sim.to_variant()))
            .into_iter()
            .collect();
        Gsm {
            path: path.to_owned(),
            settings: HashMap::from([("gsm".to_owned(), about)]),
        }
    }

    fn home() -> (Sim, AccessPoint) {
        let sim = Sim {
            iccid: "1".to_owned(),
            operator: "Lodger".to_owned(),
            ..Sim::default()
        };
        let point = AccessPoint {
            operator: "Home Mobile".to_owned(),
            apn: "internet.home".to_owned(),
            username: "home".to_owned(),
            password: "word".to_owned(),
            ..AccessPoint::default()
        };
        (sim, point)
    }

    #[test]
    fn a_sim_takes_the_connection_made_for_it_before_one_for_any() {
        let saved = [
            gsm("any", None),
            gsm("other", Some("2")),
            gsm("own", Some("1")),
        ];
        let chosen = |iccid| Gsm::for_sim(&saved, iccid).map(|gsm| gsm.path.as_str());
        assert_eq!(chosen(Some("1")), Some("own"));
        assert_eq!(chosen(Some("3")), Some("any"));
        assert_eq!(chosen(None), Some("any"));
        assert_eq!(chosen(Some("")), Some("any"));
        assert_eq!(
            Gsm::for_sim(&saved[1..], Some("3")).map(|gsm| &gsm.path),
            None
        );
    }

    #[test]
    fn only_connections_over_a_modem_are_taken_from_those_saved() {
        let of = |kind: &str| -> Settings {
            HashMap::from([(
                "connection".to_owned(),
                Properties::from([("type".to_owned(), kind.to_variant())]),
            )])
        };
        let saved = [
            ("wifi".to_owned(), of("802-11-wireless")),
            ("mobile".to_owned(), of("gsm")),
            ("none".to_owned(), Settings::new()),
        ];
        let found: Vec<String> = (Gsm::among(&saved).into_iter())
            .map(|gsm| gsm.path)
            .collect();
        assert_eq!(found, ["mobile"]);
    }

    #[test]
    fn a_connection_comes_up_by_itself_and_roams_unless_it_says_otherwise() {
        let plain = gsm("plain", None);
        assert!(plain.comes_up() && plain.roams());
        let (changed,) = plain
            .with("connection", "autoconnect", Some(false.to_variant()))
            .get::<(Settings,)>()
            .expect("settings");
        let kept = Gsm {
            path: String::new(),
            settings: changed,
        };
        assert!(!kept.comes_up() && kept.roams());
        let (changed,) = kept
            .with("gsm", "home-only", Some(true.to_variant()))
            .get::<(Settings,)>()
            .expect("settings");
        assert_eq!(get::<bool>(&changed["gsm"], "home-only"), Some(true));
        assert_eq!(
            get::<bool>(&changed["connection"], "autoconnect"),
            Some(false)
        );
    }

    #[test]
    fn a_connection_is_kept_to_a_network_until_that_is_taken_out() {
        let plain = gsm("plain", None);
        assert_eq!(plain.network(), None);
        let (changed,) = plain
            .with("gsm", "network-id", Some("26202".to_variant()))
            .get::<(Settings,)>()
            .expect("settings");
        let kept = Gsm {
            path: String::new(),
            settings: changed,
        };
        assert_eq!(kept.network().as_deref(), Some("26202"));
        let (changed,) = kept
            .with("gsm", "network-id", None)
            .get::<(Settings,)>()
            .expect("settings");
        assert!(!changed["gsm"].contains_key("network-id"));
    }

    #[test]
    fn a_connection_made_for_a_sim_is_its_alone_and_stays_at_home() {
        let (sim, point) = home();
        let made = Gsm {
            path: String::new(),
            settings: Gsm::settings_for(&sim, &point, "Mobile Data"),
        };
        assert!(made.comes_up() && !made.roams());
        assert_eq!(made.sim().as_deref(), Some("1"));
        let text = |group: &str, key: &str| get::<String>(&made.settings[group], key);
        assert_eq!(text("connection", "id").as_deref(), Some("Home Mobile"));
        assert_eq!(text("connection", "type").as_deref(), Some("gsm"));
        assert_eq!(made.apn(), "internet.home");
        assert_eq!(made.username(), "home");
        assert_eq!(text("gsm", "password").as_deref(), Some("word"));
        assert_eq!(text("connection", "uuid").map(|uuid| uuid.len()), Some(36));
        let unnamed = Gsm::settings_for(&Sim::default(), &AccessPoint::default(), "Mobile Data");
        assert_eq!(
            get::<String>(&unnamed["connection"], "id").as_deref(),
            Some("Mobile Data")
        );
    }

    #[test]
    fn a_connection_moved_to_an_access_point_without_a_password_has_none() {
        let (sim, point) = home();
        let made = Gsm {
            path: String::new(),
            settings: Gsm::settings_for(&sim, &point, ""),
        };
        let plain = AccessPoint {
            apn: "web".to_owned(),
            ..AccessPoint::default()
        };
        let moved = Gsm {
            path: String::new(),
            settings: made.moved_to(&plain),
        };
        assert_eq!(moved.apn(), "web");
        assert_eq!(moved.username(), "");
        assert!(!moved.settings["gsm"].contains_key("password"));
        assert_eq!(moved.sim().as_deref(), Some("1"));
        assert!(!moved.roams());
        assert_ne!(
            moved.settings["connection"]["uuid"],
            made.settings["connection"]["uuid"]
        );
    }
}
