//! One request from polkitd to prove who is at the keyboard, on a card of
//! its own. polkitd gets exactly one answer: the password was accepted, the
//! user gave up, or polkitd withdrew the request itself.

use meridian_locale::tr;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use meridian_loop::bus::{Outbox, Return};
use meridian_toolkit::{
    Insets, Secret, View, Widget, WidgetLayout, avatar, card_list, column, combo_row, expander_row,
    list_row, paint,
};

use crate::{
    helper::{Helper, Said},
    overlay::{
        self, Asking, Button, Card, Field, LIST_RADIUS, Message, PasswordRow, SPACING, TextRow, To,
        button, buttons, heading, password_row, text, text_row, title,
    },
};

const AVATAR: f32 = 64.0;

const CANCELLED: &str = "org.freedesktop.PolicyKit1.Error.Cancelled";
const FAILED: &str = "org.freedesktop.PolicyKit1.Error.Failed";

/// Why a request ended unanswered: the D-Bus error polkitd is told, and
/// what with.
pub struct Refusal {
    name: &'static str,
    message: &'static str,
}

impl Refusal {
    pub const WITHDRAWN: Self = Self {
        name: CANCELLED,
        message: "polkitd withdrew the request",
    };
    pub const EXITING: Self = Self {
        name: CANCELLED,
        message: "the authentication agent is exiting",
    };
    const DISMISSED: Self = Self {
        name: CANCELLED,
        message: "the user dismissed the authentication",
    };
    const UNASKED: Self = Self {
        name: FAILED,
        message: "authentication failed before asking anything",
    };
    const NO_HELPER: Self = Self {
        name: FAILED,
        message: "polkit's helper could not be started",
    };
}

/// polkitd's call, answered once the request ends.
pub struct Pending {
    pub call: zbus::Message,
    pub outbox: Outbox,
}

/// What polkitd asked the user to authorize.
pub struct Request {
    pub action: String,
    pub message: String,
    pub details: HashMap<String, String>,
    pub cookie: String,
    pub users: Vec<u32>,
}

const MAX_DETAIL_ROWS: usize = 16;

pub struct Authentication {
    message: String,
    details: Vec<(String, String)>,
    cookie: String,
    users: Vec<u32>,
    names: Vec<String>,
    invocation: RefCell<Option<Pending>>,
    on_done: Box<dyn Fn()>,
    asking: Asking,
    begun: Cell<bool>,
    helper: RefCell<Option<Helper>>,
    asked: Cell<bool>,
    form: RefCell<Form>,
}

#[derive(Default)]
struct Form {
    chosen: usize,
    prompt: Option<String>,
    echo: bool,
    password: Secret,
    status: Option<(String, bool)>,
    focused: bool,
    revealed: bool,
    refusals: u32,
    shown: Option<u64>,
}

impl Authentication {
    /// `invocation` is the call to answer, `on_done` is called once it is;
    /// it is asked on `asking`'s overlay.
    pub fn new(
        request: Request,
        invocation: Pending,
        asking: Asking,
        on_done: impl Fn() + 'static,
    ) -> Rc<Self> {
        let details = detail_rows(&request.action, &request.details);
        let names = request.users.iter().copied().map(display_name).collect();
        let current = rustix::process::getuid().as_raw();
        let chosen = request
            .users
            .iter()
            .position(|&user| user == current)
            .unwrap_or(0);
        Rc::new(Self {
            message: request.message,
            details,
            cookie: request.cookie,
            users: request.users,
            names,
            invocation: RefCell::new(Some(invocation)),
            on_done: Box::new(on_done),
            asking,
            begun: Cell::default(),
            helper: RefCell::default(),
            asked: Cell::default(),
            form: RefCell::new(Form {
                chosen,
                ..Form::default()
            }),
        })
    }

    pub fn cookie(&self) -> &str {
        &self.cookie
    }

    pub fn is_begun(&self) -> bool {
        self.begun.get()
    }

    pub fn is_done(&self) -> bool {
        self.invocation.borrow().is_none()
    }

    /// Puts the card up and starts asking.
    pub fn begin(self: &Rc<Self>) {
        self.begun.set(true);
        if self.is_done() {
            return;
        }
        let shown = self.asking.show(Rc::clone(self) as Rc<dyn Card>);
        self.form.borrow_mut().shown = Some(shown);
        self.converse();
    }

    pub fn refuse(&self, refusal: &Refusal) {
        self.finish(Err(refusal));
    }

    fn finish(&self, result: Result<(), &Refusal>) {
        let Some(invocation) = self.invocation.take() else {
            return;
        };
        self.helper.replace(None);
        let shown = {
            let mut form = self.form.borrow_mut();
            form.password = Secret::default();
            form.echo = false;
            form.revealed = false;
            form.shown.take()
        };
        if let Some(shown) = shown {
            self.asking.leave(shown);
        }
        let answer = result
            .map(|()| Return::empty())
            .map_err(|refusal| (refusal.name, refusal.message.to_owned()));
        invocation.outbox.reply(&invocation.call, answer);
        (self.on_done)();
    }

    fn converse(self: &Rc<Self>) {
        self.asked.set(false);
        let user = self
            .users
            .get(self.form.borrow().chosen)
            .copied()
            .unwrap_or(self.users[0]);
        let name = meridian_desktop::system::account_of(user)
            .map_or_else(|| user.to_string(), |account| account.login);
        let weak = Rc::downgrade(self);
        match Helper::start(&name, &self.cookie, move |said| {
            if let Some(this) = weak.upgrade() {
                this.told(said);
            }
        }) {
            Ok(helper) => {
                self.helper.replace(Some(helper));
            }
            Err(error) => {
                tracing::warn!("{error}");
                self.finish(Err(&Refusal::NO_HELPER));
            }
        }
    }

    fn told(self: &Rc<Self>, said: Said) {
        match said {
            Said::Prompt { text, echo } => {
                self.asked.set(true);
                let mut form = self.form.borrow_mut();
                form.prompt = Some(row_title(&text));
                form.echo = echo;
                form.revealed = false;
                form.password = Secret::default();
            }
            Said::Error(text) => self.form.borrow_mut().status = Some((text, true)),
            Said::Info(text) => self.form.borrow_mut().status = Some((text, false)),
            Said::Done(true) => {
                self.finish(Ok(()));
                return;
            }
            Said::Done(false) => {
                self.helper.replace(None);
                // Asking again would only fail the same way, and without a
                // prompt the user has nothing to change.
                if !self.asked.get() {
                    self.finish(Err(&Refusal::UNASKED));
                    return;
                }
                {
                    let mut form = self.form.borrow_mut();
                    if form.status.is_none() {
                        form.status = Some((tr!("sorry-that-didn-t-work-please"), true));
                    }
                    form.refusals += 1;
                }
                self.converse();
            }
        }
        self.asking.changed();
    }

    fn submit(&self) {
        let helper = self.helper.borrow();
        let Some(helper) = &*helper else {
            return;
        };
        let mut form = self.form.borrow_mut();
        if form.prompt.is_none() {
            return;
        }
        // Insensitive while PAM checks the password.
        form.prompt = None;
        form.echo = false;
        form.revealed = false;
        form.status = None;
        helper.answer(form.password.as_str());
        form.password = Secret::default();
    }

    /// Another of the users chosen: a password typed so far belongs to the
    /// one before, so the conversation starts over for this one.
    fn choose(self: &Rc<Self>, chosen: usize) {
        {
            let mut form = self.form.borrow_mut();
            if form.chosen == chosen || chosen >= self.users.len() {
                return;
            }
            form.chosen = chosen;
            form.prompt = None;
            form.echo = false;
            form.revealed = false;
            form.status = None;
            form.password = Secret::default();
        }
        self.helper.replace(None);
        self.converse();
    }
}

impl Card for Authentication {
    fn view(&self, to: To, caps_lock: bool) -> View<Message> {
        let form = self.form.borrow();
        let prompted = form.prompt.is_some();
        let mut card = vec![
            title(tr!("authentication-required")).key("title"),
            text(self.message.clone()).key("message").into(),
        ];
        let mut rows = Vec::new();
        if let [name] = &self.names[..] {
            card.push(
                avatar(name, AVATAR)
                    .margin(Insets {
                        top: SPACING,
                        ..Insets::default()
                    })
                    .key("avatar")
                    .into(),
            );
            card.push(heading(name.clone()).key("name"));
        } else {
            rows.push(
                combo_row(
                    tr!("authenticate-as"),
                    &self.names,
                    form.chosen,
                    move |chosen| to.said(overlay::Said::Picked(chosen)),
                )
                .key("users")
                .into(),
            );
        }
        rows.push(prompt_row(&form, to, caps_lock));
        card.push(
            card_list(rows)
                .on_glass()
                .radius(LIST_RADIUS)
                .margin(Insets {
                    top: SPACING,
                    ..Insets::default()
                })
                .key("rows")
                .into(),
        );
        if !self.details.is_empty() {
            let detail_views: Vec<View<Message>> = self
                .details
                .iter()
                .enumerate()
                .map(|(index, (key, value))| {
                    list_row(key.clone())
                        .subtitle(value.clone())
                        .key(("detail", index))
                        .into()
                })
                .collect();
            card.push(
                card_list([expander_row(tr!("details"), detail_views).key("details")])
                    .on_glass()
                    .radius(LIST_RADIUS)
                    .key("details-card")
                    .into(),
            );
        }
        if let Some((status, error)) = &form.status {
            let status = text(status.clone()).key("status");
            card.push(if *error {
                status.color(paint::ERROR_TEXT).into()
            } else {
                status.into()
            });
        }
        let pressed = |which| to.said(overlay::Said::Pressed(which));
        card.push(
            buttons([
                button(tr!("cancel"), false, true, pressed(Button::Cancel)),
                button(
                    tr!("authenticate"),
                    true,
                    prompted,
                    pressed(Button::Proceed),
                ),
            ])
            .key("buttons"),
        );
        column(card).spacing(SPACING).into()
    }

    fn refusals(&self) -> u32 {
        self.form.borrow().refusals
    }

    fn heard(self: Rc<Self>, said: overlay::Said) {
        match said {
            overlay::Said::Typed(_, typed) => self.form.borrow_mut().password = typed,
            overlay::Said::Entered(_) | overlay::Said::Pressed(Button::Proceed) => self.submit(),
            overlay::Said::Focused(_, focused) => self.form.borrow_mut().focused = focused,
            overlay::Said::Revealed(_) => {
                let mut form = self.form.borrow_mut();
                if !form.echo {
                    form.revealed = !form.revealed;
                }
            }
            overlay::Said::Picked(chosen) => self.choose(chosen),
            overlay::Said::Pressed(Button::Cancel | Button::Other) | overlay::Said::Escape => {
                self.finish(Err(&Refusal::DISMISSED));
            }
            overlay::Said::Flipped => {}
        }
        self.asking.changed();
    }
}

fn prompt_row(form: &Form, to: To, caps_lock: bool) -> View<Message> {
    let prompt_title = form.prompt.clone().unwrap_or_else(|| tr!("password"));
    let sensitive = form.prompt.is_some();
    if form.echo {
        text_row(
            to,
            &TextRow {
                field: Field::Password,
                title: prompt_title,
                text: form.password.as_str(),
                sensitive,
                autofocus: true,
            },
        )
    } else {
        password_row(
            to,
            &PasswordRow {
                field: Field::Password,
                title: prompt_title,
                text: &form.password,
                focused: form.focused,
                revealed: form.revealed,
                caps_lock,
                sensitive,
                autofocus: true,
            },
        )
    }
}

fn display_name(uid: u32) -> String {
    let Some(account) = meridian_desktop::system::account_of(uid) else {
        // Translators: an account that has no name, by its number.
        return tr!("uid-uid", uid = &uid.to_string());
    };
    let full = account.full_name();
    if full.is_empty() { account.login } else { full }
}

fn row_title(prompt: &str) -> String {
    let title = prompt.trim_end_matches([' ', ':']);
    if title.is_empty() {
        tr!("password")
    } else {
        title.to_owned()
    }
}

fn detail_rows(action: &str, details: &HashMap<String, String>) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    if !action.is_empty() {
        rows.push((tr!("action"), action.to_owned()));
    }
    if let Some(command) = details
        .get("command_line")
        .or_else(|| details.get("program"))
        .filter(|value| !value.is_empty())
    {
        rows.push((tr!("command"), command.clone()));
    }
    let has_command_line = details
        .get("command_line")
        .is_some_and(|value| !value.is_empty());
    let mut extra: Vec<(&String, &String)> = details
        .iter()
        .filter(|(key, value)| {
            !value.is_empty()
                && key.as_str() != "command_line"
                && !key.starts_with("polkit.")
                && (has_command_line || key.as_str() != "program")
        })
        .collect();
    extra.sort_by_key(|(left, _)| *left);
    for (key, value) in extra {
        if rows.len() >= MAX_DETAIL_ROWS {
            break;
        }
        rows.push((key.clone(), value.clone()));
    }
    rows
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        collections::HashMap,
        rc::Rc,
    };

    use meridian_locale::tr;

    use super::{Authentication, detail_rows, row_title};
    use crate::{
        helper::Said,
        overlay::{self, Asking, Card},
    };

    fn test_authentication(asking: Asking) -> Rc<Authentication> {
        Rc::new(Authentication {
            message: "Authenticate to continue.".to_owned(),
            details: Vec::new(),
            cookie: "cookie".to_owned(),
            users: vec![1000],
            names: vec!["Ada".to_owned()],
            invocation: RefCell::new(None),
            on_done: Box::new(|| {}),
            asking,
            begun: Cell::new(true),
            helper: RefCell::default(),
            asked: Cell::default(),
            form: RefCell::default(),
        })
    }

    #[test]
    fn pam_prompt_echo_controls_field_masking_and_resets_across_prompts() {
        let mut asking_slot = None;
        let mut driver = meridian_toolkit::testing::Driver::new(|sender| {
            let (overlay, asking) = overlay::Overlay::new(sender);
            asking_slot = Some(asking);
            overlay
        });
        let asking = asking_slot.expect("overlay asking handle");
        let auth = test_authentication(asking.clone());
        let shown = asking.show(Rc::clone(&auth) as Rc<dyn Card>);
        auth.form.borrow_mut().shown = Some(shown);

        auth.told(Said::Prompt {
            text: "One-time code: ".into(),
            echo: true,
        });
        driver.settle();
        driver.type_into("One-time code", "123456");
        assert_eq!(driver.value_of("One-time code").as_deref(), Some("123456"));
        assert!(!driver.shows(&tr!("show-text")));

        auth.told(Said::Prompt {
            text: "Password: ".into(),
            echo: false,
        });
        driver.settle();
        assert!(auth.form.borrow().password.as_str().is_empty());
        assert!(!auth.form.borrow().revealed);
        driver.type_into("Password", "s3cr3t");
        assert_eq!(driver.value_of("Password"), None);
        assert!(driver.shows(&tr!("show-text")));

        driver.press(&tr!("show-text"));
        assert!(auth.form.borrow().revealed);

        auth.told(Said::Prompt {
            text: "PIN: ".into(),
            echo: false,
        });
        driver.settle();
        assert!(auth.form.borrow().password.as_str().is_empty());
        assert!(!auth.form.borrow().revealed);
        driver.type_into("PIN", "9999");
        assert_eq!(driver.value_of("PIN"), None);

        auth.told(Said::Prompt {
            text: "Challenge: ".into(),
            echo: true,
        });
        driver.settle();
        assert!(auth.form.borrow().password.as_str().is_empty());
        driver.type_into("Challenge", "response");
        assert_eq!(driver.value_of("Challenge").as_deref(), Some("response"));
        assert!(!driver.shows(&tr!("show-text")));
    }

    #[test]
    fn prompts_lose_their_terminal_punctuation() {
        assert_eq!(row_title("Password: "), "Password");
        assert_eq!(row_title("PIN for token:"), "PIN for token");
        assert_eq!(row_title(": "), "Password");
    }

    #[test]
    fn detail_rows_include_action_command_and_sorted_extras() {
        let details = HashMap::from([
            ("command_line".to_owned(), "/usr/bin/id -u".to_owned()),
            ("user".to_owned(), "root".to_owned()),
            ("polkit.message".to_owned(), "ignored".to_owned()),
        ]);
        let rows = detail_rows("org.freedesktop.policykit.exec", &details);
        assert_eq!(
            rows,
            vec![
                (
                    "Action".to_owned(),
                    "org.freedesktop.policykit.exec".to_owned()
                ),
                ("Command".to_owned(), "/usr/bin/id -u".to_owned()),
                ("user".to_owned(), "root".to_owned()),
            ]
        );
    }
}
