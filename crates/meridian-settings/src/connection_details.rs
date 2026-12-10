//! The details of a saved connection, a Wi-Fi network, a cable's or a VPN:
//! how it is in use now, if it is; joining it by itself, metered and, for
//! Wi-Fi, the private address, written back to it; a Wi-Fi network's
//! password, and a QR code a phone joins it from; and forgetting it.

use meridian_locale::tr;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
};

use meridian_toolkit::{
    Align, Image, Insets, View, Widget, WidgetInput, WidgetLayout, WidgetLook, column, combo_row,
    dialog, image, label, list_row, section, sections, switch_row,
};
use zbus::{Connection, zvariant::OwnedValue};

use meridian_services::nm::{
    ACCESS_POINT, ACTIVE, AP_PRIVACY, AP_SEC_KEY_MGMT_802_1X, AP_SEC_KEY_MGMT_PSK,
    AP_SEC_KEY_MGMT_SAE, CONNECTION, DEVICE, IP4_CONFIG, IP6_CONFIG, SERVICE, WIRED,
};

use crate::{
    applets::flat_button,
    bus::{self, Properties, get, owned, path_of},
    network::Nm,
    rows::{button_row, property_row},
    window::{Message as Shown, Ui},
};

const SECURITY: &str = "802-11-wireless-security";
const PRIVATE_ADDRESSES: [&str; 3] = ["permanent", "stable", "random"];
const WIDTH: f32 = 440.0;

type Settings = HashMap<String, Properties>;
type Edit = Box<dyn FnOnce(&mut Settings)>;

thread_local! {
    static EDITS: Rc<EditQueue> = Rc::default();
}

#[derive(Default)]
struct EditQueue {
    pending: RefCell<HashMap<String, VecDeque<Edit>>>,
    running: RefCell<HashSet<String>>,
}

impl EditQueue {
    fn enqueue<F, Fut>(self: &Rc<Self>, path: String, edit: Edit, apply: F)
    where
        F: Fn(String, Vec<Edit>) -> Fut + 'static,
        Fut: Future<Output = ()> + 'static,
    {
        self.pending
            .borrow_mut()
            .entry(path.clone())
            .or_default()
            .push_back(edit);
        if !self.running.borrow_mut().insert(path.clone()) {
            return;
        }
        let queue = Rc::clone(self);
        meridian_loop::spawn(async move {
            loop {
                let batch: Vec<Edit> = queue
                    .pending
                    .borrow_mut()
                    .remove(&path)
                    .map(|edits| edits.into_iter().collect())
                    .unwrap_or_default();
                if batch.is_empty() {
                    queue.running.borrow_mut().remove(&path);
                    return;
                }
                apply(path.clone(), batch).await;
            }
        });
    }
}

async fn apply_edits(connection: &Connection, path: &str, edits: Vec<Edit>) {
    let mut settings = saved(connection, path).await;
    if settings.is_empty() {
        return;
    }
    for edit in edits {
        edit(&mut settings);
    }
    if let Err(error) = connection
        .call_method(
            Some(SERVICE),
            path,
            Some(CONNECTION),
            "Update",
            &(settings,),
        )
        .await
    {
        tracing::warn!("{CONNECTION}.Update failed: {error}");
    }
}

/// Where a connection is in use now, to read how from.
#[derive(Clone)]
pub enum InUse {
    /// Wi-Fi, on the device, through the access point.
    Wifi { device: String, point: String },
    /// A cable, a phone or a modem, on the device.
    Device { device: String },
    /// A VPN, by its active connection.
    Vpn { active: String },
}

/// The connection as it is in use now.
pub struct Joined {
    addresses: Vec<String>,
    router: String,
    dns: Vec<String>,
    speed: Option<u32>,
    point: Option<Point>,
}

struct Point {
    strength: u8,
    frequency: u32,
    security: String,
}

enum Password {
    Unasked,
    Shown(String),
    Kept,
}

impl From<Option<String>> for Password {
    fn from(password: Option<String>) -> Self {
        password.map_or(Self::Kept, Self::Shown)
    }
}

/// What the details of the connection saved at a path, by that path, are
/// told; a page shown opens them and tells them the rest, closing them
/// once `update` is false.
#[derive(Clone)]
pub enum Message {
    /// The details of the connection saved at a path, called this, in use
    /// so if it is, opened.
    Open(String, String, Option<InUse>),
    Read(String, Rc<Settings>, Option<Rc<Joined>>),
    Autoconnect(String, bool),
    Metered(String, bool),
    PrivateAddress(String, usize),
    Reveal(String),
    Password(String, Option<String>),
    Share(String),
    Shared(String, Option<String>),
    CloseShare(String),
    Forget(String),
    Close(String),
}

/// The details of the connection saved at `path`, called `title`, shown
/// once they are read.
pub struct Details {
    nm: Rc<Nm>,
    path: String,
    title: String,
    settings: Option<Settings>,
    joined: Option<Rc<Joined>>,
    password: Password,
    shared: Option<(Image, f32)>,
}

impl Details {
    /// What a page holding `details` makes of `message`: details opened
    /// while it is `shown`, told the rest, and closed as they say.
    pub fn told(
        details: &mut Option<Self>,
        shown: bool,
        nm: &Rc<Nm>,
        ui: &Ui,
        sender: &meridian_toolkit::Sender<Shown>,
        message: &Shown,
    ) {
        match message {
            Shown::Details(Message::Open(path, title, in_use)) if shown => {
                *details = Some(Self::open(nm, sender, path, title, in_use.clone()));
            }
            Shown::Details(message) => {
                if let Some(open) = details
                    && !open.update(ui, sender, message)
                {
                    *details = None;
                }
            }
            Shown::Escape => {
                if let Some(open) = details
                    && !open.escape()
                {
                    *details = None;
                }
            }
            _ => {}
        }
    }

    fn open(
        nm: &Rc<Nm>,
        sender: &meridian_toolkit::Sender<Shown>,
        path: &str,
        title: &str,
        in_use: Option<InUse>,
    ) -> Self {
        if let Some(connection) = nm.connection() {
            let (sender, path) = (sender.clone(), path.to_owned());
            meridian_loop::spawn(async move {
                let settings = saved(&connection, &path).await;
                let joined = match in_use {
                    Some(in_use) => Some(Rc::new(joined_now(&connection, &in_use).await)),
                    None => None,
                };
                sender.send(Shown::Details(Message::Read(
                    path,
                    Rc::new(settings),
                    joined,
                )));
            });
        }
        Self {
            nm: Rc::clone(nm),
            path: path.to_owned(),
            title: title.to_owned(),
            settings: None,
            joined: None,
            password: Password::Unasked,
            shared: None,
        }
    }

    fn value<T: TryFrom<OwnedValue>>(&self, setting: &str, key: &str) -> Option<T> {
        get(self.settings.as_ref()?.get(setting)?, key)
    }

    fn wifi(&self) -> bool {
        self.value::<String>("connection", "type").as_deref() == Some("802-11-wireless")
    }

    fn ssid(&self) -> String {
        self.value::<Vec<u8>>("802-11-wireless", "ssid")
            .map(|ssid| String::from_utf8_lossy(&ssid).into_owned())
            .unwrap_or_default()
    }

    /// Takes what is told it; false once it is to close.
    pub fn update(
        &mut self,
        ui: &Ui,
        sender: &meridian_toolkit::Sender<Shown>,
        message: &Message,
    ) -> bool {
        let path = match message {
            Message::Open(path, ..)
            | Message::Read(path, ..)
            | Message::Autoconnect(path, _)
            | Message::Metered(path, _)
            | Message::PrivateAddress(path, _)
            | Message::Reveal(path)
            | Message::Password(path, _)
            | Message::Share(path)
            | Message::Shared(path, _)
            | Message::CloseShare(path)
            | Message::Forget(path)
            | Message::Close(path) => path,
        };
        if *path != self.path {
            return true;
        }
        match message {
            Message::Open(..) => {}
            Message::Read(_, settings, joined) => {
                self.settings = Some((**settings).clone());
                self.joined.clone_from(joined);
            }
            &Message::Autoconnect(_, on) => {
                self.edit(move |settings| {
                    put(settings, "connection", "autoconnect", owned(on));
                });
            }
            &Message::Metered(_, metered) => {
                // Metered, or left for NetworkManager to guess.
                let metered = i32::from(metered);
                self.edit(move |settings| {
                    put(settings, "connection", "metered", owned(metered));
                });
            }
            &Message::PrivateAddress(_, at) => {
                if let Some(chosen) = PRIVATE_ADDRESSES.get(at) {
                    self.edit(move |settings| {
                        put(
                            settings,
                            "802-11-wireless",
                            "assigned-mac-address",
                            owned(*chosen),
                        );
                    });
                }
            }
            Message::Reveal(_) => self.ask_password(sender, false),
            Message::Password(_, password) => self.password = Password::from(password.clone()),
            Message::Share(_) => self.ask_password(sender, true),
            Message::Shared(_, password) => {
                self.password = Password::from(password.clone());
                let code = password
                    .as_ref()
                    .and_then(|password| qr_code(&join_code(&self.ssid(), password)));
                self.shared = code.and_then(|(side, pixels)| {
                    let image = ui
                        .display()?
                        .image_from_pixels(side, side, side * 4, &pixels)?;
                    Some((image, side as f32))
                });
            }
            Message::CloseShare(_) => self.shared = None,
            Message::Forget(_) => {
                self.nm.call(&self.path, CONNECTION, "Delete", ());
                return false;
            }
            Message::Close(_) => return false,
        }
        true
    }

    /// Escape pressed over it: the QR code closes, or the details do,
    /// false then.
    pub fn escape(&mut self) -> bool {
        self.shared.take().is_some()
    }

    fn edit(&mut self, change: impl Fn(&mut Settings) + 'static) {
        if let Some(settings) = &mut self.settings {
            change(settings);
        }
        let Some(connection) = self.nm.connection() else {
            return;
        };
        let path = self.path.clone();
        EDITS.with(|queue| {
            queue.enqueue(path, Box::new(change), move |path, edits| {
                let connection = connection.clone();
                async move {
                    apply_edits(&connection, &path, edits).await;
                }
            });
        });
    }

    fn ask_password(&self, sender: &meridian_toolkit::Sender<Shown>, share: bool) {
        let Some(connection) = self.nm.connection() else {
            return;
        };
        let (sender, path) = (sender.clone(), self.path.clone());
        meridian_loop::spawn(async move {
            let secrets = connection
                .call_method(
                    Some(SERVICE),
                    path.as_str(),
                    Some(CONNECTION),
                    "GetSecrets",
                    &(SECURITY,),
                )
                .await
                .and_then(|reply| reply.body().deserialize::<(Settings,)>());
            let password = match secrets {
                Ok((secrets,)) => secrets
                    .get(SECURITY)
                    .and_then(|security| get::<String>(security, "psk")),
                Err(error) => {
                    tracing::warn!("NetworkManager kept the password: {error}");
                    None
                }
            };
            sender.send(Shown::Details(if share {
                Message::Shared(path, password)
            } else {
                Message::Password(path, password)
            }));
        });
    }

    /// The dialog, once the details are read.
    pub fn view(&self, ui: &Ui) -> Option<View<Shown>> {
        self.settings.as_ref()?;
        if let Some((code, side)) = &self.shared {
            return Some(self.share_dialog(code, *side));
        }
        let wifi = self.wifi();
        let mut groups: Vec<View<_>> = Vec::new();
        if let Some(joined) = &self.joined
            && let Some(section) = Self::joined_section(joined)
        {
            groups.push(section);
        }
        groups.push(self.joining_section(wifi));
        let key_management = self.value::<String>(SECURITY, "key-mgmt");
        if wifi && matches!(key_management.as_deref(), Some("wpa-psk" | "sae")) {
            groups.push(self.password_section());
        }
        let forget = if wifi {
            tr!("forget-this-network")
        } else {
            tr!("remove-this-connection")
        };
        groups.push(
            View::from(meridian_toolkit::button(forget).large().destructive())
                .on_press(self.message(Message::Forget))
                .align(Align::Center, Align::Center)
                .key("forget"),
        );
        Some(
            dialog(
                self.title.clone(),
                self.message(Message::Close),
                sections(groups)
                    .scrolled()
                    .max_content_size(ui.dialog_room()),
            )
            .width(WIDTH)
            .into(),
        )
    }

    fn message(&self, message: fn(String) -> Message) -> Shown {
        Shown::Details(message(self.path.clone()))
    }

    fn share_dialog(&self, code: &Image, side: f32) -> View<Shown> {
        let content = column![
            image(code)
                .min_size(side, side)
                .align(Align::Center, Align::Center),
            label(tr!("scan-with-a-phones-camera-to"))
                .opacity(meridian_toolkit::style::DIM)
                .centered(),
        ]
        .spacing(12.0)
        .margin(Insets {
            top: 12.0,
            right: 24.0,
            bottom: 24.0,
            left: 24.0,
        });
        dialog(self.ssid(), self.message(Message::CloseShare), content)
            .width(0.0)
            .into()
    }

    fn joined_section(joined: &Joined) -> Option<View<Shown>> {
        let property = |title: String, value: String| {
            (!value.is_empty()).then(|| property_row(title.clone(), value).key(title))
        };
        let mut rows: Vec<View<Shown>> = [
            property(tr!("ip-address"), joined.addresses.join("\n")),
            property(tr!("router"), joined.router.clone()),
            property(tr!("dns"), joined.dns.join("\n")),
            joined.speed.filter(|&speed| speed > 0).and_then(|speed| {
                property(tr!("speed"), tr!("speed-mb-s", speed = &speed.to_string()))
            }),
        ]
        .into_iter()
        .flatten()
        .collect();
        if let Some(point) = &joined.point {
            rows.extend(
                [
                    property(tr!("signal"), format!("{}%", point.strength)),
                    property(tr!("band"), band(point.frequency)),
                    property(tr!("security"), point.security.clone()),
                ]
                .into_iter()
                .flatten(),
            );
        }
        (!rows.is_empty()).then(|| section("").rows(rows).key("joined").into())
    }

    fn joining_section(&self, wifi: bool) -> View<Shown> {
        let path = self.path.clone();
        let autoconnect = self
            .value::<bool>("connection", "autoconnect")
            .unwrap_or(true);
        let metered = self.value::<i32>("connection", "metered") == Some(1);
        let mut rows: Vec<View<_>> = vec![
            switch_row(
                if wifi {
                    tr!("join-automatically")
                } else {
                    tr!("connect-automatically")
                },
                autoconnect,
                Shown::Details(Message::Autoconnect(path.clone(), !autoconnect)),
            )
            .key("autoconnect")
            .into(),
            switch_row(
                tr!("metered"),
                metered,
                Shown::Details(Message::Metered(path.clone(), !metered)),
            )
            .subtitle(tr!("apps-hold-back-on-large-downloads"))
            .key("metered")
            .into(),
        ];
        if wifi {
            let address = self.value::<String>("802-11-wireless", "assigned-mac-address");
            let chosen = PRIVATE_ADDRESSES
                .iter()
                .position(|choice| Some(*choice) == address.as_deref())
                .unwrap_or(0);
            rows.push(
                combo_row(
                    tr!("private-address"),
                    &[tr!("off"), tr!("fixed"), tr!("rotating")],
                    chosen,
                    move |at| Shown::Details(Message::PrivateAddress(path.clone(), at)),
                )
                .subtitle(tr!("what-this-computer-is-known-as"))
                .key("private-address")
                .into(),
            );
        }
        section("").rows(rows).key("joining").into()
    }

    fn password_section(&self) -> View<Shown> {
        let (shown, reveal) = match &self.password {
            Password::Unasked => (String::new(), true),
            Password::Shown(password) => (password.clone(), false),
            Password::Kept => (tr!("not-available"), false),
        };
        let mut suffixes = Vec::new();
        if reveal {
            suffixes.push(
                flat_button(None, Some(tr!("show")), "", self.message(Message::Reveal))
                    .key("reveal"),
            );
        }
        section("")
            .rows([
                list_row(tr!("password"))
                    .subtitle(shown)
                    .suffixes(suffixes)
                    .key("password")
                    .into(),
                button_row(tr!("share-with-a-phone"), self.message(Message::Share)).key("share"),
            ])
            .key("password")
            .into()
    }
}

fn put(settings: &mut Settings, setting: &str, key: &str, value: OwnedValue) {
    settings
        .entry(setting.to_owned())
        .or_default()
        .insert(key.to_owned(), value);
}

async fn saved(connection: &Connection, path: &str) -> Settings {
    connection
        .call_method(Some(SERVICE), path, Some(CONNECTION), "GetSettings", &())
        .await
        .and_then(|reply| reply.body().deserialize::<(Settings,)>())
        .map(|(settings,)| settings)
        .unwrap_or_default()
}

async fn joined_now(connection: &Connection, in_use: &InUse) -> Joined {
    let properties = |path: String, interface| async move {
        bus::properties(connection, SERVICE, &path, interface).await
    };
    // A device's addresses, or a VPN's own.
    let (configs, speed, point) = match in_use {
        InUse::Wifi { device, point } => (
            properties(device.clone(), DEVICE).await,
            None,
            Some(properties(point.clone(), ACCESS_POINT).await),
        ),
        InUse::Device { device } => (
            properties(device.clone(), DEVICE).await,
            get(&properties(device.clone(), WIRED).await, "Speed"),
            None,
        ),
        InUse::Vpn { active } => (properties(active.clone(), ACTIVE).await, None, None),
    };
    let ip4 = properties(path_of(&configs, "Ip4Config"), IP4_CONFIG).await;
    let ip6 = properties(path_of(&configs, "Ip6Config"), IP6_CONFIG).await;
    let listed = |config: &Properties, key: &str| -> Vec<String> {
        get::<Vec<Properties>>(config, key)
            .unwrap_or_default()
            .iter()
            .filter_map(|entry| get::<String>(entry, "address"))
            .collect()
    };
    Joined {
        addresses: [listed(&ip4, "AddressData"), listed(&ip6, "AddressData")].concat(),
        router: get::<String>(&ip4, "Gateway")
            .filter(|router| !router.is_empty())
            .or_else(|| get(&ip6, "Gateway"))
            .unwrap_or_default(),
        dns: [
            listed(&ip4, "NameserverData"),
            listed(&ip6, "NameserverData"),
        ]
        .concat(),
        speed,
        point: point.map(|point| {
            let flag = |key: &str| get::<u32>(&point, key).unwrap_or(0);
            Point {
                strength: get(&point, "Strength").unwrap_or(0),
                frequency: get(&point, "Frequency").unwrap_or(0),
                security: security(flag("Flags"), flag("WpaFlags"), flag("RsnFlags")),
            }
        }),
    }
}

fn security(flags: u32, wpa: u32, rsn: u32) -> String {
    if rsn & AP_SEC_KEY_MGMT_SAE != 0 {
        tr!("wpa3-personal")
    } else if (rsn | wpa) & AP_SEC_KEY_MGMT_802_1X != 0 {
        tr!("enterprise")
    } else if rsn & AP_SEC_KEY_MGMT_PSK != 0 {
        tr!("wpa2-personal")
    } else if wpa & AP_SEC_KEY_MGMT_PSK != 0 {
        tr!("wpa-personal")
    } else if flags & AP_PRIVACY != 0 {
        "WEP".to_owned()
    } else {
        tr!("none")
    }
}

fn band(frequency: u32) -> String {
    let band = match frequency {
        2400..2500 => "2.4",
        4900..5900 => "5",
        5925..=7125 => "6",
        _ => return tr!("unknown"),
    };
    tr!("band-ghz", band = band)
}

fn join_code(ssid: &str, password: &str) -> String {
    let escaped = |text: &str| {
        text.chars().fold(String::new(), |mut escaped, character| {
            if matches!(character, '\\' | ';' | ',' | ':' | '"') {
                escaped.push('\\');
            }
            escaped.push(character);
            escaped
        })
    };
    format!("WIFI:T:WPA;S:{};P:{};;", escaped(ssid), escaped(password))
}

fn qr_code(text: &str) -> Option<(u32, Vec<u8>)> {
    const SCALE: usize = 5;
    const MARGIN: usize = 4;
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let modules = code.width();
    let side = (modules + 2 * MARGIN) * SCALE;
    let mut pixels = vec![255u8; side * side * 4];
    for (index, color) in code.to_colors().iter().enumerate() {
        if *color != qrcode::Color::Dark {
            continue;
        }
        let (column, row) = (index % modules + MARGIN, index / modules + MARGIN);
        for y in row * SCALE..(row + 1) * SCALE {
            for x in column * SCALE..(column + 1) * SCALE {
                let at = (y * side + x) * 4;
                pixels[at..at + 3].fill(0);
            }
        }
    }
    Some((u32::try_from(side).ok()?, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_join_code_escapes_the_marks_it_is_made_of() {
        assert_eq!(
            join_code("Café; \"Home\"", "a:b,c\\d"),
            r#"WIFI:T:WPA;S:Café\; \"Home\";P:a\:b\,c\\d;;"#
        );
    }

    #[test]
    fn the_security_offered_is_the_strongest() {
        assert_eq!(security(1, 0, 0x400 | 0x100), tr!("wpa3-personal"));
        assert_eq!(security(1, 0x100, 0x100), tr!("wpa2-personal"));
        assert_eq!(security(1, 0, 0), "WEP");
    }

    #[test]
    fn the_band_follows_the_frequency() {
        assert_eq!(band(2437), tr!("band-ghz", band = "2.4"));
        assert_eq!(band(5180), tr!("band-ghz", band = "5"));
        assert_eq!(band(6115), tr!("band-ghz", band = "6"));
    }

    struct FakeStore {
        stored: std::cell::RefCell<Settings>,
        in_flight: std::cell::Cell<usize>,
        max_in_flight: std::cell::Cell<usize>,
    }

    impl FakeStore {
        async fn apply(self: Rc<Self>, edits: Vec<Edit>, on_read: Option<Box<dyn FnOnce()>>) {
            let active = self.in_flight.get() + 1;
            self.in_flight.set(active);
            self.max_in_flight.set(self.max_in_flight.get().max(active));
            let mut snapshot = self.stored.borrow().clone();
            meridian_loop::yield_now().await;
            if let Some(on_read) = on_read {
                on_read();
            }
            for edit in edits {
                edit(&mut snapshot);
            }
            meridian_loop::yield_now().await;
            *self.stored.borrow_mut() = snapshot;
            self.in_flight.set(self.in_flight.get() - 1);
        }
    }

    #[test]
    fn overlapping_connection_edits_preserve_all_changes() {
        let mut running = meridian_loop::Loop::new().expect("a loop");
        let mut initial = Settings::new();
        put(&mut initial, "connection", "autoconnect", owned(true));
        put(&mut initial, "connection", "metered", owned(0i32));
        let store = Rc::new(FakeStore {
            stored: std::cell::RefCell::new(initial),
            in_flight: std::cell::Cell::new(0),
            max_in_flight: std::cell::Cell::new(0),
        });
        let queue = Rc::new(EditQueue::default());
        let path = "/org/freedesktop/NetworkManager/Settings/1".to_owned();
        let mid_flight_sent = Rc::new(std::cell::Cell::new(false));

        let enqueue_one = |edit: Edit| {
            let store = Rc::clone(&store);
            let queue_for_hook = Rc::clone(&queue);
            let sent = Rc::clone(&mid_flight_sent);
            queue.enqueue(path.clone(), edit, move |path, edits| {
                let store_for_hook = Rc::clone(&store);
                let queue_for_hook = Rc::clone(&queue_for_hook);
                let hook = (!sent.replace(true)).then(|| {
                    Box::new(move || {
                        let store_inner = Rc::clone(&store_for_hook);
                        queue_for_hook.enqueue(
                            path,
                            Box::new(|settings| {
                                put(
                                    settings,
                                    "802-11-wireless",
                                    "assigned-mac-address",
                                    owned("random"),
                                );
                            }),
                            move |_, edits| Rc::clone(&store_inner).apply(edits, None),
                        );
                    }) as Box<dyn FnOnce()>
                });
                Rc::clone(&store).apply(edits, hook)
            });
        };

        enqueue_one(Box::new(|settings| {
            put(settings, "connection", "autoconnect", owned(false));
        }));
        enqueue_one(Box::new(|settings| {
            put(settings, "connection", "metered", owned(1i32));
        }));

        let _ = running.settle();
        let saved = store.stored.borrow();
        let connection = saved.get("connection").expect("connection section");
        assert_eq!(get::<bool>(connection, "autoconnect"), Some(false));
        assert_eq!(get::<i32>(connection, "metered"), Some(1));
        let wireless = saved.get("802-11-wireless").expect("wireless section");
        assert_eq!(
            get::<String>(wireless, "assigned-mac-address").as_deref(),
            Some("random")
        );
        assert_eq!(store.max_in_flight.get(), 1);
    }
}
