//! A SIM's PIN: whether it is asked for each time the modem starts, changed
//! for another, and typed, or the PUK after too many wrong tries, to unlock
//! a SIM that waits for it.

use std::rc::Rc;

use meridian_i18n::{gettext, ngettext_f};
use meridian_modem::{Lock, Modem};
use meridian_toolkit::{
    Align, Answer, Secret, Sender, View, action_row, boxed_list, form_dialog, preferences_group,
    preferences_page, style::Style,
};

use super::{DIALOG_WIDTH, ask_modem, secret_field};
use crate::{
    rows::text_button,
    window::{Asked, Message as Shown, Reply, Ui},
};

#[derive(Clone)]
pub enum Message {
    /// The lock's switch was pressed: the PIN is asked for.
    AskLock,
    /// The PIN typed, and whether the SIM is to ask for it.
    Lock(Secret, bool),
    /// Unlock was pressed on a SIM that waits.
    AskUnlock,
    Unlock(Secret),
    OpenChange,
    /// The first field of the form open: the PIN in use, or the PUK.
    First(Secret),
    New(Secret),
    Again(Secret),
    Apply,
    Close,
}

fn told(message: Message) -> Shown {
    Shown::MobileNetwork(super::Message::Pin(message))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Change,
    Puk,
}

struct Form {
    kind: Kind,
    first: Secret,
    new: Secret,
    again: Secret,
}

fn is_pin(pin: &Secret) -> bool {
    let pin = pin.as_str();
    (4..=8).contains(&pin.len()) && pin.bytes().all(|digit| digit.is_ascii_digit())
}

impl Form {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            first: Secret::default(),
            new: Secret::default(),
            again: Secret::default(),
        }
    }

    fn ready(&self) -> bool {
        let first = match self.kind {
            Kind::Change => is_pin(&self.first),
            Kind::Puk => !self.first.is_empty(),
        };
        first && is_pin(&self.new) && self.new.as_str() == self.again.as_str()
    }
}

#[derive(Default)]
pub struct Pins {
    form: Option<Form>,
}

impl Pins {
    pub fn is_open(&self) -> bool {
        self.form.is_some()
    }

    pub fn update(
        &mut self,
        sender: &Sender<Shown>,
        connection: Option<&gio::DBusConnection>,
        modem: &Modem,
        message: &Message,
    ) {
        let (Some(connection), Some(sim)) = (connection, &modem.sim) else {
            return;
        };
        let (connection, sim) = (connection.clone(), sim.path.clone());
        match message {
            Message::AskLock => sender.send(ask_lock(!modem.pin_lock)),
            Message::Lock(pin, locked) => {
                let (pin, locked) = (pin.clone(), *locked);
                ask_modem(
                    sender,
                    (
                        gettext("The SIM's Lock Was Not Changed"),
                        gettext("The SIM did not take the PIN."),
                    ),
                    None,
                    async move {
                        meridian_modem::lock_with_pin(&connection, &sim, pin.as_str(), locked).await
                    },
                );
            }
            Message::AskUnlock => match modem.lock {
                Lock::Pin => sender.send(ask_unlock(modem.tries)),
                Lock::Puk => self.form = Some(Form::new(Kind::Puk)),
                Lock::None | Lock::Other => {}
            },
            Message::Unlock(pin) => {
                let pin = pin.clone();
                ask_modem(
                    sender,
                    (
                        gettext("The SIM Was Not Unlocked"),
                        gettext("The SIM did not take the PIN."),
                    ),
                    None,
                    async move { meridian_modem::send_pin(&connection, &sim, pin.as_str()).await },
                );
            }
            Message::OpenChange => self.form = Some(Form::new(Kind::Change)),
            Message::First(first) => self.typed(|form| form.first = first.clone()),
            Message::New(new) => self.typed(|form| form.new = new.clone()),
            Message::Again(again) => self.typed(|form| form.again = again.clone()),
            Message::Apply => {
                let Some(form) = self.form.take_if(|form| form.ready()) else {
                    return;
                };
                match form.kind {
                    Kind::Change => ask_modem(
                        sender,
                        (
                            gettext("The PIN Was Not Changed"),
                            gettext("The SIM did not take the PIN it has now."),
                        ),
                        Some(Shown::Toast(gettext("The SIM's PIN was changed"))),
                        async move {
                            meridian_modem::change_pin(
                                &connection,
                                &sim,
                                form.first.as_str(),
                                form.new.as_str(),
                            )
                            .await
                        },
                    ),
                    Kind::Puk => ask_modem(
                        sender,
                        (
                            gettext("The SIM Was Not Unlocked"),
                            gettext("The SIM did not take the PUK."),
                        ),
                        None,
                        async move {
                            meridian_modem::send_puk(
                                &connection,
                                &sim,
                                form.first.as_str(),
                                form.new.as_str(),
                            )
                            .await
                        },
                    ),
                }
            }
            Message::Close => self.form = None,
        }
    }

    pub fn close(&mut self) {
        self.form = None;
    }

    fn typed(&mut self, typed: impl FnOnce(&mut Form)) {
        if let Some(form) = &mut self.form {
            typed(form);
        }
    }

    pub fn dialog(&self, ui: &Ui, style: &Style) -> Option<View<Shown>> {
        let form = self.form.as_ref()?;
        let apply = told(Message::Apply);
        let (title, first, description, applied) = match form.kind {
            Kind::Change => (
                gettext("Change PIN"),
                gettext("Current PIN"),
                gettext("A PIN has four to eight digits"),
                gettext("Change"),
            ),
            Kind::Puk => (
                gettext("Unlock SIM"),
                gettext("PUK"),
                gettext(
                    "The PUK came with the SIM. After ten wrong tries the SIM is lost for good.",
                ),
                gettext("Unlock"),
            ),
        };
        let rows = [
            secret_field(
                ui,
                style,
                "mobile:pin-first",
                first,
                &form.first,
                true,
                |first| told(Message::First(first)),
                apply.clone(),
                true,
            ),
            secret_field(
                ui,
                style,
                "mobile:pin-new",
                gettext("New PIN"),
                &form.new,
                true,
                |new| told(Message::New(new)),
                apply.clone(),
                false,
            ),
            secret_field(
                ui,
                style,
                "mobile:pin-again",
                gettext("New PIN Again"),
                &form.again,
                true,
                |again| told(Message::Again(again)),
                apply.clone(),
                false,
            ),
        ];
        let content = preferences_page([preferences_group(
            "",
            description,
            None,
            [boxed_list(style, false, None, rows)],
        )])
        .grows_to(ui.dialog_room());
        Some(form_dialog(
            style,
            title,
            DIALOG_WIDTH,
            (gettext("Cancel"), told(Message::Close)),
            (applied, form.ready().then_some(apply)),
            content,
        ))
    }
}

fn tries_left(tries: Option<u32>) -> String {
    tries.map_or_else(String::new, |tries| {
        ngettext_f(
            "{tries} try left",
            "{tries} tries left",
            tries,
            &[("tries", &tries.to_string())],
        )
    })
}

/// A group offering to unlock the SIM of `modem`, while it waits for its
/// PIN or its PUK.
pub fn locked_group(style: &Style, modem: &Modem) -> Option<View<Shown>> {
    let (title, subtitle, unlocked) = match modem.lock {
        Lock::None => return None,
        Lock::Pin => (
            gettext("The SIM Waits for Its PIN"),
            tries_left(modem.tries),
            true,
        ),
        Lock::Puk => (
            gettext("The SIM Waits for Its PUK"),
            tries_left(modem.tries),
            true,
        ),
        Lock::Other => (
            gettext("The Modem Is Locked"),
            gettext("It takes one operator's SIMs only"),
            false,
        ),
    };
    let unlock = unlocked.then(|| {
        text_button(gettext("Unlock…"))
            .on_press(told(Message::AskUnlock))
            .align(Align::Center, Align::Center)
            .key("unlock")
    });
    Some(preferences_group(
        "",
        "",
        None,
        [boxed_list(
            style,
            false,
            None,
            [action_row(style, title, subtitle, [], unlock, None)],
        )],
    ))
}

fn ask_pin(heading: String, body: String, answer: String, told: fn(Secret) -> Message) -> Shown {
    Shown::Ask(Rc::new(Asked {
        field: Some(gettext("PIN")),
        secret: true,
        ..Asked::new(
            heading,
            body,
            vec![
                Reply::close(gettext("Cancel")),
                Reply::with_text(answer, Answer::Suggested, move |pin| {
                    self::told(told(Secret::from(pin)))
                }),
            ],
        )
    }))
}

fn ask_lock(locked: bool) -> Shown {
    if locked {
        ask_pin(
            gettext("Lock the SIM"),
            gettext(
                "Type the SIM's PIN to have it asked for each time the modem starts. A wrong PIN uses up one of the SIM's tries.",
            ),
            gettext("Lock"),
            |pin| Message::Lock(pin, true),
        )
    } else {
        ask_pin(
            gettext("Stop Locking the SIM"),
            gettext(
                "Type the SIM's PIN to have it asked for no longer. A wrong PIN uses up one of the SIM's tries.",
            ),
            gettext("Stop Locking"),
            |pin| Message::Lock(pin, false),
        )
    }
}

fn ask_unlock(tries: Option<u32>) -> Shown {
    ask_pin(
        gettext("Unlock the SIM"),
        tries_left(tries),
        gettext("Unlock"),
        Message::Unlock,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(kind: Kind, first: &str, new: &str, again: &str) -> Form {
        Form {
            kind,
            first: Secret::from(first),
            new: Secret::from(new),
            again: Secret::from(again),
        }
    }

    #[test]
    fn a_pin_is_four_to_eight_digits() {
        let pin = |pin: &str| is_pin(&Secret::from(pin));
        assert!(pin("1234") && pin("12345678"));
        assert!(!pin("123") && !pin("123456789") && !pin("12a4") && !pin(""));
    }

    #[test]
    fn a_new_pin_is_taken_once_it_is_typed_the_same_twice() {
        assert!(form(Kind::Change, "1234", "4321", "4321").ready());
        assert!(!form(Kind::Change, "1234", "4321", "4322").ready());
        assert!(!form(Kind::Change, "", "4321", "4321").ready());
        assert!(!form(Kind::Change, "1234", "43", "43").ready());
        // A PUK is longer than a PIN.
        assert!(form(Kind::Puk, "12345678", "4321", "4321").ready());
        assert!(!form(Kind::Puk, "", "4321", "4321").ready());
    }
}
