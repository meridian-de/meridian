//! The access points mobile data can go through: those the SIM's operator
//! gives out, read from the operator database, and the user's own, kept in
//! `org.meridian.mobile-network` by the operator's code.

use std::rc::Rc;

use gio::prelude::*;
use meridian_i18n::gettext;
use meridian_modem::{AccessPoint, Sim};
use meridian_toolkit::{
    Secret, Sender, View, action_row, boxed_list, column, dialog, form_dialog, icon,
    preferences_group, preferences_page, row, style::Style,
};

use super::{DIALOG_WIDTH, secret_field, text_field};
use crate::{
    rows::{SUFFIX_SPACING, button_row, installed_settings, row_button},
    window::{Message as Shown, Ui},
};

const SCHEMA: &str = "org.meridian.mobile-network";
const KEY: &str = "access-points";

type Kept = (String, String, String, String, String);

#[derive(Clone)]
pub enum Message {
    /// The operator's were read, for the SIM numbered so.
    Read(String, Rc<[AccessPoint]>),
    Open,
    Use(Rc<AccessPoint>),
    Add,
    /// One of the user's own, by its place among those for the operator.
    Edit(usize),
    Remove(usize),
    Name(String),
    Apn(String),
    Username(String),
    Password(Secret),
    Save,
    /// From the form back to the list.
    Back,
    Close,
}

fn told(message: Message) -> Shown {
    Shown::MobileNetwork(super::Message::Points(message))
}

#[derive(Default)]
struct Form {
    editing: Option<usize>,
    name: String,
    apn: String,
    username: String,
    password: Secret,
}

impl Form {
    fn ready(&self) -> bool {
        !self.apn.trim().is_empty()
    }

    fn point(&self) -> AccessPoint {
        AccessPoint {
            operator: String::new(),
            name: self.name.trim().to_owned(),
            apn: self.apn.trim().to_owned(),
            username: self.username.trim().to_owned(),
            password: self.password.as_str().to_owned(),
        }
    }
}

enum Open {
    List,
    Form(Form),
}

pub struct AccessPoints {
    sender: Sender<Shown>,
    own: Option<gio::Settings>,
    listed: Option<(String, Rc<[AccessPoint]>)>,
    reading: Option<String>,
    open: Option<Open>,
}

impl AccessPoints {
    pub fn new(sender: &Sender<Shown>) -> Self {
        Self {
            sender: sender.clone(),
            own: installed_settings(sender, SCHEMA),
            listed: None,
            reading: None,
            open: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Reads what the operator of `sim` gives out, unless it is read.
    pub fn read(&mut self, sim: &Sim) {
        let read = |iccid: Option<&String>| iccid == Some(&sim.iccid);
        if read(self.listed.as_ref().map(|(iccid, _)| iccid)) || read(self.reading.as_ref()) {
            return;
        }
        self.reading = Some(sim.iccid.clone());
        let (iccid, code, operator) = (
            sim.iccid.clone(),
            sim.operator_code.clone(),
            sim.operator.clone(),
        );
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let listed = gio::spawn_blocking(move || {
                meridian_modem::installed_access_points(&code, &operator)
            })
            .await
            .unwrap_or_default();
            sender.send(told(Message::Read(iccid, listed.into())));
        });
    }

    fn kept(&self) -> Vec<Kept> {
        (self.own.as_ref())
            .and_then(|own| own.value(KEY).get())
            .unwrap_or_default()
    }

    fn keep(&self, kept: &[Kept]) {
        if let Some(own) = &self.own
            && let Err(error) = own.set_value(KEY, &kept.to_variant())
        {
            tracing::warn!("cannot keep the access points: {error}");
        }
    }

    fn own(&self, code: &str) -> Vec<AccessPoint> {
        self.kept()
            .into_iter()
            .filter(|(of, ..)| of == code)
            .map(|(_, name, apn, username, password)| AccessPoint {
                operator: String::new(),
                name,
                apn,
                username,
                password,
            })
            .collect()
    }

    fn keep_point(&self, code: &str, place: Option<usize>, point: &AccessPoint) {
        let entry = || {
            (
                code.to_owned(),
                point.name.clone(),
                point.apn.clone(),
                point.username.clone(),
                point.password.clone(),
            )
        };
        let mut kept = self.kept();
        let at = place.and_then(|place| {
            (kept.iter().enumerate())
                .filter(|(_, (of, ..))| of == code)
                .map(|(at, _)| at)
                .nth(place)
        });
        match at {
            Some(at) => kept[at] = entry(),
            None => kept.push(entry()),
        }
        self.keep(&kept);
    }

    fn remove(&self, code: &str, place: usize) {
        let mut kept = self.kept();
        let at = (kept.iter().enumerate())
            .filter(|(_, (of, ..))| of == code)
            .map(|(at, _)| at)
            .nth(place);
        if let Some(at) = at {
            kept.remove(at);
            self.keep(&kept);
        }
    }

    /// Takes a message for the SIM `sim`, whose connection goes through the
    /// access point `in_use`; gives back the one mobile data is to go
    /// through from now on, when it changes.
    pub fn update(
        &mut self,
        sim: Option<&Sim>,
        in_use: Option<&AccessPoint>,
        message: &Message,
    ) -> Option<AccessPoint> {
        let code = sim.map_or("", |sim| sim.operator_code.as_str());
        match message {
            Message::Read(iccid, listed) => {
                self.reading.take_if(|reading| reading == iccid);
                self.listed = Some((iccid.clone(), Rc::clone(listed)));
            }
            Message::Open | Message::Back => self.open = Some(Open::List),
            Message::Close => self.open = None,
            Message::Use(point) => return Some(AccessPoint::clone(point)),
            Message::Add => self.open = Some(Open::Form(Form::default())),
            &Message::Edit(place) => {
                if let Some(point) = self.own(code).into_iter().nth(place) {
                    self.open = Some(Open::Form(Form {
                        editing: Some(place),
                        name: point.name,
                        apn: point.apn,
                        username: point.username,
                        password: Secret::from(point.password.as_str()),
                    }));
                }
            }
            &Message::Remove(place) => self.remove(code, place),
            Message::Name(name) => self.typed(|form| form.name.clone_from(name)),
            Message::Apn(apn) => self.typed(|form| form.apn.clone_from(apn)),
            Message::Username(username) => self.typed(|form| form.username.clone_from(username)),
            Message::Password(password) => self.typed(|form| form.password = password.clone()),
            Message::Save => {
                let ready = matches!(&self.open, Some(Open::Form(form)) if form.ready());
                if let (true, Some(Open::Form(form))) = (ready, self.open.replace(Open::List)) {
                    let point = form.point();
                    let before =
                        (form.editing).and_then(|place| self.own(code).into_iter().nth(place));
                    self.keep_point(code, form.editing, &point);
                    // One added is for use at once; one changed stays in
                    // use if it was.
                    let was_in_use = match (&before, in_use) {
                        (Some(before), Some(in_use)) => same(before, in_use),
                        (Some(_), None) => false,
                        (None, _) => true,
                    };
                    return was_in_use.then_some(point);
                }
            }
        }
        None
    }

    fn typed(&mut self, typed: impl FnOnce(&mut Form)) {
        if let Some(Open::Form(form)) = &mut self.open {
            typed(form);
        }
    }

    /// What is open over the page, for the SIM `sim` whose connection goes
    /// through `in_use`.
    pub fn dialog(
        &self,
        ui: &Ui,
        style: &Style,
        sim: Option<&Sim>,
        in_use: Option<&AccessPoint>,
    ) -> Option<View<Shown>> {
        Some(match self.open.as_ref()? {
            Open::List => self.list(ui, style, sim, in_use),
            Open::Form(form) => Self::form(ui, style, form),
        })
    }

    fn list(
        &self,
        ui: &Ui,
        style: &Style,
        sim: Option<&Sim>,
        in_use: Option<&AccessPoint>,
    ) -> View<Shown> {
        let listed = (self.listed.as_ref())
            .filter(|(iccid, _)| sim.is_some_and(|sim| sim.iccid == *iccid))
            .map(|(_, listed)| Rc::clone(listed))
            .unwrap_or_default();
        let own = self.own(sim.map_or("", |sim| sim.operator_code.as_str()));
        let ticked = |point: &AccessPoint| in_use.is_some_and(|in_use| same(point, in_use));
        let mut rows: Vec<View<Shown>> = (listed.iter().enumerate())
            .map(|(at, point)| point_row(style, point, ticked(point), None).key(("listed", at)))
            .collect();
        rows.extend(own.iter().enumerate().map(|(place, point)| {
            point_row(style, point, ticked(point), Some(place)).key(("own", place))
        }));
        // One set elsewhere is listed by its APN, as it is the one in use.
        if let Some(in_use) = in_use
            && !in_use.apn.is_empty()
            && !listed.iter().chain(&own).any(ticked)
        {
            rows.push(point_row(style, in_use, true, None).key("in use"));
        }
        let mut lists = Vec::new();
        if !rows.is_empty() {
            lists.push(boxed_list(style, false, None, rows).key("points"));
        }
        lists.push(
            boxed_list(
                style,
                false,
                None,
                [button_row(
                    style,
                    None,
                    gettext("Add Access Point…"),
                    told(Message::Add),
                )],
            )
            .key("add"),
        );
        let content = preferences_page([preferences_group(
            "",
            gettext("What mobile data goes through to reach the internet"),
            None,
            [column(lists).spacing(12.0)],
        )])
        .grows_to(ui.dialog_room());
        dialog(
            style,
            gettext("Access Points"),
            DIALOG_WIDTH,
            told(Message::Close),
            content,
        )
    }

    fn form(ui: &Ui, style: &Style, form: &Form) -> View<Shown> {
        let save = told(Message::Save);
        let rows = [
            text_field(
                ui,
                style,
                "mobile:point-name",
                gettext("Name"),
                &form.name,
                |name| told(Message::Name(name)),
                save.clone(),
                true,
            ),
            text_field(
                ui,
                style,
                "mobile:point-apn",
                gettext("APN"),
                &form.apn,
                |apn| told(Message::Apn(apn)),
                save.clone(),
                false,
            ),
            text_field(
                ui,
                style,
                "mobile:point-username",
                gettext("User Name"),
                &form.username,
                |username| told(Message::Username(username)),
                save.clone(),
                false,
            ),
            secret_field(
                ui,
                style,
                "mobile:point-password",
                gettext("Password"),
                &form.password,
                false,
                |password| told(Message::Password(password)),
                save.clone(),
                false,
            ),
        ];
        let content = preferences_page([preferences_group(
            "",
            gettext("As the operator gives them; most need the APN alone"),
            None,
            [boxed_list(style, false, None, rows)],
        )])
        .grows_to(ui.dialog_room());
        let title = if form.editing.is_some() {
            gettext("Access Point")
        } else {
            gettext("Add Access Point")
        };
        form_dialog(
            style,
            title,
            DIALOG_WIDTH,
            (gettext("Cancel"), told(Message::Back)),
            (gettext("Save"), form.ready().then_some(save)),
            content,
        )
    }
}

fn same(a: &AccessPoint, b: &AccessPoint) -> bool {
    a.apn == b.apn && a.username == b.username
}

fn point_row(
    style: &Style,
    point: &AccessPoint,
    ticked: bool,
    place: Option<usize>,
) -> View<Shown> {
    let name = [&point.name, &point.operator]
        .into_iter()
        .find(|name| !name.is_empty());
    let (title, subtitle) = match name {
        Some(name) => (name.clone(), point.apn.clone()),
        None => (point.apn.clone(), String::new()),
    };
    let mut suffixes = Vec::new();
    if ticked {
        suffixes.push(icon("object-select-symbolic", 16.0));
    }
    if let Some(place) = place {
        suffixes.push(row_button(
            "document-edit-symbolic",
            &gettext("Change"),
            told(Message::Edit(place)),
        ));
        suffixes.push(row_button(
            "user-trash-symbolic",
            &gettext("Remove"),
            told(Message::Remove(place)),
        ));
    }
    action_row(
        style,
        title,
        subtitle,
        [],
        [row(suffixes).spacing(SUFFIX_SPACING)],
        (!ticked).then(|| told(Message::Use(Rc::new(point.clone())))),
    )
}
