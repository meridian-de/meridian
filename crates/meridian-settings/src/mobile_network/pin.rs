//! A SIM's PIN: whether it is asked for each time the modem starts, changed
//! for another, and typed, or the PUK after too many wrong tries, to unlock
//! a SIM that waits for it.

use meridian_i18n::tr;
use std::rc::Rc;

use meridian_modem::{Lock, Modem};
use meridian_toolkit::{
    Align, Answer, Secret, Sender, View, Widget, WidgetInput, WidgetLayout, form_dialog, list_row,
    section, sections,
};

use super::{DIALOG_WIDTH, ask_modem, secret_field};
use crate::window::{Asked, Message as Shown, Reply, Ui};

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
        connection: Option<&zbus::Connection>,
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
                        tr!("the-sims-lock-was-not-changed"),
                        tr!("the-sim-did-not-take-the"),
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
                        tr!("the-sim-was-not-unlocked"),
                        tr!("the-sim-did-not-take-the"),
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
                            tr!("the-pin-was-not-changed"),
                            tr!("the-sim-did-not-take-the-2"),
                        ),
                        Some(Shown::Toast(tr!("the-sims-pin-was-changed"))),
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
                            tr!("the-sim-was-not-unlocked"),
                            tr!("the-sim-did-not-take-the-3"),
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

    pub fn dialog(&self, ui: &Ui) -> Option<View<Shown>> {
        let form = self.form.as_ref()?;
        let apply = told(Message::Apply);
        let (title, first, description, applied) = match form.kind {
            Kind::Change => (
                tr!("change-pin-2"),
                tr!("current-pin"),
                tr!("a-pin-has-four-to-eight"),
                tr!("change"),
            ),
            Kind::Puk => (
                tr!("unlock-sim"),
                tr!("puk"),
                tr!("the-puk-came-with-the-sim"),
                tr!("unlock"),
            ),
        };
        let rows = [
            secret_field(
                "mobile:pin-first",
                first,
                &form.first,
                true,
                |first| told(Message::First(first)),
                apply.clone(),
                true,
            ),
            secret_field(
                "mobile:pin-new",
                tr!("new-pin"),
                &form.new,
                true,
                |new| told(Message::New(new)),
                apply.clone(),
                false,
            ),
            secret_field(
                "mobile:pin-again",
                tr!("new-pin-again"),
                &form.again,
                true,
                |again| told(Message::Again(again)),
                apply.clone(),
                false,
            ),
        ];
        let content = sections([section("").description(description).rows(rows)])
            .scrolled()
            .max_content_size(ui.dialog_room());
        Some(
            form_dialog(title, content)
                .width(DIALOG_WIDTH)
                .cancel(tr!("cancel"), told(Message::Close))
                .confirm(applied, form.ready().then_some(apply))
                .into(),
        )
    }
}

fn tries_left(tries: Option<u32>) -> String {
    tries.map_or_else(String::new, |tries| tr!("tries-try-left", tries = tries))
}

/// A group offering to unlock the SIM of `modem`, while it waits for its
/// PIN or its PUK.
pub fn locked_group(modem: &Modem) -> Option<View<Shown>> {
    let (title, subtitle, unlocked) = match modem.lock {
        Lock::None => return None,
        Lock::Pin => (
            tr!("the-sim-waits-for-its-pin"),
            tries_left(modem.tries),
            true,
        ),
        Lock::Puk => (
            tr!("the-sim-waits-for-its-puk"),
            tries_left(modem.tries),
            true,
        ),
        Lock::Other => (
            tr!("the-modem-is-locked"),
            tr!("it-takes-one-operators-sims-only"),
            false,
        ),
    };
    let unlock = unlocked.then(|| {
        meridian_toolkit::button(tr!("unlock-2"))
            .on_press(told(Message::AskUnlock))
            .align(Align::Center, Align::Center)
            .key("unlock")
    });
    Some(
        section("")
            .rows([list_row(title).subtitle(subtitle).suffixes(unlock)])
            .into(),
    )
}

fn ask_pin(heading: String, body: String, answer: String, told: fn(Secret) -> Message) -> Shown {
    Shown::Ask(Rc::new(Asked {
        field: Some(tr!("pin")),
        secret: true,
        ..Asked::new(
            heading,
            body,
            vec![
                Reply::close(tr!("cancel")),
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
            tr!("lock-the-sim"),
            tr!("type-the-sims-pin-to-have"),
            tr!("lock"),
            |pin| Message::Lock(pin, true),
        )
    } else {
        ask_pin(
            tr!("stop-locking-the-sim"),
            tr!("type-the-sims-pin-to-have-2"),
            tr!("stop-locking"),
            |pin| Message::Lock(pin, false),
        )
    }
}

fn ask_unlock(tries: Option<u32>) -> Shown {
    ask_pin(
        tr!("unlock-the-sim"),
        tries_left(tries),
        tr!("unlock"),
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
