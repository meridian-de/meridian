//! The accounts. The one in use: its picture and name, its password, and
//! the PIN that unlocks the screen in place of the password, which mdm
//! keeps. The others, for administrators: added, removed and made
//! administrators or not. Accounts are the account service's; the password
//! is changed through passwd, and the PIN through mdm, each taking the
//! password.

use std::{path::PathBuf, rc::Rc};

use meridian_dm::pin;
use meridian_i18n::{gettext, gettext_f, ngettext_f};
use meridian_toolkit::{
    Align, Answer, Secret, Sender, View, action_row, alert, avatar, boxed_list, entry, entry_row,
    form_dialog, preferences_group, preferences_page, secret_entry, style::Style, switch,
    switch_row,
};
use zeroize::Zeroizing;

use crate::{
    accounts::{self, Account, AccountError},
    bus,
    chooser::{self, Asked as Choose},
    passwd::{self, Changed},
    rows::{button_row, row_button, text_row},
    window::{Message as Shown, Page, Ui},
};

const AVATAR: f32 = 48.0;
const SMALL_AVATAR: f32 = 32.0;
const DIALOG_WIDTH: f32 = 420.0;
const NAME: &str = "users:name";

#[derive(Clone)]
pub enum Message {
    /// What mdm said of the PIN, none when it could not be asked.
    Known(Option<pin::Reply>),
    Read(gio::DBusConnection, Rc<Vec<Account>>),
    Ask(Asked),
    Password(Secret),
    Pin(Secret),
    Again(Secret),
    Confirm,
    Close,
    /// What mdm made of the form, none when it could not be asked.
    Answered(Option<pin::Reply>),
    Rename(String),
    ChoosePicture,
    /// The picture chosen, made ready for the account service.
    Picture(PathBuf),
    ForgetPicture,
    /// The account in use given the picture in this file, or none for an
    /// empty path.
    PictureSet(PathBuf),
    ChangePassword,
    Current(Secret),
    New(Secret),
    NewAgain(Secret),
    PasswordChanged(Changed),
    AddAccount,
    FullName(String),
    Login(String),
    MadeAdministrator(bool),
    AccountPassword(Secret),
    AccountAgain(Secret),
    /// An account made an administrator or not, by its path.
    Administrator(String, bool),
    Remove(String),
    /// The account asked about removed, its files too or not.
    RemoveConfirmed(bool),
    /// What the account service said to what it was asked: what to tell,
    /// or why it refused.
    Done(Result<String, AccountError>),
}

/// What the PIN form asks for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// A PIN, the first or in place of the one kept.
    Set,
    Remove,
}

enum Kept {
    Reading,
    Unkept,
    Known { length: Option<u8>, left: u8 },
}

#[derive(Default)]
struct Asking {
    waiting: bool,
    refused: Option<String>,
    wrong: u32,
}

struct PinForm {
    asked: Asked,
    password: Secret,
    pin: Secret,
    again: Secret,
    asking: Asking,
}

impl PinForm {
    fn ready(&self) -> bool {
        !self.asking.waiting
            && !self.password.is_empty()
            && (self.asked == Asked::Remove
                || pin::valid(self.pin.as_str()) && self.pin.as_str() == self.again.as_str())
    }

    fn trouble(&self) -> String {
        if let Some(refused) = &self.asking.refused {
            return refused.clone();
        }
        let (typed, again) = (self.pin.as_str(), self.again.as_str());
        // Too short is only not done yet.
        let wrong = typed.len() > pin::LONGEST || !typed.bytes().all(|byte| byte.is_ascii_digit());
        if self.asked == Asked::Set && wrong {
            gettext("A PIN is 4 to 12 digits")
        } else if self.asked == Asked::Set && !again.is_empty() && typed != again {
            gettext("The PINs differ")
        } else {
            String::new()
        }
    }
}

#[derive(Default)]
struct PasswordForm {
    current: Secret,
    new: Secret,
    again: Secret,
    asking: Asking,
}

impl PasswordForm {
    fn ready(&self) -> bool {
        !self.asking.waiting
            && !self.current.is_empty()
            && !self.new.is_empty()
            && self.new.as_str() == self.again.as_str()
    }
}

#[derive(Default)]
struct AccountForm {
    name: String,
    login: Option<String>,
    administrator: bool,
    password: Secret,
    again: Secret,
    asking: Asking,
}

impl AccountForm {
    fn login(&self) -> String {
        self.login
            .clone()
            .unwrap_or_else(|| accounts::login_for(&self.name))
    }

    fn ready(&self, taken: &[Account]) -> bool {
        let login = self.login();
        !self.asking.waiting
            && !self.name.trim().is_empty()
            && accounts::valid_login(&login)
            && !taken.iter().any(|account| account.login == login)
            && !self.password.is_empty()
            && self.password.as_str() == self.again.as_str()
    }

    fn trouble(&self, taken: &[Account]) -> String {
        if let Some(refused) = &self.asking.refused {
            return refused.clone();
        }
        let login = self.login();
        if !login.is_empty() && !accounts::valid_login(&login) {
            gettext("A login is lower case letters, digits, - and _, not starting with a digit")
        } else if taken.iter().any(|account| account.login == login) {
            gettext("An account has that login")
        } else if !self.again.is_empty() && self.password.as_str() != self.again.as_str() {
            gettext("The passwords differ")
        } else {
            String::new()
        }
    }
}

enum Open {
    Pin(PinForm),
    Password(PasswordForm),
    Account(AccountForm),
    Removing(Account),
}

struct Users {
    sender: Sender<Shown>,
    user: String,
    connection: Option<gio::DBusConnection>,
    accounts: Rc<Vec<Account>>,
    picture: Option<PathBuf>,
    kept: Kept,
    open: Option<Open>,
}

fn told(message: Message) -> Shown {
    Shown::Users(message)
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let user = glib::user_name().to_string_lossy().into_owned();
    let told_read = sender.clone();
    let own = user.clone();
    bus::follow(accounts::SERVICE, move |connection, running| {
        let (connection, told_read, own) = (connection.clone(), told_read.clone(), own.clone());
        glib::spawn_future_local(async move {
            let read = if running {
                accounts::read(&connection, &own).await
            } else {
                Vec::new()
            };
            told_read.send(told(Message::Read(connection, Rc::new(read))));
        });
    });
    let users = Users {
        sender: sender.clone(),
        user,
        connection: None,
        accounts: Rc::default(),
        picture: None,
        kept: Kept::Reading,
        open: None,
    };
    users.read_pin();
    Box::new(users)
}

impl Users {
    fn own(&self) -> Option<&Account> {
        self.accounts
            .first()
            .filter(|account| account.login == self.user)
    }

    fn administrator(&self) -> bool {
        self.own().is_some_and(|own| own.administrator)
    }

    fn read_pin(&self) {
        self.ask_pin(pin::Request::State, Message::Known);
    }

    fn ask_pin(&self, request: pin::Request, answered: fn(Option<pin::Reply>) -> Message) {
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let reply = gio::spawn_blocking(move || pin::ask(&request))
                .await
                .ok()
                .and_then(|reply| {
                    reply
                        .inspect_err(|error| tracing::debug!("mdm keeps no PIN here: {error}"))
                        .ok()
                });
            sender.send(told(answered(reply)));
        });
    }

    fn ask_accounts<F>(&self, done: String, asking: impl FnOnce(gio::DBusConnection) -> F + 'static)
    where
        F: Future<Output = Result<(), AccountError>> + 'static,
    {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let answer = asking(connection).await.map(|()| done);
            sender.send(told(Message::Done(answer)));
        });
    }

    fn confirm_pin(&mut self) {
        let Some(Open::Pin(form)) = self.open.as_mut().filter(|open| match open {
            Open::Pin(form) => form.ready(),
            _ => false,
        }) else {
            return;
        };
        let password = Zeroizing::new(form.password.as_str().to_owned());
        let request = match form.asked {
            Asked::Set => pin::Request::Set {
                password,
                pin: Zeroizing::new(form.pin.as_str().to_owned()),
            },
            Asked::Remove => pin::Request::Remove { password },
        };
        form.asking.waiting = true;
        form.asking.refused = None;
        self.ask_pin(request, Message::Answered);
    }

    fn pin_answered(&mut self, reply: Option<&pin::Reply>) {
        let Some(Open::Pin(form)) = &mut self.open else {
            return;
        };
        form.asking.waiting = false;
        form.asking.refused = Some(match reply {
            Some(pin::Reply::Done) => {
                let done = match form.asked {
                    Asked::Set => gettext("PIN set"),
                    Asked::Remove => gettext("PIN removed"),
                };
                self.open = None;
                self.sender.send(Shown::Toast(done));
                self.read_pin();
                return;
            }
            Some(pin::Reply::WrongPassword) => {
                form.password = Secret::default();
                form.asking.wrong += 1;
                gettext("The password is wrong")
            }
            Some(pin::Reply::Invalid) => gettext("A PIN is 4 to 12 digits"),
            Some(pin::Reply::Failed { text }) => text.clone(),
            _ => gettext("The login manager did not answer"),
        });
    }

    fn confirm(&mut self) {
        match &mut self.open {
            Some(Open::Pin(_)) => self.confirm_pin(),
            Some(Open::Password(form)) if form.ready() => {
                form.asking.waiting = true;
                form.asking.refused = None;
                let current = Zeroizing::new(form.current.as_str().to_owned());
                let new = Zeroizing::new(form.new.as_str().to_owned());
                let sender = self.sender.clone();
                glib::spawn_future_local(async move {
                    let changed = gio::spawn_blocking(move || passwd::change(&current, &new))
                        .await
                        .unwrap_or_else(|_| Changed::Failed(gettext("passwd did not answer")));
                    sender.send(told(Message::PasswordChanged(changed)));
                });
            }
            Some(Open::Account(form)) if form.ready(&self.accounts) => {
                form.asking.waiting = true;
                form.asking.refused = None;
                let (login, name, administrator) = (
                    form.login(),
                    form.name.trim().to_owned(),
                    form.administrator,
                );
                let password = Zeroizing::new(form.password.as_str().to_owned());
                let done = gettext_f("{name} added", &[("name", &name)]);
                self.ask_accounts(done, move |connection| async move {
                    accounts::add(&connection, &login, &name, administrator, password).await
                });
            }
            _ => {}
        }
    }

    fn password_changed(&mut self, changed: &Changed) {
        let Some(Open::Password(form)) = &mut self.open else {
            return;
        };
        form.asking.waiting = false;
        form.asking.refused = Some(match changed {
            Changed::Done => {
                self.open = None;
                self.sender.send(Shown::Toast(gettext("Password changed")));
                return;
            }
            Changed::WrongPassword => {
                form.current = Secret::default();
                form.asking.wrong += 1;
                gettext("The current password is wrong")
            }
            Changed::Refused(reason) => reason.clone(),
            Changed::Failed(text) => text.clone(),
        });
    }

    fn done(&mut self, answer: &Result<String, AccountError>) {
        let asking = match &mut self.open {
            Some(Open::Account(form)) => Some(&mut form.asking),
            _ => None,
        };
        match (answer, asking) {
            (Ok(done), _) => {
                self.open = None;
                self.sender.send(Shown::Toast(done.clone()));
            }
            (Err(refused), Some(asking)) => {
                asking.waiting = false;
                asking.refused = Some(refused.to_string());
            }
            (Err(refused), None) => self.sender.send(Shown::Toast(refused.to_string())),
        }
    }

    fn choose_picture(&self) {
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let chosen = chooser::choose(Choose {
                title: &gettext("Choose a Picture"),
                folder: false,
                multiple: false,
                filters: &[(&gettext("Pictures"), &["image/*"])],
            })
            .await;
            let chosen = match chosen {
                Ok(chosen) => chosen.into_iter().next(),
                Err(error) => {
                    tracing::warn!("no picture was chosen: {error}");
                    None
                }
            };
            let Some(chosen) = chosen else {
                return;
            };
            match accounts::shaped_picture(chosen).await {
                Ok(shaped) => sender.send(told(Message::Picture(shaped))),
                Err(error) => sender.send(Shown::Toast(gettext_f(
                    "The picture cannot be read: {error}",
                    &[("error", &error.to_string())],
                ))),
            }
        });
    }

    fn set_picture(&self, shaped: Option<PathBuf>) {
        let (Some(connection), Some(path)) = (
            self.connection.clone(),
            self.own().map(|own| own.path.clone()),
        ) else {
            return;
        };
        let done = if shaped.is_some() {
            gettext("Picture changed")
        } else {
            gettext("Picture removed")
        };
        let sender = self.sender.clone();
        glib::spawn_future_local(async move {
            let answer = accounts::set_picture(&connection, &path, shaped.as_deref()).await;
            match &answer {
                Ok(()) => sender.send(told(Message::PictureSet(shaped.unwrap_or_default()))),
                Err(_) => {
                    if let Some(shaped) = shaped {
                        let _ = std::fs::remove_file(shaped);
                    }
                }
            }
            sender.send(told(Message::Done(answer.map(|()| done))));
        });
    }

    fn change_account(&mut self, message: &Message) {
        match message {
            Message::Rename(name) => {
                let name = name.trim().to_owned();
                if let Some(path) = self
                    .own()
                    .filter(|own| !name.is_empty() && own.name != name)
                    .map(|own| own.path.clone())
                {
                    self.ask_accounts(gettext("Name changed"), move |connection| async move {
                        accounts::rename(&connection, &path, &name).await
                    });
                }
            }
            Message::Administrator(path, administrator) if self.administrator() => {
                let (path, administrator) = (path.clone(), *administrator);
                let done = if administrator {
                    gettext("Made an administrator")
                } else {
                    gettext("No longer an administrator")
                };
                self.ask_accounts(done, move |connection| async move {
                    accounts::make_administrator(&connection, &path, administrator).await
                });
            }
            Message::Remove(path) if self.administrator() => {
                if let Some(account) = self
                    .accounts
                    .iter()
                    .skip(1)
                    .find(|account| account.path == *path)
                {
                    self.open = Some(Open::Removing(account.clone()));
                }
            }
            Message::RemoveConfirmed(files_too) => {
                let Some(Open::Removing(account)) = self.open.take() else {
                    return;
                };
                let (uid, files_too) = (account.uid, *files_too);
                let done = gettext_f("{name} removed", &[("name", &account.name)]);
                self.ask_accounts(done, move |connection| async move {
                    accounts::remove(&connection, uid, files_too).await
                });
            }
            _ => {}
        }
    }

    fn update_form(&mut self, message: &Message) {
        let Some(open) = &mut self.open else {
            return;
        };
        match (open, message) {
            (
                Open::Pin(form),
                Message::Password(text) | Message::Pin(text) | Message::Again(text),
            ) => {
                form.asking.refused = None;
                let field = match message {
                    Message::Password(_) => &mut form.password,
                    Message::Pin(_) => &mut form.pin,
                    _ => &mut form.again,
                };
                field.clone_from(text);
            }
            (
                Open::Password(form),
                Message::Current(text) | Message::New(text) | Message::NewAgain(text),
            ) => {
                form.asking.refused = None;
                let field = match message {
                    Message::Current(_) => &mut form.current,
                    Message::New(_) => &mut form.new,
                    _ => &mut form.again,
                };
                field.clone_from(text);
            }
            (Open::Account(form), message) => {
                form.asking.refused = None;
                match message {
                    Message::FullName(name) => name.clone_into(&mut form.name),
                    Message::Login(login) => form.login = Some(login.clone()),
                    Message::MadeAdministrator(administrator) => {
                        form.administrator = *administrator;
                    }
                    Message::AccountPassword(text) => form.password.clone_from(text),
                    Message::AccountAgain(text) => form.again.clone_from(text),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn pin_rows(&self, style: &Style) -> Vec<View<Shown>> {
        let (length, left) = match self.kept {
            Kept::Reading => return Vec::new(),
            Kept::Unkept => {
                return vec![
                    action_row(
                        style,
                        gettext("PIN"),
                        gettext("Meridian's login manager keeps PINs, and it is not running"),
                        [],
                        [],
                        None,
                    )
                    .key("unkept"),
                ];
            }
            Kept::Known { length, left } => (length, left),
        };
        let Some(length) = length else {
            return vec![
                button_row(
                    style,
                    None,
                    gettext("Set Up PIN…"),
                    told(Message::Ask(Asked::Set)),
                )
                .key("set-up"),
            ];
        };
        let about = if left == 0 {
            gettext("Too many wrong PINs: unlock with the password once to use it again")
        } else {
            ngettext_f(
                "{length} digit",
                "{length} digits",
                u32::from(length),
                &[("length", &length.to_string())],
            )
        };
        vec![
            action_row(
                style,
                gettext("PIN"),
                about,
                [],
                [
                    row_button(
                        "document-edit-symbolic",
                        &gettext("Change PIN"),
                        told(Message::Ask(Asked::Set)),
                    ),
                    row_button(
                        "user-trash-symbolic",
                        &gettext("Remove PIN"),
                        told(Message::Ask(Asked::Remove)),
                    ),
                ],
                None,
            )
            .key("kept"),
        ]
    }

    fn own_rows(&self, ui: &Ui, style: &Style) -> Vec<View<Shown>> {
        let fallback;
        let (name, login, picture) = if let Some(own) = self.own() {
            (
                own.name.as_str(),
                own.login.as_str(),
                self.picture.as_ref().or(own.picture.as_ref()),
            )
        } else {
            fallback = glib::real_name().to_string_lossy().into_owned();
            let name = if fallback.is_empty() || fallback == "Unknown" {
                self.user.as_str()
            } else {
                fallback.as_str()
            };
            (name, self.user.as_str(), None)
        };
        let picture = picture.filter(|picture| !picture.as_os_str().is_empty());
        let shown_login = if name == login { "" } else { login };
        let mut buttons = Vec::new();
        if self.own().is_some() {
            buttons.push(row_button(
                "camera-photo-symbolic",
                &gettext("Change Picture"),
                told(Message::ChoosePicture),
            ));
            if picture.is_some() {
                buttons.push(row_button(
                    "user-trash-symbolic",
                    &gettext("Remove Picture"),
                    told(Message::ForgetPicture),
                ));
            }
        }
        let mut rows = vec![
            action_row(
                style,
                name.to_owned(),
                shown_login.to_owned(),
                [avatar(AVATAR, name, picture.map(PathBuf::as_path))],
                buttons,
                None,
            )
            .key("account"),
        ];
        if let Some(own) = self.own() {
            rows.push(text_row(
                ui,
                style,
                NAME,
                gettext("Name"),
                &own.name,
                |name| told(Message::Rename(name)),
            ));
        }
        rows.push(
            button_row(
                style,
                None,
                gettext("Change Password…"),
                told(Message::ChangePassword),
            )
            .key("password"),
        );
        rows
    }

    fn others(&self, style: &Style) -> View<Shown> {
        let mut rows: Vec<View<Shown>> = self
            .accounts
            .iter()
            .skip(1)
            .map(|account| {
                let kind = if account.administrator {
                    gettext("Administrator")
                } else {
                    gettext("Standard")
                };
                let subtitle = if account.name == account.login {
                    kind
                } else {
                    format!("{} · {kind}", account.login)
                };
                let administrator = switch(style, account.administrator)
                    .accessible_name(gettext("Administrator"))
                    .tooltip(gettext("Administrator"))
                    .on_press(told(Message::Administrator(
                        account.path.clone(),
                        !account.administrator,
                    )))
                    .key("administrator");
                action_row(
                    style,
                    account.name.clone(),
                    subtitle,
                    [avatar(
                        SMALL_AVATAR,
                        &account.name,
                        account.picture.as_deref(),
                    )],
                    [
                        administrator,
                        row_button(
                            "user-trash-symbolic",
                            &gettext("Remove Account"),
                            told(Message::Remove(account.path.clone())),
                        ),
                    ],
                    None,
                )
                .key(account.path.clone())
            })
            .collect();
        rows.push(
            button_row(
                style,
                Some("list-add-symbolic"),
                gettext("Add Account…"),
                told(Message::AddAccount),
            )
            .key("add"),
        );
        preferences_group(
            gettext("Other Accounts"),
            "",
            None,
            [boxed_list(style, false, None, rows)],
        )
        .key("others")
    }

    fn pin_form(ui: &Ui, style: &Style, form: &PinForm, changing: bool) -> View<Shown> {
        let mut rows = vec![secret_field(
            ui,
            style,
            ("password", gettext("Password")),
            &form.password,
            Message::Password,
            (false, Some(form.asking.wrong), form.asking.waiting),
        )];
        if form.asked == Asked::Set {
            rows.push(secret_field(
                ui,
                style,
                ("pin", gettext("New PIN")),
                &form.pin,
                Message::Pin,
                (true, None, form.asking.waiting),
            ));
            rows.push(secret_field(
                ui,
                style,
                ("again", gettext("New PIN Again")),
                &form.again,
                Message::Again,
                (true, None, form.asking.waiting),
            ));
        }
        let trouble = form.trouble();
        let about = if !trouble.is_empty() {
            trouble
        } else if form.asked == Asked::Remove {
            gettext("Only the password will unlock the screen")
        } else {
            gettext("4 to 12 digits, which unlock the screen. Logging in still takes the password.")
        };
        let (title, confirm) = match form.asked {
            Asked::Set if changing => (gettext("Change PIN"), gettext("Change")),
            Asked::Set => (gettext("Set Up PIN"), gettext("Set Up")),
            Asked::Remove => (gettext("Remove PIN"), gettext("Remove")),
        };
        form_view(ui, style, (title, confirm), about, rows, form.ready())
    }

    fn password_form(ui: &Ui, style: &Style, form: &PasswordForm) -> View<Shown> {
        let waiting = form.asking.waiting;
        let rows = vec![
            secret_field(
                ui,
                style,
                ("current", gettext("Current Password")),
                &form.current,
                Message::Current,
                (false, Some(form.asking.wrong), waiting),
            ),
            secret_field(
                ui,
                style,
                ("new", gettext("New Password")),
                &form.new,
                Message::New,
                (false, None, waiting),
            ),
            secret_field(
                ui,
                style,
                ("new-again", gettext("New Password Again")),
                &form.again,
                Message::NewAgain,
                (false, None, waiting),
            ),
        ];
        let about = form.asking.refused.clone().unwrap_or_else(|| {
            if !form.again.is_empty() && form.new.as_str() != form.again.as_str() {
                gettext("The passwords differ")
            } else {
                gettext("The password logs in and unlocks the screen")
            }
        });
        form_view(
            ui,
            style,
            (gettext("Change Password"), gettext("Change")),
            about,
            rows,
            form.ready(),
        )
    }

    fn account_form(&self, ui: &Ui, style: &Style, form: &AccountForm) -> View<Shown> {
        let waiting = form.asking.waiting;
        let field =
            |id: &'static str, title: String, text: String, edited: fn(String) -> Message| {
                let draft = format!("users:{id}");
                let focused = ui.draft(&draft).is_some();
                let empty = text.is_empty();
                let entry = entry(&text)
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
                entry_row(style, title, focused, empty, entry, []).key(id)
            };
        let rows = vec![
            field(
                "full-name",
                gettext("Full Name"),
                form.name.clone(),
                Message::FullName,
            ),
            field("login", gettext("Login"), form.login(), Message::Login),
            switch_row(
                style,
                gettext("Administrator"),
                gettext("Can add and remove accounts, and change the system"),
                form.administrator,
                told(Message::MadeAdministrator(!form.administrator)),
            )
            .key("administrator"),
            secret_field(
                ui,
                style,
                ("account-password", gettext("Password")),
                &form.password,
                Message::AccountPassword,
                (false, None, waiting),
            ),
            secret_field(
                ui,
                style,
                ("account-again", gettext("Password Again")),
                &form.again,
                Message::AccountAgain,
                (false, None, waiting),
            ),
        ];
        let trouble = form.trouble(&self.accounts);
        let about = if trouble.is_empty() {
            gettext("The account can log in once it is added")
        } else {
            trouble
        };
        form_view(
            ui,
            style,
            (gettext("Add Account"), gettext("Add")),
            about,
            rows,
            form.ready(&self.accounts),
        )
    }
}

fn secret_field(
    ui: &Ui,
    style: &Style,
    (id, title): (&'static str, String),
    typed: &Secret,
    edited: fn(Secret) -> Message,
    (digits, wrong, waiting): (bool, Option<u32>, bool),
) -> View<Shown> {
    let draft = format!("users:{id}");
    let focused = ui.draft(&draft).is_some();
    let entry = secret_entry(typed)
        .on_secret_input(move |text| told(edited(text)))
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
    let entry = if digits { entry.digits() } else { entry };
    let entry = match wrong {
        Some(wrong) => entry.take_focus(wrong),
        None => entry,
    };
    entry_row(style, title, focused, typed.is_empty(), entry, []).key(id)
}

fn form_view(
    ui: &Ui,
    style: &Style,
    (title, confirm): (String, String),
    about: String,
    rows: Vec<View<Shown>>,
    ready: bool,
) -> View<Shown> {
    let content = preferences_page([preferences_group(
        "",
        about,
        None,
        [boxed_list(style, false, None, rows)],
    )])
    .grows_to(ui.dialog_room());
    form_dialog(
        style,
        title,
        DIALOG_WIDTH,
        (gettext("Cancel"), told(Message::Close)),
        (confirm, ready.then(|| told(Message::Confirm))),
        content,
    )
}

impl Page for Users {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::Users(message) => message,
            Shown::Escape if self.open.is_some() => &Message::Close,
            _ => return,
        };
        match message {
            Message::Known(reply) => {
                self.kept = match reply {
                    Some(pin::Reply::State { length, left }) => Kept::Known {
                        length: *length,
                        left: *left,
                    },
                    _ => Kept::Unkept,
                };
            }
            Message::Read(connection, accounts) => {
                self.connection = Some(connection.clone());
                self.accounts = Rc::clone(accounts);
            }
            Message::Ask(asked) => {
                self.open = Some(Open::Pin(PinForm {
                    asked: *asked,
                    password: Secret::default(),
                    pin: Secret::default(),
                    again: Secret::default(),
                    asking: Asking::default(),
                }));
            }
            Message::ChangePassword => self.open = Some(Open::Password(PasswordForm::default())),
            Message::AddAccount if self.administrator() => {
                self.open = Some(Open::Account(AccountForm::default()));
            }
            Message::Confirm => self.confirm(),
            Message::Close => {
                let waiting = match &self.open {
                    Some(Open::Pin(form)) => form.asking.waiting,
                    Some(Open::Password(form)) => form.asking.waiting,
                    Some(Open::Account(form)) => form.asking.waiting,
                    _ => false,
                };
                if !waiting {
                    self.open = None;
                }
            }
            Message::Answered(reply) => self.pin_answered(reply.as_ref()),
            Message::PasswordChanged(changed) => self.password_changed(changed),
            Message::Rename(_)
            | Message::Administrator(..)
            | Message::Remove(_)
            | Message::RemoveConfirmed(_) => self.change_account(message),
            Message::ChoosePicture => self.choose_picture(),
            Message::Picture(shaped) => self.set_picture(Some(shaped.clone())),
            Message::ForgetPicture => self.set_picture(None),
            Message::PictureSet(shaped) => {
                if let Some(shown) = self.picture.replace(shaped.clone())
                    && shown != *shaped
                    && !shown.as_os_str().is_empty()
                {
                    let _ = std::fs::remove_file(shown);
                }
            }
            Message::Done(answer) => self.done(answer),
            Message::Password(_)
            | Message::Pin(_)
            | Message::Again(_)
            | Message::Current(_)
            | Message::New(_)
            | Message::NewAgain(_)
            | Message::FullName(_)
            | Message::Login(_)
            | Message::MadeAdministrator(_)
            | Message::AccountPassword(_)
            | Message::AccountAgain(_) => self.update_form(message),
            Message::AddAccount => {}
        }
    }

    fn view(&self, ui: &Ui, style: &Style) -> View<Shown> {
        let mut groups = vec![
            preferences_group(
                gettext("Your Account"),
                "",
                None,
                [boxed_list(style, false, None, self.own_rows(ui, style))],
            )
            .key("account"),
        ];
        let pins = self.pin_rows(style);
        if !pins.is_empty() {
            groups.push(
                preferences_group(
                    gettext("PIN"),
                    gettext("Unlocks the screen in place of the password"),
                    None,
                    [boxed_list(style, false, None, pins)],
                )
                .key("pin"),
            );
        }
        if self.administrator() {
            groups.push(self.others(style));
        }
        preferences_page(groups)
    }

    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        Some(match self.open.as_ref()? {
            Open::Pin(form) => {
                let changing = matches!(
                    self.kept,
                    Kept::Known {
                        length: Some(_),
                        ..
                    }
                );
                Self::pin_form(ui, style, form, changing)
            }
            Open::Password(form) => Self::password_form(ui, style, form),
            Open::Account(form) => self.account_form(ui, style, form),
            Open::Removing(account) => alert(
                style,
                gettext_f("Remove {name}?", &[("name", &account.name)]),
                gettext("Their files can be kept, or removed with the account."),
                None,
                vec![
                    (gettext("Cancel"), Answer::Plain, told(Message::Close)),
                    (
                        gettext("Keep Files"),
                        Answer::Plain,
                        told(Message::RemoveConfirmed(false)),
                    ),
                    (
                        gettext("Remove Files"),
                        Answer::Destructive,
                        told(Message::RemoveConfirmed(true)),
                    ),
                ],
            ),
        })
    }
}
