//! Online accounts that mail, contacts and calendars are synced with, as
//! the records service keeps them: a mail account added with its address
//! and password, its servers found from the address unless typed; one of
//! contacts and calendars with a server, a user name and a password. Each
//! shows how its last sync went, its address books and calendars turned on
//! and off, synced now or removed.

use gio::prelude::*;
use std::rc::Rc;

use meridian_i18n::{gettext, gettext_f};
use meridian_records::{Account, Book, Calendar, Changed, Following, Records, Refusal};
use meridian_toolkit::{
    Align, Answer, Insets, Paint, Secret, Sender, Steps, View, Widget, WidgetAccess, WidgetInput,
    WidgetLayout, WidgetLook, action_row, boxed_list, empty, entry, entry_row, expander_row,
    form_dialog, icon, label, overlay, password_entry, preferences_group, preferences_groups,
    preferences_page, row, spin_row, switch, switch_row,
};

use crate::{
    rows::{installed_settings, row_button, write},
    window::{Asked, Message as Shown, Page, Reply, Ui},
};

const MAIL_DAYS: &str = "mail-days";
/// The days of mail kept whole, as the schema's range has them.
const MOST_MAIL_DAYS: f64 = 365.0;

const DIALOG_WIDTH: f32 = 420.0;
const DOT: f32 = 12.0;

/// What the records hold of accounts, read together.
#[derive(Default)]
pub struct Read {
    accounts: Vec<Account>,
    books: Vec<Book>,
    calendars: Vec<Calendar>,
}

#[derive(Clone)]
pub enum Message {
    Connected(Option<Records>),
    Read(Rc<Read>),
    Changed,
    Adding,
    /// The kind of account the form adds, chosen.
    Kind(Kind),
    Server(String),
    User(String),
    Password(Secret),
    Address(String),
    Sender(String),
    Imap(String),
    Smtp(String),
    /// The servers of a mail account shown or hidden on the form.
    Servers,
    Confirm,
    /// What came of adding the account.
    Added(Result<String, String>),
    Close,
    Sync(String),
    /// Asks whether the account is to be removed.
    Removing(String),
    Remove(String),
    /// An address book or calendar shown or hidden.
    ShowBook(String, bool),
    ShowCalendar(String, bool),
    MailDaysTyped(String),
    MailDays(f64),
}

/// What an account added holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Mail,
    ContactsAndCalendars,
}

#[derive(Default)]
struct Form {
    kind: Option<Kind>,
    server: String,
    user: String,
    password: Secret,
    address: String,
    sender: String,
    imap: String,
    smtp: String,
    servers_shown: bool,
    waiting: bool,
    refused: Option<String>,
}

impl Form {
    fn edit(&mut self, message: &Message) {
        match message {
            Message::Kind(kind) => {
                self.kind = Some(*kind);
                // Mail goes out under the name the user has here, unless
                // changed.
                if *kind == Kind::Mail && self.sender.is_empty() {
                    let name = glib::real_name().to_string_lossy().into_owned();
                    if name != "Unknown" {
                        self.sender = name;
                    }
                }
            }
            Message::Server(text) => self.server.clone_from(text),
            Message::User(text) => self.user.clone_from(text),
            Message::Password(secret) => self.password = secret.clone(),
            Message::Address(text) => self.address.clone_from(text),
            Message::Sender(text) => self.sender.clone_from(text),
            Message::Imap(text) => self.imap.clone_from(text),
            Message::Smtp(text) => self.smtp.clone_from(text),
            Message::Servers => self.servers_shown = !self.servers_shown,
            _ => {}
        }
    }

    fn ready(&self) -> bool {
        if self.waiting || self.password.is_empty() {
            return false;
        }
        match self.kind {
            Some(Kind::Mail) => self
                .address
                .trim()
                .split_once('@')
                .is_some_and(|(user, domain)| !user.is_empty() && domain.contains('.')),
            Some(Kind::ContactsAndCalendars) => {
                !self.server.trim().is_empty() && !self.user.trim().is_empty()
            }
            None => false,
        }
    }
}

struct OnlineAccounts {
    sender: Sender<Shown>,
    records: Option<Records>,
    following: Option<Following>,
    read: Rc<Read>,
    adding: Option<Form>,
    settings: Option<gio::Settings>,
    mail_days_typed: Option<String>,
}

fn told(message: Message) -> Shown {
    Shown::OnlineAccounts(message)
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let connected = sender.clone();
    glib::spawn_future_local(async move {
        let records = Records::session()
            .await
            .inspect_err(|error| tracing::warn!("no records service: {error}"))
            .ok();
        connected.send(told(Message::Connected(records)));
    });
    Box::new(OnlineAccounts {
        sender: sender.clone(),
        records: None,
        following: None,
        read: Rc::default(),
        adding: None,
        settings: installed_settings(sender, "org.meridian.records"),
        mail_days_typed: None,
    })
}

impl OnlineAccounts {
    fn reread(&self) {
        let (Some(records), sender) = (self.records.clone(), self.sender.clone()) else {
            return;
        };
        glib::spawn_future_local(async move {
            let read = async {
                Ok::<_, meridian_records::Error>(Read {
                    accounts: records.accounts().await?,
                    books: records.books().await?,
                    calendars: records.calendars().await?,
                })
            };
            match read.await {
                Ok(read) => sender.send(told(Message::Read(Rc::new(read)))),
                Err(error) => tracing::warn!("cannot read the accounts: {error}"),
            }
        });
    }

    fn ask(
        &self,
        failed: String,
        asked: impl AsyncFnOnce(Records) -> Result<(), meridian_records::Error> + 'static,
    ) {
        let (Some(records), sender) = (self.records.clone(), self.sender.clone()) else {
            return;
        };
        glib::spawn_future_local(async move {
            if let Err(error) = asked(records).await {
                sender.send(Shown::Ask(Rc::new(Asked::failure(
                    failed,
                    error.to_string(),
                ))));
            }
        });
    }

    fn add(&mut self) {
        let (Some(form), Some(records)) = (self.adding.as_mut(), self.records.clone()) else {
            return;
        };
        if !form.ready() {
            return;
        }
        form.waiting = true;
        form.refused = None;
        let password = form.password.clone();
        let mail = (form.kind == Some(Kind::Mail)).then(|| {
            [
                &form.address,
                &form.sender,
                &form.user,
                &form.imap,
                &form.smtp,
            ]
            .map(|text| text.trim().to_owned())
        });
        let (server, user) = (form.server.trim().to_owned(), form.user.trim().to_owned());
        let sender = self.sender.clone();
        let mail_kind = mail.is_some();
        glib::spawn_future_local(async move {
            let added = match mail {
                Some([address, name, user, imap, smtp]) => {
                    records
                        .add_mail_account(
                            "",
                            &address,
                            &name,
                            &user,
                            password.as_str(),
                            &imap,
                            &smtp,
                        )
                        .await
                }
                None => {
                    records
                        .add_account("", &server, &user, password.as_str())
                        .await
                }
            };
            let refused = |error| refusal(&error, mail_kind);
            sender.send(told(Message::Added(added.map_err(refused))));
        });
    }

    fn account_group(&self, account: &Account) -> View<Shown> {
        let state = if !account.problem.is_empty() {
            account.problem.clone()
        } else if account.synced == 0 {
            gettext("Not synced yet")
        } else {
            gettext_f("Synced {when}", &[("when", &when(account.synced))])
        };
        let status = action_row(
            if account.url.is_empty() {
                gettext("Mail")
            } else {
                account.user.clone()
            },
            state,
            [icon(
                if account.problem.is_empty() {
                    "object-select-symbolic"
                } else {
                    "dialog-warning-symbolic"
                },
                16.0,
            )
            .align(Align::Center, Align::Center)
            .into()],
            [
                row_button(
                    "view-refresh-symbolic",
                    &gettext("Sync Now"),
                    told(Message::Sync(account.id.clone())),
                ),
                row_button(
                    "user-trash-symbolic",
                    &gettext("Remove"),
                    told(Message::Removing(account.id.clone())),
                ),
            ],
            None,
        )
        .key("status");
        let mine = |of: &Option<String>| of.as_deref() == Some(account.id.as_str());
        let books = self
            .read
            .books
            .iter()
            .filter(|book| mine(&book.account))
            .map(|book| {
                switch_row(
                    book.name.clone(),
                    gettext("Address book"),
                    book.shown,
                    told(Message::ShowBook(book.id.clone(), !book.shown)),
                )
                .key(format!("book-{}", book.id))
            });
        let calendars = self
            .read
            .calendars
            .iter()
            .filter(|calendar| mine(&calendar.account))
            .map(|calendar| {
                let dot = empty()
                    .min_size(DOT, DOT)
                    .radius(DOT / 2.0)
                    .background(color(&calendar.color))
                    .align(Align::Center, Align::Center);
                action_row(
                    calendar.name.clone(),
                    gettext("Calendar"),
                    [dot],
                    [switch(calendar.shown).align(Align::Center, Align::Center)],
                    Some(told(Message::ShowCalendar(
                        calendar.id.clone(),
                        !calendar.shown,
                    ))),
                )
                .key(format!("calendar-{}", calendar.id))
            });
        let rows: Vec<View<Shown>> = std::iter::once(status)
            .chain(books)
            .chain(calendars)
            .collect();
        preferences_group(
            account.name.clone(),
            if account.url.is_empty() {
                account.address.clone()
            } else {
                account.url.clone()
            },
            None,
            [boxed_list(false, None, rows)],
        )
        .key(account.id.clone())
    }

    fn ask_removal(&self, id: &str) {
        let account = self.read.accounts.iter().find(|account| account.id == id);
        let name = account
            .map(|account| account.name.clone())
            .unwrap_or_default();
        let gone = if account.is_some_and(|account| account.url.is_empty()) {
            gettext("Its mail is taken off this device; it stays on the server.")
        } else if account.is_some_and(|account| !account.address.is_empty()) {
            gettext(
                "Its mail, contacts and events are taken off this device; they stay on the server.",
            )
        } else {
            gettext("Its contacts and events are taken off this device; they stay on the server.")
        };
        self.sender.send(Shown::Ask(Rc::new(Asked::new(
            gettext_f("Remove {name}?", &[("name", &name)]),
            gone,
            vec![
                Reply::close(gettext("Cancel")),
                Reply::new(
                    gettext("Remove"),
                    Answer::Destructive,
                    told(Message::Remove(id.to_owned())),
                ),
            ],
        ))));
    }
}

fn kind_choice() -> View<Shown> {
    let kind = |kind: Kind, title: String, subtitle: String, key: &'static str| {
        action_row(
            title,
            subtitle,
            [],
            [icon("go-next-symbolic", 16.0)
                .align(Align::Center, Align::Center)
                .into()],
            Some(told(Message::Kind(kind))),
        )
        .key(key)
    };
    preferences_group(
        "",
        gettext("What the account holds"),
        None,
        [boxed_list(
            false,
            None,
            [
                kind(
                    Kind::Mail,
                    gettext("Mail"),
                    gettext("An IMAP and SMTP account"),
                    "mail",
                ),
                kind(
                    Kind::ContactsAndCalendars,
                    gettext("Contacts and Calendars"),
                    gettext("A CardDAV or CalDAV server"),
                    "contacts-and-calendars",
                ),
            ],
        )],
    )
}

fn form_field(
    ui: &Ui,
    form: &Form,
    id: &'static str,
    title: String,
    text: &str,
    edited: fn(String) -> Message,
) -> View<Shown> {
    let draft = format!("online-accounts:{id}");
    let focused = ui.draft(&draft).is_some();
    let field = entry(text)
        .on_input(move |text| told(edited(text)))
        .on_submit(told(Message::Confirm))
        .on_focus(move |focus| {
            if focus {
                Shown::Draft(draft.clone(), String::new())
            } else {
                Shown::Undraft(draft.clone())
            }
        })
        .enabled(!form.waiting)
        .align(Align::Fill, Align::Center);
    entry_row(title, focused, text.is_empty(), field, []).key(id)
}

fn password_row(ui: &Ui, form: &Form) -> View<Shown> {
    let draft = "online-accounts:password".to_owned();
    let focused = ui.draft(&draft).is_some();
    let password = password_entry(&form.password)
        .on_password_input(|text| told(Message::Password(text)))
        .on_submit(told(Message::Confirm))
        .on_focus(move |focus| {
            if focus {
                Shown::Draft(draft.clone(), String::new())
            } else {
                Shown::Undraft(draft.clone())
            }
        })
        .enabled(!form.waiting)
        .align(Align::Fill, Align::Center);
    entry_row(
        gettext("Password"),
        focused,
        form.password.is_empty(),
        password,
        [],
    )
    .key("password")
}

/// The form of a mail account: its address and password, and the servers
/// that are otherwise found from the address.
fn mail_form(ui: &Ui, form: &Form) -> Vec<View<Shown>> {
    let about = match (&form.refused, form.waiting) {
        (Some(refused), _) => refused.clone(),
        (None, true) => gettext("Looking for the mail servers…"),
        (None, false) => gettext("An app password where the service offers them"),
    };
    let field = |id, title, text: &str, edited| form_field(ui, form, id, title, text, edited);
    let servers = expander_row(
        gettext("Servers"),
        gettext("Found from the address when left empty"),
        [],
        form.servers_shown,
        told(Message::Servers),
        None,
        [
            field("imap", gettext("IMAP Server"), &form.imap, Message::Imap),
            field("smtp", gettext("SMTP Server"), &form.smtp, Message::Smtp),
            field("user", gettext("User Name"), &form.user, Message::User),
        ],
    )
    .key("servers");
    let rows = [
        field(
            "sender",
            gettext("Your Name"),
            &form.sender,
            Message::Sender,
        ),
        field(
            "address",
            gettext("Address"),
            &form.address,
            Message::Address,
        ),
        password_row(ui, form),
    ];
    vec![
        preferences_group("", about, None, [boxed_list(false, None, rows)]).key("mail"),
        preferences_group("", "", None, [boxed_list(false, None, [servers])]).key("servers"),
    ]
}

fn dav_form(ui: &Ui, form: &Form) -> Vec<View<Shown>> {
    let about = match (&form.refused, form.waiting) {
        (Some(refused), _) => refused.clone(),
        (None, true) => gettext("Looking for address books and calendars…"),
        (None, false) => {
            gettext("A CardDAV or CalDAV server; an app password where the service offers them")
        }
    };
    let rows = [
        form_field(
            ui,
            form,
            "server",
            gettext("Server"),
            &form.server,
            Message::Server,
        ),
        form_field(
            ui,
            form,
            "user",
            gettext("User Name"),
            &form.user,
            Message::User,
        ),
        password_row(ui, form),
    ];
    vec![preferences_group("", about, None, [boxed_list(false, None, rows)]).key("dav")]
}

fn form_view(ui: &Ui, form: &Form) -> View<Shown> {
    let groups = match form.kind {
        None => vec![kind_choice()],
        Some(Kind::Mail) => mail_form(ui, form),
        Some(Kind::ContactsAndCalendars) => dav_form(ui, form),
    };
    let content = preferences_page(groups).max_content_size(ui.dialog_room());
    form_dialog(
        gettext("Add Account"),
        DIALOG_WIDTH,
        (gettext("Cancel"), told(Message::Close)),
        (gettext("Add"), form.ready().then(|| told(Message::Confirm))),
        content,
    )
}

impl Page for OnlineAccounts {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::OnlineAccounts(message) => message,
            Shown::Escape if self.adding.is_some() => &Message::Close,
            _ => return,
        };
        match message {
            Message::Kind(_)
            | Message::Server(_)
            | Message::User(_)
            | Message::Password(_)
            | Message::Address(_)
            | Message::Sender(_)
            | Message::Imap(_)
            | Message::Smtp(_)
            | Message::Servers => {
                if let Some(form) = &mut self.adding {
                    form.edit(message);
                }
            }
            Message::Connected(records) => {
                self.following = records.as_ref().map(|records| {
                    let sender = self.sender.clone();
                    records.follow(move |changed| {
                        if matches!(
                            changed,
                            Changed::Accounts | Changed::Contacts | Changed::Calendars
                        ) {
                            sender.send(told(Message::Changed));
                        }
                    })
                });
                self.records.clone_from(records);
                self.reread();
            }
            Message::Read(read) => self.read = Rc::clone(read),
            Message::Changed => self.reread(),
            Message::Adding => self.adding = Some(Form::default()),
            Message::MailDaysTyped(text) => self.mail_days_typed = Some(text.clone()),
            Message::MailDays(days) => {
                self.mail_days_typed = None;
                if let Some(settings) = &self.settings {
                    #[expect(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "a whole number of days within the schema's range"
                    )]
                    write(settings, MAIL_DAYS, &(days.round() as u32).to_variant());
                }
            }
            Message::Confirm => self.add(),
            Message::Added(Ok(_)) => {
                self.adding = None;
                self.sender.send(Shown::Toast(gettext("Account added")));
            }
            Message::Added(Err(refused)) => {
                if let Some(form) = &mut self.adding {
                    form.waiting = false;
                    form.refused = Some(refused.clone());
                }
            }
            Message::Close => {
                if !self.adding.as_ref().is_some_and(|form| form.waiting) {
                    self.adding = None;
                }
            }
            Message::Sync(id) => {
                let id = id.clone();
                self.ask(gettext("Sync Failed"), async move |records| {
                    records.sync(Some(&id)).await
                });
            }
            Message::Removing(id) => self.ask_removal(id),
            Message::Remove(id) => {
                let id = id.clone();
                self.ask(gettext("Removing Failed"), async move |records| {
                    records.remove_account(&id).await
                });
            }
            Message::ShowBook(id, shown) => {
                let (id, shown) = (id.clone(), *shown);
                self.ask(gettext("Changing Failed"), async move |records| {
                    records.show_book(&id, shown).await
                });
            }
            Message::ShowCalendar(id, shown) => {
                let (id, shown) = (id.clone(), *shown);
                self.ask(gettext("Changing Failed"), async move |records| {
                    records.show_calendar(&id, shown).await
                });
            }
        }
    }

    fn view(&self, _: &Ui) -> View<Shown> {
        let add = overlay![
            row![
                icon("list-add-symbolic", 16.0).align(Align::Center, Align::Center),
                label(gettext("Add")).align(Align::Center, Align::Center),
            ]
            .spacing(6.0)
            .margin(Insets {
                left: 10.0,
                right: 10.0,
                ..Insets::default()
            })
        ]
        .min_size(0.0, 34.0)
        .radius(8.0)
        .hover_background(Paint::Foreground(0.07))
        .pressed_background(Paint::Foreground(0.16))
        .tooltip(gettext("Add an Account"))
        .on_press(told(Message::Adding))
        .enabled(self.records.is_some())
        .align(Align::Center, Align::Center)
        .key("add");
        let description = if self.records.is_none() {
            gettext("The records service is not running")
        } else if self.read.accounts.is_empty() {
            gettext("Mail, contacts and calendars of an account, synced both ways")
        } else {
            gettext("Synced every quarter hour, and as soon as something changes here")
        };
        let mut groups = vec![
            preferences_group(gettext("Accounts"), description, Some(add), None).key("accounts"),
        ];
        groups.extend(
            self.read
                .accounts
                .iter()
                .map(|account| self.account_group(account)),
        );
        if let Some(settings) = &self.settings
            && self
                .read
                .accounts
                .iter()
                .any(|account| !account.address.is_empty())
        {
            let days = settings.uint(MAIL_DAYS);
            let kept = spin_row(
                gettext("Days of Mail Kept Whole"),
                gettext("To read without a network; older mail is fetched as it is opened"),
                self.mail_days_typed.as_deref().unwrap_or(&days.to_string()),
                f64::from(days),
                Steps::new(0.0, MOST_MAIL_DAYS, 1.0),
                |text| told(Message::MailDaysTyped(text)),
                |days| told(Message::MailDays(days)),
            )
            .key(MAIL_DAYS);
            groups.push(
                preferences_group(gettext("Mail"), "", None, [boxed_list(false, None, [kept])])
                    .key("mail"),
            );
        }
        preferences_groups(groups)
    }

    fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        self.adding.as_ref().map(|form| form_view(ui, form))
    }
}

fn refusal(error: &meridian_records::Error, mail: bool) -> String {
    match error.refusal() {
        Some(Refusal::Password) => gettext("The server did not take the user name and password"),
        Some(Refusal::Unreachable) => gettext("The server cannot be reached at this address"),
        Some(Refusal::NothingFound) if mail => {
            gettext("No mail servers were found for this address; type them under Servers")
        }
        Some(Refusal::NothingFound) => {
            gettext("The server has no address books or calendars for this user")
        }
        Some(Refusal::Keyring) => gettext("The password could not be kept in the keyring"),
        None => gettext("The account could not be added"),
    }
}

fn when(at: i64) -> String {
    let (Ok(then), Ok(today)) = (
        glib::DateTime::from_unix_local(at),
        glib::DateTime::now_local(),
    ) else {
        return String::new();
    };
    let pattern = if then.ymd() == today.ymd() {
        "%H:%M"
    } else {
        "%e %b"
    };
    then.format(pattern)
        .map(|text| text.trim().to_owned())
        .unwrap_or_default()
}

fn color(text: &str) -> Paint {
    let text = text.get(..7).filter(|_| text.len() == 9).unwrap_or(text);
    meridian_accent::parse(text).map_or(Paint::Foreground(0.4), |color| {
        Paint::Color(meridian_accent::rgba(color))
    })
}
