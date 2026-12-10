//! The access points mobile data can go through: those the SIM's operator
//! gives out, read from the operator database, and the user's own, kept in
//! the mobile-network settings by the operator's code.

use meridian_locale::tr;
use meridian_toolkit::{Widget, WidgetInput};
use std::rc::Rc;

use meridian_config::groups;
use meridian_modem::{AccessPoint, Sim};
use meridian_toolkit::{
    Secret, Sender, View, card_list, column, dialog, form_dialog, icon, list_row, row, section,
    sections,
};

use super::{DIALOG_WIDTH, secret_field, text_field};
use crate::{
    config,
    rows::{SUFFIX_SPACING, button_row, row_button},
    window::{Message as Shown, Ui},
};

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
    listed: Option<(String, Rc<[AccessPoint]>)>,
    reading: Option<String>,
    open: Option<Open>,
}

impl AccessPoints {
    pub fn new(sender: &Sender<Shown>) -> Self {
        Self {
            sender: sender.clone(),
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
        meridian_loop::spawn(async move {
            let listed = meridian_loop::off_thread(move || {
                meridian_modem::installed_access_points(&code, &operator)
            })
            .await
            .unwrap_or_default();
            sender.send(told(Message::Read(iccid, listed.into())));
        });
    }

    fn kept() -> Vec<groups::AccessPoint> {
        config::get::<groups::MobileNetwork>().access_points
    }

    fn keep(kept: Vec<groups::AccessPoint>) {
        config::change::<groups::MobileNetwork>(|network| network.access_points = kept);
    }

    fn own(code: &str) -> Vec<AccessPoint> {
        Self::kept()
            .into_iter()
            .filter(|kept| kept.operator == code)
            .map(|kept| AccessPoint {
                operator: String::new(),
                name: kept.name,
                apn: kept.apn,
                username: kept.username,
                password: kept.password,
            })
            .collect()
    }

    fn keep_point(code: &str, place: Option<usize>, point: &AccessPoint) {
        let entry = || groups::AccessPoint {
            operator: code.to_owned(),
            name: point.name.clone(),
            apn: point.apn.clone(),
            username: point.username.clone(),
            password: point.password.clone(),
        };
        let mut kept = Self::kept();
        let at = place.and_then(|place| {
            (kept.iter().enumerate())
                .filter(|(_, kept)| kept.operator == code)
                .map(|(at, _)| at)
                .nth(place)
        });
        match at {
            Some(at) => kept[at] = entry(),
            None => kept.push(entry()),
        }
        Self::keep(kept);
    }

    fn remove(code: &str, place: usize) {
        let mut kept = Self::kept();
        let at = (kept.iter().enumerate())
            .filter(|(_, kept)| kept.operator == code)
            .map(|(at, _)| at)
            .nth(place);
        if let Some(at) = at {
            kept.remove(at);
            Self::keep(kept);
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
                if let Some(point) = Self::own(code).into_iter().nth(place) {
                    self.open = Some(Open::Form(Form {
                        editing: Some(place),
                        name: point.name,
                        apn: point.apn,
                        username: point.username,
                        password: Secret::from(point.password.as_str()),
                    }));
                }
            }
            &Message::Remove(place) => Self::remove(code, place),
            Message::Name(name) => self.typed(|form| form.name.clone_from(name)),
            Message::Apn(apn) => self.typed(|form| form.apn.clone_from(apn)),
            Message::Username(username) => self.typed(|form| form.username.clone_from(username)),
            Message::Password(password) => self.typed(|form| form.password = password.clone()),
            Message::Save => {
                if let Some(form) = take_ready_form(&mut self.open) {
                    let point = form.point();
                    let before =
                        (form.editing).and_then(|place| Self::own(code).into_iter().nth(place));
                    Self::keep_point(code, form.editing, &point);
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
        sim: Option<&Sim>,
        in_use: Option<&AccessPoint>,
    ) -> Option<View<Shown>> {
        Some(match self.open.as_ref()? {
            Open::List => self.list(ui, sim, in_use),
            Open::Form(form) => Self::form(ui, form),
        })
    }

    fn list(&self, ui: &Ui, sim: Option<&Sim>, in_use: Option<&AccessPoint>) -> View<Shown> {
        let listed = (self.listed.as_ref())
            .filter(|(iccid, _)| sim.is_some_and(|sim| sim.iccid == *iccid))
            .map(|(_, listed)| Rc::clone(listed))
            .unwrap_or_default();
        let own = Self::own(sim.map_or("", |sim| sim.operator_code.as_str()));
        let ticked = |point: &AccessPoint| in_use.is_some_and(|in_use| same(point, in_use));
        let mut rows: Vec<View<Shown>> = (listed.iter().enumerate())
            .map(|(at, point)| point_row(point, ticked(point), None).key(("listed", at)))
            .collect();
        rows.extend(own.iter().enumerate().map(|(place, point)| {
            point_row(point, ticked(point), Some(place)).key(("own", place))
        }));
        // One set elsewhere is listed by its APN, as it is the one in use.
        if let Some(in_use) = in_use
            && !in_use.apn.is_empty()
            && !listed.iter().chain(&own).any(ticked)
        {
            rows.push(point_row(in_use, true, None).key("in use"));
        }
        let mut lists = Vec::new();
        if !rows.is_empty() {
            lists.push(card_list(rows).key("points"));
        }
        lists.push(card_list([button_row(tr!("add-access-point"), told(Message::Add))]).key("add"));
        let content = sections([section("")
            .description(tr!("what-mobile-data-goes-through-to"))
            .content(column(lists).spacing(12.0))])
        .scrolled()
        .max_content_size(ui.dialog_room());
        dialog(tr!("access-points"), told(Message::Close), content)
            .width(DIALOG_WIDTH)
            .into()
    }

    fn form(ui: &Ui, form: &Form) -> View<Shown> {
        let save = told(Message::Save);
        let rows = [
            text_field(
                "mobile:point-name",
                tr!("name"),
                &form.name,
                |name| told(Message::Name(name)),
                save.clone(),
                true,
            ),
            text_field(
                "mobile:point-apn",
                tr!("apn"),
                &form.apn,
                |apn| told(Message::Apn(apn)),
                save.clone(),
                false,
            ),
            text_field(
                "mobile:point-username",
                tr!("user-name"),
                &form.username,
                |username| told(Message::Username(username)),
                save.clone(),
                false,
            ),
            secret_field(
                "mobile:point-password",
                tr!("password"),
                &form.password,
                false,
                |password| told(Message::Password(password)),
                save.clone(),
                false,
            ),
        ];
        let content = sections([section("")
            .description(tr!("as-the-operator-gives-them-most"))
            .rows(rows)])
        .scrolled()
        .max_content_size(ui.dialog_room());
        let title = if form.editing.is_some() {
            tr!("edit-access-point")
        } else {
            tr!("add-access-point-2")
        };
        form_dialog(title, content)
            .width(DIALOG_WIDTH)
            .cancel(tr!("cancel"), told(Message::Back))
            .confirm(tr!("save"), form.ready().then_some(save))
            .into()
    }
}

fn take_ready_form(open: &mut Option<Open>) -> Option<Form> {
    if !matches!(open, Some(Open::Form(form)) if form.ready()) {
        return None;
    }
    match open.replace(Open::List) {
        Some(Open::Form(form)) => Some(form),
        _ => None,
    }
}

fn same(a: &AccessPoint, b: &AccessPoint) -> bool {
    a.apn == b.apn && a.username == b.username
}

fn point_row(point: &AccessPoint, ticked: bool, place: Option<usize>) -> View<Shown> {
    let name = [&point.name, &point.operator]
        .into_iter()
        .find(|name| !name.is_empty());
    let (title, subtitle) = match name {
        Some(name) => (name.clone(), point.apn.clone()),
        None => (point.apn.clone(), String::new()),
    };
    let mut suffixes: Vec<View<_>> = Vec::new();
    if ticked {
        suffixes.push(icon("object-select-symbolic", 16.0).into());
    }
    if let Some(place) = place {
        suffixes.push(row_button(
            "document-edit-symbolic",
            &tr!("edit"),
            told(Message::Edit(place)),
        ));
        suffixes.push(row_button(
            "user-trash-symbolic",
            &tr!("remove"),
            told(Message::Remove(place)),
        ));
    }
    list_row(title)
        .subtitle(subtitle)
        .suffix(row(suffixes).spacing(SUFFIX_SPACING))
        .on_press_maybe((!ticked).then(|| told(Message::Use(Rc::new(point.clone())))))
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_with_empty_apn_keeps_the_form_and_its_fields_open() {
        let mut open = Some(Open::Form(Form {
            editing: Some(1),
            name: "Carrier".to_owned(),
            apn: "   ".to_owned(),
            username: "user".to_owned(),
            password: Secret::from("secret"),
        }));
        assert!(take_ready_form(&mut open).is_none());
        assert!(
            matches!(
                &open,
                Some(Open::Form(kept))
                    if kept.editing == Some(1)
                        && kept.name == "Carrier"
                        && kept.username == "user"
                        && kept.password.as_str() == "secret"
            ),
            "saving with an empty APN closed the form and discarded typed fields"
        );

        let mut closed = None;
        assert!(take_ready_form(&mut closed).is_none());
        assert!(closed.is_none(), "saving while closed opened the list");

        if let Some(Open::Form(form)) = &mut open {
            form.apn = "internet".to_owned();
        }
        let saved = take_ready_form(&mut open).expect("ready form saves");
        assert_eq!(saved.name, "Carrier");
        assert_eq!(saved.apn, "internet");
        assert!(matches!(open, Some(Open::List)));
    }
}
