//! Online accounts that mail, contacts and calendars are synced with, as
//! the records service keeps them: a mail account added with its address
//! and password, its servers found from the address unless typed; one of
//! contacts and calendars with a server, a user name and a password. Each
//! shows how its last sync went, its address books and calendars turned on
//! and off, synced now or removed.

use meridian_i18n::tr;
use std::rc::Rc;

use meridian_config::groups;
use meridian_records::{Account, Book, Calendar, Changed, Records, Refusal};
use meridian_toolkit::{
    Align, Answer, Insets, Paint, Secret, Sender, Steps, Task, View, Widget, WidgetAccess,
    WidgetInput, WidgetLayout, WidgetLook, empty, entry, entry_row, expander_row, form_dialog,
    icon, label, list_row, overlay, password_entry, row, section, sections, spin_row, switch,
    switch_row,
};

use crate::{
    config,
    rows::row_button,
    window::{Asked, Message as Shown, Page, Reply, Ui},
};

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
    /// Retries adding a DAV account over unencrypted HTTP after user confirmation.
    ConfirmInsecure,
    /// Retries adding a mail account using external SRV servers confirmed by the user.
    ConfirmExternal {
        imap: String,
        smtp: String,
    },
    /// What came of adding the account.
    Added(Result<String, AddFailure>),
    Close,
    Sync(String),
    /// Asks whether the account is to be removed.
    Removing(String),
    Remove(String),
    /// An address book or calendar shown or hidden.
    ShowBook(String, bool),
    ShowCalendar(String, bool),
    MailDays(f64),
}

/// Why adding an account failed, or needs user confirmation before retrying.
#[derive(Clone)]
pub enum AddFailure {
    Message(String),
    Insecure,
    ExternalServer { imap: String, smtp: String },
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
                    let name = meridian_desktop::system::real_name();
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
    following: Option<Task>,
    read: Rc<Read>,
    adding: Option<Form>,
}

fn told(message: Message) -> Shown {
    Shown::OnlineAccounts(message)
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let connected = sender.clone();
    meridian_loop::spawn(async move {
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
    })
}

impl OnlineAccounts {
    fn reread(&self) {
        let (Some(records), sender) = (self.records.clone(), self.sender.clone()) else {
            return;
        };
        meridian_loop::spawn(async move {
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
        meridian_loop::spawn(async move {
            if let Err(error) = asked(records).await {
                sender.send(Shown::Ask(Rc::new(Asked::failure(
                    failed,
                    error.to_string(),
                ))));
            }
        });
    }

    fn add(&mut self, allow_insecure: bool) {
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
        meridian_loop::spawn(async move {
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
                None if allow_insecure => {
                    records
                        .add_insecure_account("", &server, &user, password.as_str())
                        .await
                }
                None => {
                    records
                        .add_account("", &server, &user, password.as_str())
                        .await
                }
            };
            let outcome = added.map_err(|error| {
                if !allow_insecure && error.refusal() == Some(Refusal::Insecure) {
                    AddFailure::Insecure
                } else if let Some((imap, smtp)) = error.external_servers() {
                    AddFailure::ExternalServer { imap, smtp }
                } else {
                    AddFailure::Message(refusal(&error, mail_kind))
                }
            });
            sender.send(told(Message::Added(outcome)));
        });
    }

    fn account_group(&self, account: &Account) -> View<Shown> {
        let state = if !account.problem.is_empty() {
            account.problem.clone()
        } else if account.synced == 0 {
            tr!("not-synced-yet")
        } else {
            tr!("synced-when", when = &when(account.synced))
        };
        let status = list_row(if account.url.is_empty() {
            tr!("mail")
        } else {
            account.user.clone()
        })
        .subtitle(state)
        .prefix(
            icon(
                if account.problem.is_empty() {
                    "object-select-symbolic"
                } else {
                    "dialog-warning-symbolic"
                },
                16.0,
            )
            .align(Align::Center, Align::Center),
        )
        .suffix(row_button(
            "view-refresh-symbolic",
            &tr!("sync-now"),
            told(Message::Sync(account.id.clone())),
        ))
        .suffix(row_button(
            "user-trash-symbolic",
            &tr!("remove"),
            told(Message::Removing(account.id.clone())),
        ))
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
                    book.shown,
                    told(Message::ShowBook(book.id.clone(), !book.shown)),
                )
                .subtitle(tr!("address-book"))
                .key(format!("book-{}", book.id))
                .into()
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
                list_row(calendar.name.clone())
                    .subtitle(tr!("calendar"))
                    .prefix(dot)
                    .suffix(switch(calendar.shown).align(Align::Center, Align::Center))
                    .on_press(told(Message::ShowCalendar(
                        calendar.id.clone(),
                        !calendar.shown,
                    )))
                    .key(format!("calendar-{}", calendar.id))
                    .into()
            });
        let rows: Vec<View<Shown>> = std::iter::once(View::from(status))
            .chain(books)
            .chain(calendars)
            .collect();
        section(account.name.clone())
            .description(if account.url.is_empty() {
                account.address.clone()
            } else {
                account.url.clone()
            })
            .rows(rows)
            .key(account.id.clone())
            .into()
    }

    fn ask_insecure(&mut self) {
        let server = self
            .adding
            .as_mut()
            .map(|form| {
                form.waiting = false;
                form.server.trim().to_owned()
            })
            .unwrap_or_default();
        self.sender.send(Shown::Ask(Rc::new(Asked::new(
            tr!("unencrypted-connection"),
            tr!("the-server-uses-unencrypted-http", server = &server),
            vec![
                Reply::close(tr!("cancel")),
                Reply::new(
                    tr!("connect-anyway"),
                    Answer::Destructive,
                    told(Message::ConfirmInsecure),
                ),
            ],
        ))));
    }

    fn ask_external_server(&mut self, imap: &str, smtp: &str) {
        if let Some(form) = &mut self.adding {
            form.waiting = false;
        }
        let mut hosts = Vec::new();
        for url in [imap, smtp] {
            if !url.is_empty() && !hosts.contains(&url) {
                hosts.push(url);
            }
        }
        let servers = hosts.join(", ");
        self.sender.send(Shown::Ask(Rc::new(Asked::new(
            tr!("external-mail-server"),
            tr!("mail-servers-outside-domain", servers = &servers),
            vec![
                Reply::close(tr!("cancel")),
                Reply::new(
                    tr!("connect-anyway"),
                    Answer::Destructive,
                    told(Message::ConfirmExternal {
                        imap: imap.to_owned(),
                        smtp: smtp.to_owned(),
                    }),
                ),
            ],
        ))));
    }

    fn confirm_external(&mut self, imap: &str, smtp: &str) {
        if let Some(form) = &mut self.adding {
            if !imap.is_empty() {
                imap.clone_into(&mut form.imap);
            }
            if !smtp.is_empty() {
                smtp.clone_into(&mut form.smtp);
            }
        }
        self.add(false);
    }

    fn ask_removal(&self, id: &str) {
        let account = self.read.accounts.iter().find(|account| account.id == id);
        let name = account
            .map(|account| account.name.clone())
            .unwrap_or_default();
        let gone = if account.is_some_and(|account| account.url.is_empty()) {
            tr!("its-mail-is-taken-off-this")
        } else if account.is_some_and(|account| !account.address.is_empty()) {
            tr!("its-mail-contacts-and-events-are")
        } else {
            tr!("its-contacts-and-events-are-taken")
        };
        self.sender.send(Shown::Ask(Rc::new(Asked::new(
            tr!("remove-name", name = &name),
            gone,
            vec![
                Reply::close(tr!("cancel")),
                Reply::new(
                    tr!("remove"),
                    Answer::Destructive,
                    told(Message::Remove(id.to_owned())),
                ),
            ],
        ))));
    }
}

fn kind_choice() -> View<Shown> {
    let kind = |kind: Kind, title: String, subtitle: String, key: &'static str| {
        list_row(title)
            .subtitle(subtitle)
            .on_press(told(Message::Kind(kind)))
            .key(key)
    };
    section("")
        .description(tr!("what-the-account-holds"))
        .rows([
            kind(
                Kind::Mail,
                tr!("mail"),
                tr!("an-imap-and-smtp-account"),
                "mail",
            ),
            kind(
                Kind::ContactsAndCalendars,
                tr!("contacts-and-calendars"),
                tr!("a-carddav-or-caldav-server"),
                "contacts-and-calendars",
            ),
        ])
        .into()
}

fn form_field(
    form: &Form,
    id: &'static str,
    title: String,
    text: &str,
    edited: fn(String) -> Message,
) -> View<Shown> {
    let draft = format!("online-accounts:{id}");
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
    entry_row(title, field).key(id).into()
}

fn password_row(form: &Form) -> View<Shown> {
    let draft = "online-accounts:password".to_owned();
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
    entry_row(tr!("password"), password).key("password").into()
}

/// The form of a mail account: its address and password, and the servers
/// that are otherwise found from the address.
fn mail_form(form: &Form) -> Vec<View<Shown>> {
    let about = match (&form.refused, form.waiting) {
        (Some(refused), _) => refused.clone(),
        (None, true) => tr!("looking-for-the-mail-servers"),
        (None, false) => tr!("an-app-password-where-the-service"),
    };
    let field = |id, title, text: &str, edited| form_field(form, id, title, text, edited);
    let servers = expander_row(
        tr!("servers"),
        [
            field("imap", tr!("imap-server"), &form.imap, Message::Imap),
            field("smtp", tr!("smtp-server"), &form.smtp, Message::Smtp),
            field("user", tr!("user-name"), &form.user, Message::User),
        ],
    )
    .expanded(form.servers_shown, told(Message::Servers))
    .subtitle(tr!("found-from-the-address-when-left"))
    .key("servers");
    let rows = [
        field("sender", tr!("your-name"), &form.sender, Message::Sender),
        field("address", tr!("address"), &form.address, Message::Address),
        password_row(form),
    ];
    vec![
        section("").description(about).rows(rows).key("mail").into(),
        section("").rows([servers]).key("servers").into(),
    ]
}

fn dav_form(form: &Form) -> Vec<View<Shown>> {
    let about = match (&form.refused, form.waiting) {
        (Some(refused), _) => refused.clone(),
        (None, true) => tr!("looking-for-address-books-and-calendars"),
        (None, false) => {
            tr!("a-carddav-or-caldav-server-an")
        }
    };
    let rows = [
        form_field(form, "server", tr!("server"), &form.server, Message::Server),
        form_field(form, "user", tr!("user-name"), &form.user, Message::User),
        password_row(form),
    ];
    vec![section("").description(about).rows(rows).key("dav").into()]
}

fn form_view(ui: &Ui, form: &Form) -> View<Shown> {
    let groups = match form.kind {
        None => vec![kind_choice()],
        Some(Kind::Mail) => mail_form(form),
        Some(Kind::ContactsAndCalendars) => dav_form(form),
    };
    let content = sections(groups)
        .scrolled()
        .max_content_size(ui.dialog_room());
    form_dialog(tr!("add-account"), content)
        .width(DIALOG_WIDTH)
        .cancel(tr!("cancel"), told(Message::Close))
        .confirm(tr!("add"), form.ready().then(|| told(Message::Confirm)))
        .into()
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
                self.following = records.clone().map(|records| {
                    let sender = self.sender.clone();
                    self.sender.spawn(async move {
                        match records.follow().await {
                            Ok(mut changes) => {
                                while let Some(changed) = changes.next().await {
                                    if matches!(
                                        changed,
                                        Changed::Accounts | Changed::Contacts | Changed::Calendars
                                    ) {
                                        sender.send(told(Message::Changed));
                                    }
                                }
                            }
                            Err(error) => tracing::warn!("cannot follow the records: {error}"),
                        }
                        told(Message::Connected(None))
                    })
                });
                self.records.clone_from(records);
                self.reread();
            }
            Message::Read(read) => self.read = Rc::clone(read),
            Message::Changed => self.reread(),
            Message::Adding => self.adding = Some(Form::default()),
            Message::MailDays(days) => {
                let days = days.round() as u32;
                config::change::<groups::Records>(move |records| records.mail_days = days);
            }
            Message::Confirm => self.add(false),
            Message::ConfirmInsecure => self.add(true),
            Message::ConfirmExternal { imap, smtp } => self.confirm_external(imap, smtp),
            Message::Added(Ok(_)) => {
                self.adding = None;
                self.sender.send(Shown::Toast(tr!("account-added")));
            }
            Message::Added(Err(AddFailure::Insecure)) => self.ask_insecure(),
            Message::Added(Err(AddFailure::ExternalServer { imap, smtp })) => {
                self.ask_external_server(imap, smtp);
            }
            Message::Added(Err(AddFailure::Message(refused))) => {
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
                self.ask(tr!("sync-failed"), async move |records| {
                    records.sync(Some(&id)).await
                });
            }
            Message::Removing(id) => self.ask_removal(id),
            Message::Remove(id) => {
                let id = id.clone();
                self.ask(tr!("removing-failed"), async move |records| {
                    records.remove_account(&id).await
                });
            }
            Message::ShowBook(id, shown) => {
                let (id, shown) = (id.clone(), *shown);
                self.ask(tr!("changing-failed"), async move |records| {
                    records.show_book(&id, shown).await
                });
            }
            Message::ShowCalendar(id, shown) => {
                let (id, shown) = (id.clone(), *shown);
                self.ask(tr!("changing-failed"), async move |records| {
                    records.show_calendar(&id, shown).await
                });
            }
        }
    }

    fn view(&self, _: &Ui) -> View<Shown> {
        let add = overlay![
            row![
                icon("list-add-symbolic", 16.0).align(Align::Center, Align::Center),
                label(tr!("add")).align(Align::Center, Align::Center),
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
        .tooltip(tr!("add-an-account"))
        .on_press(told(Message::Adding))
        .enabled(self.records.is_some())
        .align(Align::Center, Align::Center)
        .key("add");
        let description = if self.records.is_none() {
            tr!("the-records-service-is-not-running")
        } else if self.read.accounts.is_empty() {
            tr!("mail-contacts-and-calendars-of-an")
        } else {
            tr!("synced-every-quarter-hour-and-as")
        };
        let mut groups: Vec<View<_>> = vec![
            section(tr!("accounts"))
                .description(description)
                .suffix(add)
                .key("accounts")
                .into(),
        ];
        groups.extend(
            self.read
                .accounts
                .iter()
                .map(|account| self.account_group(account)),
        );
        if self
            .read
            .accounts
            .iter()
            .any(|account| !account.address.is_empty())
        {
            let days = config::get::<groups::Records>().mail_days;
            let kept = spin_row(
                tr!("days-of-mail-kept-whole"),
                f64::from(days),
                Steps::new(0.0, f64::from(groups::Records::MOST_MAIL_DAYS), 1.0),
                |days| told(Message::MailDays(days)),
            )
            .subtitle(tr!("to-read-without-a-network-older"))
            .key("mail-days");
            groups.push(section(tr!("mail")).rows([kept]).key("mail").into());
        }
        sections(groups).into()
    }

    fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        self.adding.as_ref().map(|form| form_view(ui, form))
    }
}

fn refusal(error: &meridian_records::Error, mail: bool) -> String {
    match error.refusal() {
        Some(Refusal::Password) => tr!("the-server-did-not-take-the"),
        Some(Refusal::Unreachable) => tr!("the-server-cannot-be-reached-at"),
        Some(Refusal::NothingFound) if mail => {
            tr!("no-mail-servers-were-found-for")
        }
        Some(Refusal::NothingFound) => {
            tr!("the-server-has-no-address-books")
        }
        Some(Refusal::Keyring) => tr!("the-password-could-not-be-kept"),
        Some(Refusal::Insecure) => tr!("the-server-is-not-encrypted"),
        Some(Refusal::ExternalServer) => tr!("external-mail-server-refused"),
        None => tr!("the-account-could-not-be-added"),
    }
}

fn when(at: i64) -> String {
    let Ok(then) = jiff::Timestamp::from_second(at) else {
        return String::new();
    };
    let then = then.to_zoned_datetime(jiff::tz::TimeZone::system());
    if then.date() == meridian_time::now().date() {
        let clock = match config::get::<groups::Panel>().clock_format {
            groups::HourFormat::TwelveHour => meridian_time::Clock::TwelveHour,
            groups::HourFormat::TwentyFourHour => meridian_time::Clock::TwentyFourHour,
        };
        meridian_time::time(then.time(), clock, false)
    } else {
        meridian_time::date(then.date(), meridian_time::Written::ShortDayMonth)
    }
}

fn color(text: &str) -> Paint {
    let text = text.get(..7).filter(|_| text.len() == 9).unwrap_or(text);
    meridian_accent::parse(text).map_or(Paint::Foreground(0.4), |color| {
        Paint::Color(meridian_accent::rgba(color))
    })
}
