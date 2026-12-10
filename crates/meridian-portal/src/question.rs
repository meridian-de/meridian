//! A deny/grant question in a window of its own, which is what the Access
//! backend is and what a screenshot asks before it takes one.

use meridian_locale::tr;
use std::{
    cell::{OnceCell, RefCell},
    path::PathBuf,
    rc::Rc,
};

use futures_channel::oneshot;
use meridian_toolkit::{
    Align, Axis, Context, Display, Font, Insets, Keysym, View, Widget, WidgetInput, WidgetLayout,
    WidgetLook, button, card_list, check, column, combo_row, fitted_picture, icon, label, list_row,
    overlay, radio, row, scroll,
    style::{Choices, DIM},
    surface::{Component, Running, Surface, WidgetMaterial, WindowOptions, window},
    switch, switch_row,
};

const WIDTH: u32 = 380;
const PADDING: f32 = 24.0;
const SPACING: f32 = 12.0;
const ICON: f32 = 48.0;
/// The most the list of sources on offer takes down before it scrolls.
const SOURCES_HEIGHT: f32 = 360.0;
const PICTURE_HEIGHT: f32 = 200.0;
const PICTURE_RADIUS: f32 = 12.0;
const APP_ID: &str = "xdg-desktop-portal-meridian";

/// One of the lists an app can attach to a question. One with no options
/// is a plain on/off choice.
pub struct Choice {
    pub id: String,
    pub label: String,
    /// Each option by its id and its label.
    pub options: Vec<(String, String)>,
    pub initial: String,
}

pub struct Answer {
    pub granted: bool,
    /// What each choice was left at, by the choice's id.
    pub choices: Vec<(String, String)>,
    /// The sources on offer picked, by their place among them.
    pub picked: Vec<usize>,
    /// Whether the choice is to be remembered.
    pub remembered: bool,
}

#[derive(Default)]
pub struct Text {
    pub title: String,
    pub subtitle: String,
    pub body: String,
    pub deny_label: String,
    pub grant_label: String,
    pub icon: String,
    pub modal: bool,
}

/// What a question shows under its choices, for one that needs more than
/// a list to answer it.
pub enum Extra {
    Nothing,
    /// Shortcuts asked for: what each does, and the keys it is on as they
    /// are shown, or none.
    Shortcuts(Vec<(String, Option<String>)>),
    Sources(Sources),
    /// The picture in this file, which the question is about.
    Picture(PathBuf),
}

/// Screens and windows on offer, one or more of which is picked.
pub struct Sources {
    /// Each under the heading of its group, with its title and subtitle.
    pub offered: Vec<Source>,
    pub multiple: bool,
    /// What remembering the choice means, when the app asked to keep it.
    pub remember: Option<String>,
}

pub struct Source {
    pub group: String,
    pub title: String,
    pub subtitle: String,
}

/// The question on screen until dropped.
pub struct Question {
    id: u64,
    answered: oneshot::Receiver<Answer>,
}

/// The name an app goes by, from its desktop entry.
pub fn app_name(app_id: &str) -> String {
    if app_id.is_empty() {
        return tr!("an-application");
    }
    meridian_desktop::apps::find(app_id).map_or_else(|| app_id.to_owned(), |app| app.name())
}

thread_local! {
    static ASKING: OnceCell<Running<Asking>> = const { OnceCell::new() };
}

/// Asks questions on `display` from now on.
pub fn start(display: &Display) {
    ASKING.with(|asking| {
        let _ = asking.set(Running::new(display, |_| Asking::default()));
    });
}

/// Whether there is a display to put a window on. Without one the portal
/// can still answer for settings, but it cannot ask anything.
pub fn can_ask() -> bool {
    ASKING.with(|asking| asking.get().is_some())
}

fn send(message: Message) {
    ASKING.with(|asking| {
        if let Some(asking) = asking.get() {
            asking.sender().send(message);
        }
    });
}

impl Question {
    /// Puts the question up, over the app's window when `parent_window` is
    /// one the app exported, with `extra` under its choices.
    pub fn new(text: &Text, choices: Vec<Choice>, extra: Extra, parent_window: &str) -> Self {
        let (sender, answered) = oneshot::channel();
        let id = NEXT.with(|next| {
            let id = next.get();
            next.set(id + 1);
            id
        });
        let values = choices
            .iter()
            .map(|choice| {
                if choice.options.is_empty() {
                    usize::from(choice.initial == "true")
                } else {
                    choice
                        .options
                        .iter()
                        .position(|(id, _)| *id == choice.initial)
                        .unwrap_or(0)
                }
            })
            .collect();
        let picked = match &extra {
            Extra::Sources(sources) => (0..sources.offered.len()).map(|at| at == 0).collect(),
            _ => Vec::new(),
        };
        let card = Card {
            id,
            title: text.title.clone(),
            heading: if text.subtitle.is_empty() {
                text.title.clone()
            } else {
                text.subtitle.clone()
            },
            body: text.body.clone(),
            deny: or(&text.deny_label, || tr!("dont-allow")),
            grant: or(&text.grant_label, || tr!("allow")),
            icon: text.icon.clone(),
            modal: text.modal,
            // xdg-desktop-portal passes the parent as a handle exported
            // over xdg-foreign, prefixed with the windowing system it came
            // from.
            parent: parent_window.strip_prefix("wayland:").map(str::to_owned),
            choices,
            values,
            extra,
            picked,
            remembered: false,
            answered: Some(sender),
        };
        send(Message::Ask(Rc::new(RefCell::new(Some(card)))));
        Self { id, answered }
    }

    pub async fn answer(&mut self) -> Answer {
        (&mut self.answered).await.unwrap_or(Answer {
            granted: false,
            choices: Vec::new(),
            picked: Vec::new(),
            remembered: false,
        })
    }
}

thread_local! {
    static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

impl Drop for Question {
    fn drop(&mut self) {
        send(Message::Withdraw(self.id));
    }
}

fn or(text: &str, fallback: impl FnOnce() -> String) -> String {
    if text.is_empty() {
        fallback()
    } else {
        text.to_owned()
    }
}

struct Card {
    id: u64,
    title: String,
    heading: String,
    body: String,
    deny: String,
    grant: String,
    icon: String,
    modal: bool,
    parent: Option<String>,
    choices: Vec<Choice>,
    values: Vec<usize>,
    extra: Extra,
    picked: Vec<bool>,
    remembered: bool,
    answered: Option<oneshot::Sender<Answer>>,
}

impl Card {
    fn grantable(&self) -> bool {
        self.picked.is_empty() || self.picked.contains(&true)
    }

    fn answer(&mut self, granted: bool) {
        let Some(sender) = self.answered.take() else {
            return;
        };
        let choices = self
            .choices
            .iter()
            .zip(&self.values)
            .filter_map(|(choice, &value)| {
                let value = if choice.options.is_empty() {
                    (value == 1).to_string()
                } else {
                    choice.options.get(value)?.0.clone()
                };
                Some((choice.id.clone(), value))
            })
            .collect();
        let _ = sender.send(Answer {
            granted: granted && self.grantable(),
            choices,
            picked: (0..self.picked.len())
                .filter(|&at| self.picked[at])
                .collect(),
            remembered: self.remembered,
        });
    }
}

#[derive(Default)]
struct Asking {
    cards: Vec<Card>,
}

#[derive(Clone)]
enum Message {
    Ask(Rc<RefCell<Option<Card>>>),
    Withdraw(u64),
    Answer(u64, bool),
    Flip(u64, usize),
    Choose(u64, usize, usize),
    Pick(u64, usize),
    Remember(u64),
}

impl Component for Asking {
    type Message = Message;

    fn update(&mut self, message: Message) {
        fn card(cards: &mut [Card], id: u64) -> Option<&mut Card> {
            cards.iter_mut().find(|card| card.id == id)
        }
        match message {
            Message::Ask(card) => self.cards.extend(card.borrow_mut().take()),
            Message::Withdraw(id) => self.cards.retain(|card| card.id != id),
            Message::Answer(id, granted) => {
                if let Some(card) = card(&mut self.cards, id) {
                    card.answer(granted);
                }
                // Hidden at once; the question goes when it is dropped.
            }
            Message::Flip(id, at) => {
                if let Some(value) =
                    card(&mut self.cards, id).and_then(|card| card.values.get_mut(at))
                {
                    *value = 1 - *value;
                }
            }
            Message::Choose(id, at, option) => {
                if let Some(value) =
                    card(&mut self.cards, id).and_then(|card| card.values.get_mut(at))
                {
                    *value = option;
                }
            }
            Message::Pick(id, at) => {
                if let Some(card) = card(&mut self.cards, id) {
                    let multiple =
                        matches!(&card.extra, Extra::Sources(sources) if sources.multiple);
                    if multiple {
                        card.picked[at] = !card.picked[at];
                    } else {
                        card.picked
                            .iter_mut()
                            .enumerate()
                            .for_each(|(each, picked)| {
                                *picked = each == at;
                            });
                    }
                }
            }
            Message::Remember(id) => {
                if let Some(card) = card(&mut self.cards, id) {
                    card.remembered = !card.remembered;
                }
            }
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        self.cards
            .iter()
            .filter(|card| card.answered.is_some())
            .map(Card::view)
            .collect()
    }

    /// The question is the asking app's, so it is flat as an app's dialogs
    /// are, not on the shell's glass.
    fn choices(&self, session: Choices) -> Choices {
        Choices {
            app: true,
            ..session
        }
    }
}

impl Card {
    fn view(&self) -> Surface<Message> {
        let id = self.id;
        let mut content: Vec<View<_>> = Vec::new();
        if !self.icon.is_empty() {
            content.push(
                icon(self.icon.clone(), ICON)
                    .align(Align::Center, Align::Start)
                    .into(),
            );
        }
        content.push(
            label(self.heading.clone())
                .font(Font::TITLE)
                .centered()
                .into(),
        );
        if !self.body.is_empty() {
            content.push(label(self.body.clone()).font(Font::BODY).centered().into());
        }
        if !self.choices.is_empty() {
            content.push(card_list(self.choice_rows()).into());
        }
        match &self.extra {
            Extra::Nothing => {}
            Extra::Shortcuts(shortcuts) => {
                let rows = shortcuts.iter().map(|(description, keys)| {
                    let keys = keys
                        .clone()
                        .map_or_else(|| label(tr!("no-shortcut")).opacity(DIM), label);
                    list_row(description.clone()).suffix(keys)
                });
                content.push(card_list(rows).into());
            }
            Extra::Sources(sources) => content.extend(self.sources(sources)),
            Extra::Picture(path) => content.push(
                fitted_picture(path.clone())
                    .min_size(0.0, PICTURE_HEIGHT)
                    .radius(PICTURE_RADIUS)
                    .key("picture"),
            ),
        }
        let deny = button(self.deny.clone())
            .large()
            .on_press(Message::Answer(id, false))
            // A question about what an app may do opens on the answer that
            // gives it nothing, so a stray key never grants anything.
            .autofocus()
            .key("deny");
        let grantable = self.grantable();
        let grant = button(self.grant.clone())
            .large()
            .suggested()
            .enabled(grantable)
            .opacity(if grantable { 1.0 } else { 0.5 })
            .on_press(Message::Answer(id, true))
            .key("grant");
        content.push(
            row![deny, grant]
                .homogeneous()
                .spacing(SPACING)
                .margin(Insets {
                    top: SPACING,
                    ..Insets::default()
                })
                .key("answers")
                .into(),
        );
        let root = overlay![
            column(content)
                .spacing(SPACING)
                .margin(Insets::all(PADDING))
        ]
        .dialog()
        .window_handle()
        .on_key(move |keystroke| {
            (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                .then_some(Message::Answer(id, false))
        });
        let mut options = WindowOptions::new()
            .title(self.title.clone())
            .app_id(APP_ID)
            .size(WIDTH, 0)
            .min_size(WIDTH, 0)
            .modal(self.modal)
            .corners(0);
        if let Some(parent) = &self.parent {
            options = options.parent(parent.clone());
        }
        // Closing the window is a refusal like any other.
        window(id, options, root).on_close(Message::Answer(id, false))
    }

    fn choice_rows(&self) -> Vec<View<Message>> {
        let id = self.id;
        self.choices
            .iter()
            .zip(&self.values)
            .enumerate()
            .map(|(at, (choice, &value))| {
                if choice.options.is_empty() {
                    View::from(switch_row(
                        choice.label.clone(),
                        value == 1,
                        Message::Flip(id, at),
                    ))
                } else {
                    let labels: Vec<String> = choice
                        .options
                        .iter()
                        .map(|(_, label)| label.clone())
                        .collect();
                    combo_row(choice.label.clone(), &labels, value, move |option| {
                        Message::Choose(id, at, option)
                    })
                    .into()
                }
                .key(("choice", at))
            })
            .collect()
    }

    fn sources(&self, sources: &Sources) -> Vec<View<Message>> {
        let id = self.id;
        let mut groups: Vec<(String, Vec<View<Message>>)> = Vec::new();
        for (at, source) in sources.offered.iter().enumerate() {
            let picked = self.picked.get(at).copied().unwrap_or(false);
            let mark = if sources.multiple {
                check(picked)
            } else {
                radio(picked)
            };
            let line = list_row(source.title.clone())
                .subtitle(source.subtitle.clone())
                .prefix(mark)
                .on_press(Message::Pick(id, at))
                .key(("source", at));
            match groups.iter_mut().find(|(group, _)| *group == source.group) {
                Some((_, lines)) => lines.push(line.into()),
                None => groups.push((source.group.clone(), vec![line.into()])),
            }
        }
        let mut shown: Vec<View<_>> = Vec::new();
        if !groups.is_empty() {
            let lists = groups.into_iter().map(|(group, lines)| {
                column![
                    label(group)
                        .font(Font::HEADING)
                        .align(Align::Start, Align::Center),
                    card_list(lines),
                ]
                .spacing(6.0)
            });
            shown.push(
                scroll(Axis::Down, column(lists).spacing(SPACING))
                    .max_content_size(SOURCES_HEIGHT)
                    .key("sources")
                    .into(),
            );
        }
        if let Some(meaning) = &sources.remember {
            shown.push(
                card_list([list_row(tr!("remember-this-selection"))
                    .subtitle(meaning.clone())
                    .suffix(switch(self.remembered))
                    .on_press(Message::Remember(id))])
                .key("remember")
                .into(),
            );
        }
        shown
    }
}
