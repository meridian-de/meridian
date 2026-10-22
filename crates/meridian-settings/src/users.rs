//! The account in use: its picture and name, and the PIN that unlocks the
//! screen in place of the password, which mdm keeps. Setting, changing and
//! removing the PIN take the password.

use std::path::PathBuf;

use meridian_dm::pin;
use meridian_i18n::{gettext, ngettext_f};
use meridian_toolkit::{
    Align, Secret, Sender, View, action_row, avatar, boxed_list, entry_row, form_dialog,
    preferences_group, preferences_page, secret_entry, style::Style,
};
use zeroize::Zeroizing;

use crate::{
    rows::{button_row, row_button},
    window::{Message as Shown, Page, Ui},
};

const ICONS: &str = "/var/lib/AccountsService/icons";
const AVATAR: f32 = 48.0;
const DIALOG_WIDTH: f32 = 420.0;

#[derive(Clone)]
pub enum Message {
    /// What mdm said of the PIN, none when it could not be asked.
    Known(Option<pin::Reply>),
    Ask(Asked),
    Password(Secret),
    Pin(Secret),
    Again(Secret),
    Confirm,
    Close,
    /// What mdm made of the form, none when it could not be asked.
    Answered(Option<pin::Reply>),
}

/// What the form asks for.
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

struct Form {
    asked: Asked,
    password: Secret,
    pin: Secret,
    again: Secret,
    waiting: bool,
    refused: Option<String>,
    wrong: u32,
}

impl Form {
    fn ready(&self) -> bool {
        !self.waiting
            && !self.password.is_empty()
            && (self.asked == Asked::Remove
                || pin::valid(self.pin.as_str()) && self.pin.as_str() == self.again.as_str())
    }

    fn trouble(&self) -> String {
        if let Some(refused) = &self.refused {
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

struct Users {
    sender: Sender<Shown>,
    user: String,
    name: String,
    picture: Option<PathBuf>,
    kept: Kept,
    form: Option<Form>,
}

fn told(message: Message) -> Shown {
    Shown::Users(message)
}

pub fn page(sender: &Sender<Shown>) -> Box<dyn Page> {
    let user = glib::user_name().to_string_lossy().into_owned();
    let name = glib::real_name().to_string_lossy().into_owned();
    let users = Users {
        sender: sender.clone(),
        name: if name.is_empty() || name == "Unknown" {
            user.clone()
        } else {
            name
        },
        picture: Some(PathBuf::from(ICONS).join(&user)).filter(|path| path.is_file()),
        user,
        kept: Kept::Reading,
        form: None,
    };
    users.read();
    Box::new(users)
}

impl Users {
    fn read(&self) {
        self.ask(pin::Request::State, Message::Known);
    }

    fn ask(&self, request: pin::Request, answered: fn(Option<pin::Reply>) -> Message) {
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

    fn confirm(&mut self) {
        let Some(form) = self.form.as_mut().filter(|form| form.ready()) else {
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
        form.waiting = true;
        form.refused = None;
        self.ask(request, Message::Answered);
    }

    fn answered(&mut self, reply: Option<&pin::Reply>) {
        let Some(form) = &mut self.form else {
            return;
        };
        form.waiting = false;
        form.refused = Some(match reply {
            Some(pin::Reply::Done) => {
                let done = match form.asked {
                    Asked::Set => gettext("PIN set"),
                    Asked::Remove => gettext("PIN removed"),
                };
                self.form = None;
                self.sender.send(Shown::Toast(done));
                self.read();
                return;
            }
            Some(pin::Reply::WrongPassword) => {
                form.password = Secret::default();
                form.wrong += 1;
                gettext("The password is wrong")
            }
            Some(pin::Reply::Invalid) => gettext("A PIN is 4 to 12 digits"),
            Some(pin::Reply::Failed { text }) => text.clone(),
            _ => gettext("The login manager did not answer"),
        });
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

    fn form_view(ui: &Ui, style: &Style, form: &Form, changing: bool) -> View<Shown> {
        let field = |id: &'static str,
                     title: String,
                     typed: &Secret,
                     edited: fn(Secret) -> Message,
                     digits: bool| {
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
                .sensitive(!form.waiting)
                .align(Align::Fill, Align::Center);
            let entry = if digits { entry.digits() } else { entry };
            let entry = if id == "password" {
                entry.take_focus(form.wrong)
            } else {
                entry
            };
            entry_row(style, title, focused, typed.is_empty(), entry, []).key(id)
        };
        let mut rows = vec![field(
            "password",
            gettext("Password"),
            &form.password,
            Message::Password,
            false,
        )];
        if form.asked == Asked::Set {
            rows.push(field(
                "pin",
                gettext("New PIN"),
                &form.pin,
                Message::Pin,
                true,
            ));
            rows.push(field(
                "again",
                gettext("New PIN Again"),
                &form.again,
                Message::Again,
                true,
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
        let content = preferences_page([preferences_group(
            "",
            about,
            None,
            [boxed_list(style, false, None, rows)],
        )])
        .grows_to(ui.dialog_room());
        let (title, confirm) = match form.asked {
            Asked::Set if changing => (gettext("Change PIN"), gettext("Change")),
            Asked::Set => (gettext("Set Up PIN"), gettext("Set Up")),
            Asked::Remove => (gettext("Remove PIN"), gettext("Remove")),
        };
        form_dialog(
            style,
            title,
            DIALOG_WIDTH,
            (gettext("Cancel"), told(Message::Close)),
            (confirm, form.ready().then(|| told(Message::Confirm))),
            content,
        )
    }
}

impl Page for Users {
    fn update(&mut self, _: &Ui, message: &Shown) {
        let message = match message {
            Shown::Users(message) => message,
            Shown::Escape if self.form.is_some() => &Message::Close,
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
            Message::Ask(asked) => {
                self.form = Some(Form {
                    asked: *asked,
                    password: Secret::default(),
                    pin: Secret::default(),
                    again: Secret::default(),
                    waiting: false,
                    refused: None,
                    wrong: 0,
                });
            }
            Message::Password(text) | Message::Pin(text) | Message::Again(text) => {
                let Some(form) = &mut self.form else {
                    return;
                };
                form.refused = None;
                let field = match message {
                    Message::Password(_) => &mut form.password,
                    Message::Pin(_) => &mut form.pin,
                    _ => &mut form.again,
                };
                field.clone_from(text);
            }
            Message::Confirm => self.confirm(),
            Message::Close => {
                if !self.form.as_ref().is_some_and(|form| form.waiting) {
                    self.form = None;
                }
            }
            Message::Answered(reply) => self.answered(reply.as_ref()),
        }
    }

    fn view(&self, _: &Ui, style: &Style) -> View<Shown> {
        let login = if self.name == self.user {
            String::new()
        } else {
            self.user.clone()
        };
        let account = action_row(
            style,
            self.name.clone(),
            login,
            [avatar(AVATAR, &self.name, self.picture.as_deref())],
            [],
            None,
        )
        .key("account");
        let mut groups = vec![
            preferences_group(
                gettext("Your Account"),
                "",
                None,
                [boxed_list(style, false, None, [account])],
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
        preferences_page(groups)
    }

    fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        let changing = matches!(
            self.kept,
            Kept::Known {
                length: Some(_),
                ..
            }
        );
        let form = self.form.as_ref()?;
        Some(Self::form_view(ui, style, form, changing))
    }
}
