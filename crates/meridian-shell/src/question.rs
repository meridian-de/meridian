//! The shell's questions, such as whether to restart: a card in the middle
//! of the display the pointer is on, over the screen dimmed, on a layer of
//! its own that keeps the keyboard until the question is answered. Escape,
//! Cancel or a click beside the card leaves it unanswered. The card is there
//! at once, and fades out as one with what it asks.

use meridian_locale::tr;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use meridian_toolkit::{
    Align, Anchor, Component, Context, Display, Font, Insets, KeyboardInteractivity, Keysym, Layer,
    LayerOptions, Running, Secret, Sender, Spring, Surface, View, Widget, WidgetAccess,
    WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, button, column, entry, icon, label,
    layer, overlay, password_entry, row,
    style::{Choices, Tier},
};

use crate::session;

const RADIUS: f32 = 18.0;
const PADDING: f32 = 24.0;
const WIDTH: f32 = 300.0;
const ROOM_AROUND: f32 = 16.0;
const DIMMED: f32 = 0.3;
const HEADING_FONT: Font = Font::HEADING.size(13.2);
const FIELD_HEIGHT: f32 = 36.0;
const FIELD_SIDES: f32 = 12.0;
/// Between the buttons on a card.
pub const SPACING: f32 = 12.0;

/// What answering does, which the answer's button shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Suggested,
    Destructive,
}

/// What is typed under a question's body, if anything; the field takes the
/// focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typed {
    Nothing,
    Text,
    /// Digits, no more than this many.
    Digits(usize),
    /// Digits kept from view as a password is, no more than this many.
    Pin(usize),
    Password,
}

pub struct Question {
    pub heading: String,
    pub body: String,
    /// The button that answers it, with a mnemonic.
    pub answer: String,
    pub kind: Answer,
    /// Whether pressing Enter confirms the dialog.
    pub answer_by_default: bool,
    pub typed: Typed,
}

/// A question asked, which can be taken away before it is answered.
#[derive(Clone)]
pub struct Asked(Rc<Taken>);

type Answered = Box<dyn FnOnce(Secret)>;

struct Taken {
    id: u64,
    sender: Sender<Message>,
    answered: RefCell<Option<Answered>>,
    left: RefCell<Option<Box<dyn FnOnce()>>>,
    away: Cell<bool>,
}

impl Asked {
    /// Takes the question away unanswered, as if it were left.
    pub fn dismiss(&self) {
        self.0.away.set(true);
        self.0.sender.send(Message::Leave(self.clone()));
    }
}

/// Where the shell's questions are asked.
pub struct Questions {
    app: Running<Cards>,
    asked: Cell<u64>,
}

impl Questions {
    pub fn new(display: &Display) -> Self {
        Self {
            app: Running::new(display, |_| Cards::default()),
            asked: Cell::new(0),
        }
    }
}

impl Question {
    /// Shows it on the display the pointer is on; `answered` runs once it
    /// is answered, with what was typed on it, never when it is left.
    pub fn ask(self, questions: &Questions, answered: impl FnOnce(Secret) + 'static) -> Asked {
        self.ask_or_leave(questions, answered, || ())
    }

    /// As [`Question::ask`]; `left` runs once it is left unanswered or
    /// dismissed.
    pub fn ask_or_leave(
        self,
        questions: &Questions,
        answered: impl FnOnce(Secret) + 'static,
        left: impl FnOnce() + 'static,
    ) -> Asked {
        let id = questions.asked.get() + 1;
        questions.asked.set(id);
        let sender = questions.app.sender();
        let asked = Asked(Rc::new(Taken {
            id,
            sender: sender.clone(),
            answered: RefCell::new(Some(Box::new(answered))),
            left: RefCell::new(Some(Box::new(left))),
            away: Cell::new(false),
        }));
        let shown = asked.clone();
        let question = Rc::new(self);
        meridian_loop::spawn(async move {
            let output = session::pointer_output().await.ok();
            sender.send(Message::Ask(shown, question, output));
        });
        asked
    }
}

#[derive(Clone)]
enum Message {
    Ask(Asked, Rc<Question>, Option<String>),
    Typed(u64, Secret),
    Revealed(u64),
    Answer(Asked),
    Leave(Asked),
    Kept,
}

struct Card {
    asked: Asked,
    question: Rc<Question>,
    output: Option<String>,
    text: Secret,
    revealed: bool,
}

#[derive(Default)]
struct Cards {
    shown: Vec<Card>,
}

impl Cards {
    fn card(&mut self, id: u64) -> Option<&mut Card> {
        self.shown.iter_mut().find(|card| card.asked.0.id == id)
    }

    fn take(&mut self, id: u64) -> Option<Card> {
        let at = self.shown.iter().position(|card| card.asked.0.id == id)?;
        Some(self.shown.remove(at))
    }
}

impl Component for Cards {
    type Message = Message;

    fn choices(&self, session: Choices) -> Choices {
        session.for_shell()
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::Ask(asked, question, output) => {
                if !asked.0.away.get() {
                    self.shown.push(Card {
                        asked,
                        question,
                        output,
                        text: Secret::default(),
                        revealed: false,
                    });
                }
            }
            Message::Typed(id, text) => {
                if let Some(card) = self.card(id) {
                    card.text = match card.question.typed {
                        Typed::Digits(most) | Typed::Pin(most)
                            if text.as_str().chars().count() > most =>
                        {
                            Secret::from(text.as_str().chars().take(most).collect::<String>())
                        }
                        _ => text,
                    };
                }
            }
            Message::Revealed(id) => {
                if let Some(card) = self.card(id) {
                    card.revealed = !card.revealed;
                }
            }
            Message::Answer(asked) => {
                if let Some(card) = self.take(asked.0.id) {
                    asked.0.left.take();
                    let answered = asked.0.answered.take();
                    if let Some(answered) = answered {
                        answered(card.text);
                    }
                }
            }
            // Left before it shows, it is left all the same.
            Message::Leave(asked) => {
                self.take(asked.0.id);
                asked.0.answered.take();
                let left = asked.0.left.take();
                if let Some(left) = left {
                    left();
                }
            }
            Message::Kept => {}
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        self.shown.iter().map(Card::view).collect()
    }
}

/// `content` on a card in the middle of the screen, which is dimmed around
/// it: a press on the card does `kept`, and one beside it `left`.
pub fn dimmed_card<M: Clone + 'static>(content: View<M>, kept: M, left: M) -> View<M> {
    let widest = WIDTH + 2.0 * PADDING;
    let card = overlay![content.margin(Insets::all(PADDING))]
        .radius(RADIUS)
        .part(Tier::Dialog)
        .on_press(kept)
        .clamp(widest, widest)
        .align(Align::Fill, Align::Center)
        .margin(Insets::all(ROOM_AROUND));
    overlay![card]
        .background([0.0, 0.0, 0.0, DIMMED])
        .on_press(left)
        .into()
}

fn mnemonic(label: &str) -> (String, Option<char>) {
    let mut shown = String::with_capacity(label.len());
    let mut key = None;
    let mut chars = label.chars();
    while let Some(char) = chars.next() {
        match char {
            '_' => match chars.next() {
                Some('_') => shown.push('_'),
                Some(next) => {
                    key.get_or_insert(next.to_lowercase().next().unwrap_or(next));
                    shown.push(next);
                }
                None => {}
            },
            char => shown.push(char),
        }
    }
    (shown, key)
}

impl Card {
    fn view(&self) -> Surface<Message> {
        let question = &self.question;
        let (id, asked) = (self.asked.0.id, &self.asked);
        let (cancel_text, cancel_key) = mnemonic(&tr!("cancel-2"));
        let (answer_text, answer_key) = mnemonic(&question.answer);
        let typing = question.typed != Typed::Nothing;
        let cancel = button(cancel_text)
            .large()
            .on_glass()
            .on_press(Message::Leave(asked.clone()))
            .key("cancel");
        let answer = button(answer_text)
            .large()
            .on_glass()
            .on_press(Message::Answer(asked.clone()))
            .key("answer");
        let answer = match question.kind {
            Answer::Suggested => answer.suggested(),
            Answer::Destructive => answer.destructive(),
        };
        let (cancel, answer) = match (typing, question.answer_by_default) {
            (false, true) => (cancel, answer.autofocus()),
            (false, false) => (cancel.autofocus(), answer),
            (true, _) => (cancel, answer),
        };
        let by_default = if question.answer_by_default {
            Message::Answer(asked.clone())
        } else {
            Message::Leave(asked.clone())
        };
        let mut content: Vec<View<_>> = vec![
            label(question.heading.clone())
                .font(HEADING_FONT)
                .centered()
                .max_text_width(WIDTH)
                .key("heading")
                .into(),
            label(question.body.clone())
                .font(Font::BODY)
                .centered()
                .max_text_width(WIDTH)
                .margin(Insets {
                    top: 8.0,
                    bottom: 20.0,
                    ..Insets::default()
                })
                .key("body")
                .into(),
        ];
        if typing {
            content.push(self.field(by_default).key("field"));
        }
        content.push(
            row![cancel, answer]
                .homogeneous()
                .spacing(SPACING)
                .key("buttons")
                .into(),
        );
        let (leave, answer) = (asked.clone(), asked.clone());
        let dimmed = dimmed_card(
            column(content).into(),
            Message::Kept,
            Message::Leave(asked.clone()),
        )
        .on_key(move |keystroke| {
            if !keystroke.pressed {
                return None;
            }
            if keystroke.keysym == Keysym::Escape {
                return Some(Message::Leave(leave.clone()));
            }
            if !keystroke.modifiers.alt {
                return None;
            }
            let typed = keystroke.text.to_lowercase().chars().next();
            if typed.is_some() && typed == answer_key {
                Some(Message::Answer(answer.clone()))
            } else if typed.is_some() && typed == cancel_key {
                Some(Message::Leave(leave.clone()))
            } else {
                None
            }
        });
        layer(
            id,
            LayerOptions {
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
                exclusive_zone: -1,
                keyboard: KeyboardInteractivity::Exclusive,
                output: self.output.clone(),
                namespace: "question".to_owned(),
                ..LayerOptions::default()
            },
            dimmed,
        )
        .fading_out(Spring::SWIFT)
    }

    fn field(&self, entered: Message) -> View<Message> {
        let id = self.asked.0.id;
        let typed = match self.question.typed {
            Typed::Password => password_entry(&self.text).show_password(self.revealed),
            Typed::Pin(_) => password_entry(&self.text)
                .show_password(self.revealed)
                .numeric(),
            Typed::Digits(_) => entry(self.text.as_str()).numeric(),
            Typed::Text | Typed::Nothing => entry(self.text.as_str()),
        }
        .on_password_input(move |text| Message::Typed(id, text))
        .on_submit(entered)
        .autofocus()
        .align(Align::Fill, Align::Center)
        .expand_width()
        .key("entry");
        // It takes no focus, so that the typing stays with the field.
        let peek = matches!(self.question.typed, Typed::Password | Typed::Pin(_)).then(|| {
            icon(
                if self.revealed {
                    "view-conceal-symbolic"
                } else {
                    "view-reveal-symbolic"
                },
                16.0,
            )
            .align(Align::Center, Align::Center)
            .accessible_name(tr!("show-text"))
            .toggled(self.revealed)
            .focusable(false)
            .on_press(Message::Revealed(id))
            .key("peek")
        });
        overlay![row![typed, ..peek].spacing(6.0).margin(Insets {
            top: 0.0,
            right: FIELD_SIDES,
            bottom: 0.0,
            left: FIELD_SIDES,
        })]
        .min_size(0.0, FIELD_HEIGHT)
        .radius(meridian_toolkit::style::control_radius(FIELD_HEIGHT))
        .held_control(true, false)
        .focus_within()
        .margin(Insets {
            bottom: 20.0,
            ..Insets::default()
        })
        .into()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_mnemonic_is_the_letter_after_the_first_lone_underscore() {
        assert_eq!(
            super::mnemonic("_Empty Trash"),
            ("Empty Trash".to_owned(), Some('e'))
        );
        assert_eq!(
            super::mnemonic("Save __as _It"),
            ("Save _as It".to_owned(), Some('i'))
        );
        assert_eq!(super::mnemonic("Plain"), ("Plain".to_owned(), None));
    }
}
