//! One client's prompts on the overlay: a password, or a yes, with what
//! the client says around it. The card stays up from one prompt to the
//! next, so a wrong password is asked again in place.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use glib::Variant;
use meridian_i18n::gettext;
use meridian_keyring::sys::Locked;
use meridian_toolkit::{
    Insets, Secret, View, Widget, WidgetInput, WidgetLayout, card_list, column, paint, switch_row,
};

use crate::overlay::{
    Asking, Button, Card, Field, LIST_RADIUS, Message, PasswordRow, SPACING, Said, To, button,
    buttons, password_row, text, title,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Password,
    Confirm,
}

pub enum Answer {
    Yes {
        password: Option<Locked>,
        choice: bool,
    },
    No,
    /// The third button, which only Meridian's keyring offers.
    Other,
}

/// What a client set on its prompt so far, by the names of the
/// prompter's protocol.
#[derive(Default)]
pub struct Properties(HashMap<String, Variant>);

/// Only Meridian's keyring sets it: a third button's label, answered
/// with "other".
pub const OTHER_LABEL: &str = "meridian-other-label";

impl Properties {
    pub fn update(&mut self, changed: HashMap<String, Variant>) {
        self.0.extend(changed);
    }

    fn text(&self, name: &str) -> String {
        self.0
            .get(name)
            .and_then(|value| value.str().map(str::to_owned))
            .unwrap_or_default()
    }

    fn flag(&self, name: &str) -> bool {
        self.0
            .get(name)
            .and_then(Variant::get::<bool>)
            .unwrap_or_default()
    }

    pub fn has_choice(&self) -> bool {
        !self.text("choice-label").is_empty()
    }
}

#[derive(Default)]
struct Form {
    kind: Option<Kind>,
    heading: String,
    description: String,
    warning: String,
    password: Secret,
    confirmation: Option<Secret>,
    choice: Option<(String, bool)>,
    proceed: String,
    cancel: String,
    other: Option<String>,
    answered: bool,
    focused: Option<Field>,
    revealed: [bool; 2],
    onward: u32,
    refusals: u32,
    shown: Option<u64>,
}

impl Form {
    fn matching(&self) -> bool {
        self.confirmation
            .as_ref()
            .is_none_or(|confirmation| confirmation.as_str() == self.password.as_str())
    }
}

pub struct Dialog {
    asking: Asking,
    form: RefCell<Form>,
    on_answer: Box<dyn Fn(Answer)>,
    on_give_up: Box<dyn Fn()>,
}

impl Dialog {
    /// Made, not shown until asked; `on_answer` hears each answer, and
    /// `on_give_up` the user giving up on a client that answered keeps
    /// waiting for.
    pub fn new(
        asking: Asking,
        on_answer: impl Fn(Answer) + 'static,
        on_give_up: impl Fn() + 'static,
    ) -> Rc<Self> {
        Rc::new(Self {
            asking,
            form: RefCell::default(),
            on_answer: Box::new(on_answer),
            on_give_up: Box::new(on_give_up),
        })
    }

    /// Asks `kind` as `properties` say, putting the card up the first time.
    pub fn ask(self: &Rc<Self>, kind: Kind, properties: &Properties) {
        let button = |text: String, fallback: &str| {
            if text.is_empty() {
                gettext(fallback)
            } else {
                text
            }
        };
        let shown = {
            let mut form = self.form.borrow_mut();
            let asked_before = form.kind.is_some();
            let title = properties.text("title");
            let message = properties.text("message");
            form.heading = if message.is_empty() { title } else { message };
            form.description = properties.text("description");
            form.warning = properties.text("warning");
            // A warning on a prompt asked again is the last answer refused.
            if asked_before && !form.warning.is_empty() {
                form.refusals += 1;
            }
            form.kind = Some(kind);
            form.password = Secret::default();
            form.confirmation =
                (kind == Kind::Password && properties.flag("password-new")).then(Secret::default);
            let choice = properties.text("choice-label");
            form.choice = (!choice.is_empty()).then(|| (choice, properties.flag("choice-chosen")));
            form.proceed = button(properties.text("continue-label"), "Continue");
            form.cancel = button(properties.text("cancel-label"), "Cancel");
            let other = properties.text(OTHER_LABEL);
            form.other = (!other.is_empty()).then_some(other);
            form.answered = false;
            form.shown
        };
        if shown.is_none() {
            let shown = self.asking.show(Rc::clone(self) as Rc<dyn Card>);
            self.form.borrow_mut().shown = Some(shown);
        } else {
            self.asking.changed();
        }
    }

    fn proceed(&self) {
        let (password, choice) = {
            let form = self.form.borrow();
            if form.answered || !form.matching() {
                return;
            }
            let password = (form.kind == Some(Kind::Password))
                .then(|| Locked::from_slice(form.password.as_str().as_bytes()));
            (password, form.choice.as_ref().is_some_and(|(_, on)| *on))
        };
        self.answer(Answer::Yes { password, choice });
    }

    fn dismiss(&self) {
        if self.form.borrow().answered {
            (self.on_give_up)();
        } else {
            self.answer(Answer::No);
        }
    }

    fn answer(&self, answer: Answer) {
        {
            let mut form = self.form.borrow_mut();
            if form.answered {
                return;
            }
            form.answered = true;
            form.password = Secret::default();
            if let Some(confirmation) = &mut form.confirmation {
                *confirmation = Secret::default();
            }
        }
        self.asking.changed();
        (self.on_answer)(answer);
    }

    fn lists(&self, to: To, caps_lock: bool) -> Vec<View<Message>> {
        let form = self.form.borrow();
        let sensitive = !form.answered;
        let row = |field: Field, title: String, text: &Secret| {
            password_row(
                to,
                &PasswordRow {
                    field,
                    title,
                    text,
                    focused: form.focused == Some(field),
                    revealed: form.revealed[field as usize],
                    caps_lock,
                    sensitive,
                    autofocus: field == Field::Password,
                    take_focus: if field == Field::Confirmation {
                        form.onward
                    } else {
                        0
                    },
                },
            )
        };
        let mut lists: Vec<View<_>> = Vec::new();
        if form.kind == Some(Kind::Password) {
            let mut rows = vec![row(Field::Password, gettext("Password"), &form.password)];
            if let Some(confirmation) = &form.confirmation {
                rows.push(row(
                    Field::Confirmation,
                    gettext("Confirm Password"),
                    confirmation,
                ));
            }
            lists.push(
                card_list(rows)
                    .on_glass()
                    .radius(LIST_RADIUS)
                    .key("passwords")
                    .into(),
            );
        }
        if let Some((choice, on)) = &form.choice {
            lists.push(
                card_list([
                    switch_row(choice.clone(), *on, to.said(Said::Flipped)).enabled(sensitive)
                ])
                .on_glass()
                .radius(LIST_RADIUS)
                .key("choice")
                .into(),
            );
        }
        lists
    }

    /// Takes the card down.
    pub fn leave(&self) {
        if let Some(shown) = self.form.borrow_mut().shown.take() {
            self.asking.leave(shown);
        }
    }
}

impl Card for Dialog {
    fn view(&self, to: To, caps_lock: bool) -> View<Message> {
        let lists = self.lists(to, caps_lock);
        let form = self.form.borrow();
        let sensitive = !form.answered;
        let password = form.kind == Some(Kind::Password);
        let mut card = vec![title(form.heading.clone()).key("heading")];
        if !form.description.is_empty() {
            card.push(text(form.description.clone()).key("description").into());
        }
        if !lists.is_empty() {
            card.push(
                column(lists)
                    .spacing(SPACING)
                    .margin(Insets {
                        top: SPACING,
                        ..Insets::default()
                    })
                    .key("lists")
                    .into(),
            );
        }
        if !form.warning.is_empty() {
            card.push(
                text(form.warning.clone())
                    .color(paint::ERROR_TEXT)
                    .key("warning")
                    .into(),
            );
        }
        let pressed = |which| to.said(Said::Pressed(which));
        let mut proceed = button(
            form.proceed.clone(),
            true,
            sensitive && form.matching(),
            pressed(Button::Proceed),
        );
        if !password {
            proceed = proceed.autofocus();
        }
        card.push(
            buttons(
                [Some(button(
                    form.cancel.clone(),
                    false,
                    sensitive,
                    pressed(Button::Cancel),
                ))]
                .into_iter()
                .chain([form
                    .other
                    .clone()
                    .map(|other| button(other, false, sensitive, pressed(Button::Other)))])
                .chain([Some(proceed)])
                .flatten(),
            )
            .key("buttons"),
        );
        column(card).spacing(SPACING).into()
    }

    fn refusals(&self) -> u32 {
        self.form.borrow().refusals
    }

    fn heard(self: Rc<Self>, said: Said) {
        match said {
            Said::Typed(Field::Password, typed) => self.form.borrow_mut().password = typed,
            Said::Typed(Field::Confirmation, typed) => {
                self.form.borrow_mut().confirmation = Some(typed);
            }
            // With a new password, Enter in the first field goes on to the
            // second.
            Said::Entered(Field::Password) if self.form.borrow().confirmation.is_some() => {
                self.form.borrow_mut().onward += 1;
            }
            Said::Entered(_) | Said::Pressed(Button::Proceed) => self.proceed(),
            Said::Focused(field, focused) => {
                let mut form = self.form.borrow_mut();
                if focused {
                    form.focused = Some(field);
                } else if form.focused == Some(field) {
                    form.focused = None;
                }
            }
            Said::Revealed(field) => {
                let mut form = self.form.borrow_mut();
                form.revealed[field as usize] = !form.revealed[field as usize];
            }
            Said::Flipped => {
                if let Some((_, on)) = &mut self.form.borrow_mut().choice {
                    *on = !*on;
                }
            }
            Said::Pressed(Button::Cancel) => self.answer(Answer::No),
            Said::Pressed(Button::Other) => self.answer(Answer::Other),
            Said::Escape => self.dismiss(),
            Said::Opened | Said::Picked(_) | Said::Dismissed => {}
        }
        self.asking.changed();
    }
}

impl Drop for Dialog {
    fn drop(&mut self) {
        self.leave();
    }
}
