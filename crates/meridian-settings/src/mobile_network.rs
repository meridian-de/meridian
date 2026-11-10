//! Mobile Network: mobile data and roaming for the SIM in use, the kinds of
//! network the modem may use, its operator and access point, the SIM's
//! PIN, and what the modem tells of itself. The modem is `ModemManager`'s;
//! mobile data is the connection `NetworkManager` keeps for the SIM.

mod access_points;
mod pin;

use std::{future::Future, rc::Rc};

use gio::prelude::*;
use glib::variant::ObjectPath;
use meridian_i18n::{gettext, gettext_f};
use meridian_modem::{AccessPoint, Generation, Gsm, Modem, Network, State};
use meridian_toolkit::{
    Align, Secret, Sender, View, action_row, boxed_list, combo_row, dialog, entry, entry_row, icon,
    label, preferences_group, preferences_page, row, secret_entry, spinner, style::Style,
    switch_row,
};

use self::{access_points::AccessPoints, pin::Pins};
use crate::{
    bus::{self, object_path},
    network::{ACTIVATED, CONNECTION, DEVICE, MANAGER, Nm, PATH, SERVICE, SETTINGS, SETTINGS_PATH},
    rows::{self, SUFFIX_SPACING, button_row, property_row},
    window::{Asked, Message as Shown, Page, Ui},
};

/// The page's name, as other programs open it.
pub const NAME: &str = "mobile-network";
const DIALOG_WIDTH: f32 = 420.0;
const MODES_ROW: &str = "mobile:modes";
const SIM_ROW: &str = "mobile:sim";

#[derive(Clone)]
pub enum Message {
    /// The page was made or the modems changed: what goes by the SIM is
    /// read for the one there is.
    Read,
    Data(bool),
    Roaming,
    /// One of the kinds of network the modem can be kept to, by its place.
    Modes(usize),
    /// The SIM slot to use, by its place.
    Slot(usize),
    /// The networks in reach are asked for.
    Operators,
    /// What the scan of this count found, or none when the modem could not
    /// look.
    Scanned(u64, Option<Rc<[Network]>>),
    /// The network to register on, by its code and name: none for the one
    /// the modem chooses.
    Operator(Option<(String, String)>),
    /// The modem registered as asked, on the network of this code.
    Registered(Option<String>),
    Points(access_points::Message),
    Pin(pin::Message),
    Close,
}

fn told(message: Message) -> Shown {
    Shown::MobileNetwork(message)
}

enum Scan {
    Looking,
    Found(Rc<[Network]>),
    Failed,
}

struct MobileNetwork {
    sender: Sender<Shown>,
    nm: Rc<Nm>,
    points: AccessPoints,
    pins: Pins,
    operators: Option<Scan>,
    scans: u64,
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    sender.send(told(Message::Read));
    Box::new(MobileNetwork {
        sender: sender.clone(),
        nm: Nm::follow(sender),
        points: AccessPoints::new(sender),
        pins: Pins::default(),
        operators: None,
        scans: 0,
    })
}

fn ask_modem(
    sender: &Sender<Shown>,
    (heading, body): (String, String),
    done: Option<Shown>,
    asked: impl Future<Output = Result<(), glib::Error>> + 'static,
) {
    let sender = sender.clone();
    glib::spawn_future_local(async move {
        match asked.await {
            Ok(()) => {
                if let Some(done) = done {
                    sender.send(done);
                }
            }
            Err(error) => {
                tracing::warn!("the modem refused: {error}");
                sender.send(Shown::Ask(Rc::new(Asked::failure(heading, body))));
            }
        }
    });
}

fn focus_told(id: &'static str) -> impl Fn(bool) -> Shown {
    move |focus| {
        if focus {
            Shown::Draft(id.to_owned(), String::new())
        } else {
            Shown::Undraft(id.to_owned())
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "what the field shows and tells")]
fn text_field(
    ui: &Ui,
    style: &Style,
    id: &'static str,
    title: String,
    text: &str,
    edited: impl Fn(String) -> Shown + 'static,
    submitted: Shown,
    first: bool,
) -> View<Shown> {
    let field = entry(text)
        .on_input(edited)
        .on_submit(submitted)
        .on_focus(focus_told(id))
        .align(Align::Fill, Align::Center);
    let field = if first { field.take_focus(id) } else { field };
    entry_row(
        style,
        title,
        ui.draft(id).is_some(),
        text.is_empty(),
        field,
        [],
    )
    .key(id)
}

#[expect(clippy::too_many_arguments, reason = "what the field shows and tells")]
fn secret_field(
    ui: &Ui,
    style: &Style,
    id: &'static str,
    title: String,
    secret: &Secret,
    digits: bool,
    edited: impl Fn(Secret) -> Shown + 'static,
    submitted: Shown,
    first: bool,
) -> View<Shown> {
    let field = secret_entry(secret)
        .on_secret_input(edited)
        .on_submit(submitted)
        .on_focus(focus_told(id))
        .align(Align::Fill, Align::Center);
    let field = if digits { field.digits() } else { field };
    let field = if first { field.take_focus(id) } else { field };
    entry_row(
        style,
        title,
        ui.draft(id).is_some(),
        secret.is_empty(),
        field,
        [],
    )
    .key(id)
}

fn status(modem: &Modem) -> String {
    match modem.state {
        State::Unusable => gettext("The modem is not ready"),
        State::NoSim => gettext("No SIM"),
        State::Locked => gettext("The SIM is locked"),
        State::Off => gettext("The modem is off"),
        State::Searching => gettext("Searching for a network"),
        State::Registered => {
            let mut parts = Vec::new();
            if !modem.operator.is_empty() {
                parts.push(modem.operator.clone());
            }
            parts.extend(
                modem
                    .technology
                    .map(|technology| technology.name().to_owned()),
            );
            if modem.roaming {
                parts.push(gettext("Roaming"));
            }
            parts.join(" · ")
        }
    }
}

fn generation_name(generation: Option<Generation>) -> String {
    match generation {
        Some(Generation::Fifth) => "5G".to_owned(),
        Some(Generation::Fourth) => "LTE".to_owned(),
        Some(Generation::Third) => "3G".to_owned(),
        Some(Generation::Second) => "2G".to_owned(),
        None => gettext("Any"),
    }
}

fn opening_row(style: &Style, title: String, value: String, opened: Shown) -> View<Shown> {
    action_row(
        style,
        title,
        "",
        [],
        [row([
            label(value)
                .opacity(meridian_toolkit::style::DIM)
                .align(Align::Center, Align::Center),
            icon("go-next-symbolic", 16.0).align(Align::Center, Align::Center),
        ])
        .spacing(SUFFIX_SPACING)],
        Some(opened),
    )
}

impl MobileNetwork {
    fn modem<'a>(&self, ui: &'a Ui) -> Option<&'a Modem> {
        let snapshot = self.nm.snapshot.borrow();
        (ui.modems().iter())
            .find(|modem| {
                (snapshot.modem_device(&modem.path)).is_some_and(|(_, state)| state == ACTIVATED)
            })
            .or_else(|| ui.modems().first())
    }

    fn gsm(&self, modem: &Modem) -> Option<Gsm> {
        let sim = modem.sim.as_ref()?;
        Gsm::for_sim(&self.nm.snapshot.borrow().gsm, Some(&sim.iccid)).cloned()
    }

    fn device(&self, modem: &Modem) -> Option<(String, u32)> {
        (self.nm.snapshot.borrow().modem_device(&modem.path))
            .map(|(device, state)| (device.to_owned(), state))
    }

    fn set_data(&self, modem: &Modem, on: bool) {
        let Some(gsm) = self.gsm(modem) else {
            return;
        };
        self.nm.call(
            &gsm.path,
            CONNECTION,
            "Update",
            Some(gsm.with("connection", "autoconnect", Some(on.to_variant()))),
        );
        let Some((device, state)) = self.device(modem) else {
            return;
        };
        if !on {
            self.nm.call(&device, DEVICE, "Disconnect", None);
            return;
        }
        // Taken down by hand, a device brings nothing up by itself.
        self.nm
            .set(&device, DEVICE, "Autoconnect", true.to_variant());
        if state != ACTIVATED {
            let up = (
                object_path(&gsm.path),
                object_path(&device),
                object_path("/"),
            );
            self.nm
                .call(PATH, MANAGER, "ActivateConnection", Some(up.to_variant()));
        }
    }

    fn use_point(&self, modem: &Modem, point: &AccessPoint) {
        let (Some(connection), Some(sim)) = (self.nm.connection(), &modem.sim) else {
            return;
        };
        let before = self.gsm(modem);
        let settings = match &before {
            Some(before) => before.moved_to(point),
            None => Gsm::settings_for(sim, point, &gettext("Mobile Data")),
        };
        let comes_up = before.as_ref().is_none_or(Gsm::comes_up);
        let device = self.device(modem).map(|(device, _)| device);
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let added = connection
                .call_future(
                    Some(SERVICE),
                    SETTINGS_PATH,
                    SETTINGS,
                    "AddConnection",
                    Some(&(settings,).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                )
                .await
                .map(|reply| reply.get::<(ObjectPath,)>());
            let Ok(Some((added,))) = added else {
                tracing::warn!("the access point's connection was not saved: {added:?}");
                sender.send(Shown::Ask(Rc::new(Asked::failure(
                    gettext("The Access Point Was Not Set"),
                    gettext("Its connection could not be saved."),
                ))));
                return;
            };
            if let Some(before) = before {
                bus::call(
                    &connection,
                    SERVICE,
                    &before.path,
                    CONNECTION,
                    "Delete",
                    None,
                );
            }
            if let (true, Some(device)) = (comes_up, device) {
                let up = (added, object_path(&device), object_path("/"));
                bus::call(
                    &connection,
                    SERVICE,
                    PATH,
                    MANAGER,
                    "ActivateConnection",
                    Some(up.to_variant()),
                );
            }
        });
    }

    fn scan(&mut self, modem: &Modem) {
        let Some(connection) = self.nm.connection() else {
            return;
        };
        self.scans += 1;
        self.operators = Some(Scan::Looking);
        let (count, modem, sender) = (self.scans, modem.path.clone(), self.sender.clone());
        glib::spawn_future_local(async move {
            let found = meridian_modem::scan(&connection, &modem).await;
            if let Err(error) = &found {
                tracing::warn!("the modem did not look for networks: {error}");
            }
            sender.send(told(Message::Scanned(count, found.ok().map(Rc::from))));
        });
    }

    fn register(&self, modem: &Modem, chosen: Option<(String, String)>) {
        let Some(connection) = self.nm.connection() else {
            return;
        };
        let body = match &chosen {
            Some((_, name)) => {
                gettext_f("{network} did not let this SIM on.", &[("network", name)])
            }
            None => gettext("The modem could not go back to choosing a network itself."),
        };
        let code = chosen.map(|(code, _)| code);
        let modem = modem.path.clone();
        ask_modem(
            &self.sender,
            (gettext("The Network Was Not Changed"), body),
            Some(told(Message::Registered(code.clone()))),
            async move {
                meridian_modem::register(&connection, &modem, code.as_deref().unwrap_or_default())
                    .await
            },
        );
    }

    fn has_dialog(&self) -> bool {
        self.operators.is_some() || self.points.is_open() || self.pins.is_open()
    }

    fn close(&mut self) {
        self.operators = None;
        self.pins.close();
        self.points
            .update(None, None, &access_points::Message::Close);
    }

    fn in_use(gsm: Option<&Gsm>) -> Option<AccessPoint> {
        gsm.map(|gsm| AccessPoint {
            apn: gsm.apn(),
            username: gsm.username(),
            ..AccessPoint::default()
        })
    }

    fn taken(&mut self, modem: &Modem, message: &Message) {
        match message {
            Message::Read => {
                if let Some(sim) = &modem.sim {
                    self.points.read(sim);
                }
            }
            &Message::Data(on) => self.set_data(modem, on),
            Message::Roaming => {
                if let Some(gsm) = self.gsm(modem) {
                    // Allowed while the connection does not keep to home.
                    let home_only = gsm.roams().to_variant();
                    self.nm.call(
                        &gsm.path,
                        CONNECTION,
                        "Update",
                        Some(gsm.with("gsm", "home-only", Some(home_only))),
                    );
                }
            }
            &Message::Modes(at) => {
                let (Some(connection), Some(&kept_to)) =
                    (self.nm.connection(), modem.modes.get(at))
                else {
                    return;
                };
                let modem = modem.path.clone();
                ask_modem(
                    &self.sender,
                    (
                        gettext("The Network Type Was Not Changed"),
                        gettext("The modem did not take it."),
                    ),
                    None,
                    async move { meridian_modem::set_modes(&connection, &modem, kept_to).await },
                );
            }
            &Message::Slot(slot) => {
                let Some(connection) = self.nm.connection() else {
                    return;
                };
                let modem = modem.path.clone();
                ask_modem(
                    &self.sender,
                    (
                        gettext("The SIM Was Not Changed"),
                        gettext("The modem did not change to it."),
                    ),
                    None,
                    async move { meridian_modem::use_slot(&connection, &modem, slot).await },
                );
            }
            Message::Operators => self.scan(modem),
            Message::Scanned(count, found) => {
                if *count == self.scans && self.operators.is_some() {
                    self.operators = Some(match found {
                        Some(found) => Scan::Found(Rc::clone(found)),
                        None => Scan::Failed,
                    });
                }
            }
            Message::Operator(chosen) => {
                self.operators = None;
                self.register(modem, chosen.clone());
            }
            Message::Registered(code) => {
                // Kept in the connection, which registers the modem as it
                // comes up.
                if let Some(gsm) = self.gsm(modem) {
                    let kept_to = code.as_ref().map(ToVariant::to_variant);
                    self.nm.call(
                        &gsm.path,
                        CONNECTION,
                        "Update",
                        Some(gsm.with("gsm", "network-id", kept_to)),
                    );
                }
            }
            Message::Points(message) => {
                let gsm = self.gsm(modem);
                let in_use = Self::in_use(gsm.as_ref());
                let used = (self.points).update(modem.sim.as_ref(), in_use.as_ref(), message);
                if let Some(point) = used {
                    self.use_point(modem, &point);
                }
            }
            Message::Pin(message) => {
                self.pins
                    .update(&self.sender, self.nm.connection().as_ref(), modem, message);
            }
            Message::Close => self.close(),
        }
    }

    fn data_group(style: &Style, modem: &Modem, gsm: Option<&Gsm>) -> View<Shown> {
        let usable = gsm.is_some() && modem.sim.is_some();
        let on = usable && gsm.is_some_and(Gsm::comes_up);
        let said = if gsm.is_none() && modem.sim.is_some() {
            gettext("Add an access point to use it")
        } else {
            status(modem)
        };
        rows::group(
            style,
            "",
            "",
            [
                switch_row(
                    style,
                    gettext("Mobile Data"),
                    said,
                    on,
                    told(Message::Data(!on)),
                )
                .sensitive(usable)
                .key("data"),
                switch_row(
                    style,
                    gettext("Data While Roaming"),
                    gettext("Other operators' networks can cost more"),
                    usable && gsm.is_some_and(Gsm::roams),
                    told(Message::Roaming),
                )
                .sensitive(usable)
                .key("roaming"),
            ],
        )
    }

    fn network_group(ui: &Ui, style: &Style, modem: &Modem, gsm: Option<&Gsm>) -> View<Shown> {
        let mut rows = Vec::new();
        if modem.modes.len() > 1 {
            let names: Vec<String> = (modem.modes.iter())
                .map(|modes| generation_name(modes.newest()))
                .collect();
            let newest = modem.mode.and_then(meridian_modem::Modes::newest);
            let chosen = (modem.modes.iter())
                .position(|modes| modes.newest() == newest)
                .unwrap_or(0);
            rows.push(
                combo_row(
                    style,
                    gettext("Network Type"),
                    gettext("The newest kind of network the modem uses"),
                    &names,
                    chosen,
                    ui.is_open(MODES_ROW),
                    Shown::Open(MODES_ROW.to_owned()),
                    |at| Shown::Both(Rc::from([Shown::Dismiss, told(Message::Modes(at))])),
                    Shown::Dismiss,
                )
                .key("modes"),
            );
        }
        let kept_to = gsm.and_then(Gsm::network);
        let operator = match kept_to {
            Some(_) if !modem.operator.is_empty() => modem.operator.clone(),
            Some(code) => code,
            None => gettext("Automatic"),
        };
        rows.push(
            opening_row(
                style,
                gettext("Operator"),
                operator,
                told(Message::Operators),
            )
            .sensitive(matches!(modem.state, State::Searching | State::Registered))
            .key("operator"),
        );
        let point = gsm
            .map(Gsm::apn)
            .filter(|apn| !apn.is_empty())
            .unwrap_or_else(|| gettext("None"));
        rows.push(
            opening_row(
                style,
                gettext("Access Point"),
                point,
                told(Message::Points(access_points::Message::Open)),
            )
            .sensitive(modem.sim.is_some())
            .key("point"),
        );
        rows::group(style, gettext("Network"), "", rows)
    }

    fn sim_group(ui: &Ui, style: &Style, modem: &Modem) -> Option<View<Shown>> {
        let mut rows = Vec::new();
        if modem.slots.len() > 1 {
            let held: Vec<(usize, String)> = (modem.slots.iter().enumerate())
                .filter_map(|(slot, sim)| {
                    let operator = &sim.as_ref()?.operator;
                    let name = if operator.is_empty() {
                        gettext_f("SIM {number}", &[("number", &(slot + 1).to_string())])
                    } else {
                        operator.clone()
                    };
                    Some((slot, name))
                })
                .collect();
            let names: Vec<String> = held.iter().map(|(_, name)| name.clone()).collect();
            let chosen = (held.iter())
                .position(|&(slot, _)| slot == modem.slot)
                .unwrap_or(0);
            if !held.is_empty() {
                rows.push(
                    combo_row(
                        style,
                        gettext("SIM"),
                        gettext("The modem starts again to change"),
                        &names,
                        chosen,
                        ui.is_open(SIM_ROW),
                        Shown::Open(SIM_ROW.to_owned()),
                        move |at| {
                            Shown::Both(Rc::from([Shown::Dismiss, told(Message::Slot(held[at].0))]))
                        },
                        Shown::Dismiss,
                    )
                    .key("slot"),
                );
            }
        }
        if modem.sim.is_some() && modem.lock == meridian_modem::Lock::None {
            rows.push(
                switch_row(
                    style,
                    gettext("Lock SIM with a PIN"),
                    gettext("Asked for each time the modem starts"),
                    modem.pin_lock,
                    told(Message::Pin(pin::Message::AskLock)),
                )
                .key("lock"),
            );
            if modem.pin_lock {
                rows.push(
                    button_row(
                        style,
                        None,
                        gettext("Change PIN…"),
                        told(Message::Pin(pin::Message::OpenChange)),
                    )
                    .key("change"),
                );
            }
        }
        (!rows.is_empty()).then(|| rows::group(style, gettext("SIM"), "", rows))
    }

    fn details_group(style: &Style, modem: &Modem) -> Option<View<Shown>> {
        let mut rows = Vec::new();
        if !modem.numbers.is_empty() {
            rows.push(property_row(
                gettext("Phone Number"),
                modem.numbers.join(", "),
            ));
        }
        if modem.state == State::Registered {
            if !modem.operator.is_empty() {
                rows.push(property_row(gettext("Operator"), modem.operator.clone()));
            }
            if let Some(technology) = modem.technology {
                rows.push(property_row(
                    gettext("Network"),
                    technology.name().to_owned(),
                ));
            }
            rows.push(property_row(
                gettext("Signal"),
                gettext_f("{percent}%", &[("percent", &modem.signal.to_string())]),
            ));
        }
        if !modem.imei.is_empty() {
            rows.push(property_row(gettext("IMEI"), modem.imei.clone()));
        }
        (!rows.is_empty()).then(|| rows::group(style, gettext("Details"), "", rows))
    }

    fn operators_dialog(ui: &Ui, style: &Style, scan: &Scan, kept_to: Option<&str>) -> View<Shown> {
        let tick = || icon("object-select-symbolic", 16.0);
        let mut rows = vec![
            action_row(
                style,
                gettext("Automatic"),
                gettext("The modem chooses the network"),
                [],
                kept_to.is_none().then(tick),
                Some(told(Message::Operator(None))),
            )
            .key("automatic"),
        ];
        match scan {
            Scan::Looking => rows.push(
                action_row(
                    style,
                    gettext("Looking for Networks…"),
                    gettext("This can take a few minutes"),
                    [],
                    [spinner().least(16.0, 16.0)],
                    None,
                )
                .key("looking"),
            ),
            Scan::Failed => rows.push(
                action_row(
                    style,
                    gettext("The Modem Could Not Look for Networks"),
                    gettext("Many cannot while they carry data"),
                    [],
                    [],
                    None,
                )
                .key("failed"),
            ),
            Scan::Found(found) => rows.extend(found.iter().map(|network| {
                let said = if network.forbidden {
                    gettext("Does not take this SIM")
                } else {
                    (network.technology)
                        .map(|technology| technology.name().to_owned())
                        .unwrap_or_default()
                };
                action_row(
                    style,
                    network.name.clone(),
                    said,
                    [],
                    (kept_to == Some(network.code.as_str())).then(tick),
                    Some(told(Message::Operator(Some((
                        network.code.clone(),
                        network.name.clone(),
                    ))))),
                )
                .key(network.code.clone())
            })),
        }
        let content = preferences_page([preferences_group(
            "",
            "",
            None,
            [boxed_list(style, false, None, rows)],
        )])
        .grows_to(ui.dialog_room());
        dialog(
            style,
            gettext("Operator"),
            DIALOG_WIDTH,
            told(Message::Close),
            content,
        )
    }
}

impl Page for MobileNetwork {
    fn update(&mut self, ui: &Ui, message: &Shown) {
        let message = match message {
            Shown::MobileNetwork(message) => message,
            Shown::Modems(_) => &Message::Read,
            Shown::Escape if self.has_dialog() => &Message::Close,
            _ => return,
        };
        match self.modem(ui).cloned() {
            Some(modem) => self.taken(&modem, message),
            // Nothing is left to show a dialog about.
            None => self.close(),
        }
    }

    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let Some(modem) = self.modem(ui) else {
            return preferences_page([preferences_group(
                gettext("Mobile Network"),
                gettext("No modem"),
                None,
                None::<View<Shown>>,
            )
            .key("none")]);
        };
        let gsm = self.gsm(modem);
        let mut groups = Vec::new();
        groups.extend(pin::locked_group(style, modem).map(|group| group.key("locked")));
        groups.push(Self::data_group(style, modem, gsm.as_ref()).key("data"));
        groups.push(Self::network_group(ui, style, modem, gsm.as_ref()).key("network"));
        groups.extend(Self::sim_group(ui, style, modem).map(|group| group.key("sim")));
        groups.extend(Self::details_group(style, modem).map(|group| group.key("details")));
        preferences_page(groups)
    }

    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        let modem = self.modem(ui)?;
        let gsm = self.gsm(modem);
        if let Some(scan) = &self.operators {
            let kept_to = gsm.as_ref().and_then(Gsm::network);
            return Some(Self::operators_dialog(ui, style, scan, kept_to.as_deref()));
        }
        if let Some(dialog) = self.pins.dialog(ui, style) {
            return Some(dialog);
        }
        let in_use = Self::in_use(gsm.as_ref());
        (self.points).dialog(ui, style, modem.sim.as_ref(), in_use.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use meridian_modem::Technology;

    use super::*;

    #[test]
    fn a_modem_is_said_to_be_on_its_network_or_what_keeps_it_off_one() {
        let modem = |state, roaming| Modem {
            state,
            roaming,
            operator: "Home Mobile".to_owned(),
            technology: Some(Technology::HspaPlus),
            ..Modem::default()
        };
        assert_eq!(
            status(&modem(State::Registered, false)),
            "Home Mobile · HSPA+"
        );
        assert_eq!(
            status(&modem(State::Registered, true)),
            "Home Mobile · HSPA+ · Roaming"
        );
        assert_eq!(status(&modem(State::NoSim, false)), "No SIM");
        assert_eq!(status(&modem(State::Locked, false)), "The SIM is locked");
        assert_eq!(
            status(&modem(State::Searching, false)),
            "Searching for a network"
        );
    }

    #[test]
    fn the_access_point_in_use_is_the_one_the_connection_goes_through() {
        let point = AccessPoint {
            apn: "internet".to_owned(),
            username: "home".to_owned(),
            ..AccessPoint::default()
        };
        let gsm = Gsm {
            path: String::new(),
            settings: Gsm::settings_for(&meridian_modem::Sim::default(), &point, ""),
        };
        assert_eq!(MobileNetwork::in_use(Some(&gsm)), Some(point));
        assert_eq!(MobileNetwork::in_use(None), None);
    }
}
