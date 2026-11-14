//! Online accounts that contacts and calendars are synced with, as the
//! records service keeps them: added with a server, a user name and a
//! password, each showing how its last sync went, its address books and
//! calendars turned on and off, synced now or removed.

use meridian_toolkit::Widget;
use std::rc::Rc;

use meridian_i18n::{gettext, gettext_f};
use meridian_records::{Account, Book, Calendar, Changed, Following, Records, Refusal};
use meridian_toolkit::{
    Align, Answer, Paint, Secret, Sender, Sides, View, action_row, boxed_list, empty, entry,
    entry_row, form_dialog, icon, label, overlay, preferences_group, preferences_groups,
    preferences_page, row, secret_entry, switch, switch_row,
};

use crate::{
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
    Server(String),
    User(String),
    Password(Secret),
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
}

#[derive(Default)]
struct Form {
    server: String,
    user: String,
    password: Secret,
    waiting: bool,
    refused: Option<String>,
}

impl Form {
    fn ready(&self) -> bool {
        !self.waiting
            && !self.server.trim().is_empty()
            && !self.user.trim().is_empty()
            && !self.password.is_empty()
    }
}

struct OnlineAccounts {
    sender: Sender<Shown>,
    records: Option<Records>,
    following: Option<Following>,
    read: Rc<Read>,
    adding: Option<Form>,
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
        let (server, user, password) = (
            form.server.trim().to_owned(),
            form.user.trim().to_owned(),
            form.password.clone(),
        );
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let added = records
                .add_account("", &server, &user, password.as_str())
                .await
                .map_err(|error| refusal(&error));
            sender.send(told(Message::Added(added)));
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
            account.user.clone(),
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
                    .least(DOT, DOT)
                    .radius(DOT / 2.0)
                    .fill(color(&calendar.color))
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
            account.url.clone(),
            None,
            [boxed_list(false, None, rows)],
        )
        .key(account.id.clone())
    }

    fn ask_removal(&self, id: &str) {
        let name = self
            .read
            .accounts
            .iter()
            .find(|account| account.id == id)
            .map(|account| account.name.clone())
            .unwrap_or_default();
        self.sender.send(Shown::Ask(Rc::new(Asked::new(
            gettext_f("Remove {name}?", &[("name", &name)]),
            gettext("Its contacts and events are taken off this device; they stay on the server."),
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

fn form_view(ui: &Ui, form: &Form) -> View<Shown> {
    let waiting = form.waiting;
    let field = |id: &'static str, title: String, text: &str, edited: fn(String) -> Message| {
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
            .sensitive(!waiting)
            .align(Align::Fill, Align::Center);
        entry_row(title, focused, text.is_empty(), field, []).key(id)
    };
    let draft = "online-accounts:password".to_owned();
    let focused = ui.draft(&draft).is_some();
    let password = secret_entry(&form.password)
        .on_secret_input(|text| told(Message::Password(text)))
        .on_submit(told(Message::Confirm))
        .on_focus(move |focus| {
            if focus {
                Shown::Draft(draft.clone(), String::new())
            } else {
                Shown::Undraft(draft.clone())
            }
        })
        .sensitive(!waiting)
        .align(Align::Fill, Align::Center);
    let rows = vec![
        field("server", gettext("Server"), &form.server, Message::Server),
        field("user", gettext("User Name"), &form.user, Message::User),
        entry_row(
            gettext("Password"),
            focused,
            form.password.is_empty(),
            password,
            [],
        )
        .key("password"),
    ];
    let about = match (&form.refused, waiting) {
        (Some(refused), _) => refused.clone(),
        (None, true) => gettext("Looking for address books and calendars…"),
        (None, false) => {
            gettext("A CardDAV or CalDAV server; an app password where the service offers them")
        }
    };
    let content = preferences_page([preferences_group(
        "",
        about,
        None,
        [boxed_list(false, None, rows)],
    )])
    .grows_to(ui.dialog_room());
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
            Message::Server(text) => {
                if let Some(form) = &mut self.adding {
                    form.server.clone_from(text);
                }
            }
            Message::User(text) => {
                if let Some(form) = &mut self.adding {
                    form.user.clone_from(text);
                }
            }
            Message::Password(secret) => {
                if let Some(form) = &mut self.adding {
                    form.password = secret.clone();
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
            .margin(Sides {
                left: 10.0,
                right: 10.0,
                ..Sides::default()
            })
        ]
        .least(0.0, 34.0)
        .radius(8.0)
        .hovered_fill(Paint::Current(0.07))
        .pressed_fill(Paint::Current(0.16))
        .tooltip(gettext("Add an Account"))
        .on_press(told(Message::Adding))
        .sensitive(self.records.is_some())
        .align(Align::Center, Align::Center)
        .key("add");
        let description = if self.records.is_none() {
            gettext("The records service is not running")
        } else if self.read.accounts.is_empty() {
            gettext("Contacts and calendars of a server, synced both ways")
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
        preferences_groups(groups)
    }

    fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        self.adding.as_ref().map(|form| form_view(ui, form))
    }
}

fn refusal(error: &meridian_records::Error) -> String {
    match error.refusal() {
        Some(Refusal::Password) => gettext("The server did not take the user name and password"),
        Some(Refusal::Unreachable) => gettext("The server cannot be reached at this address"),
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
    meridian_accent::parse(text).map_or(Paint::Current(0.4), |color| {
        Paint::Color(meridian_accent::rgba(color))
    })
}
