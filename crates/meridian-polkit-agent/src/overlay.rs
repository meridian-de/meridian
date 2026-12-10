//! What the agent asks on: a card over everything, the screen dimmed
//! around it, separate from regular windows. One card shows at a
//! time; one taken down fades out as the next comes in.

use meridian_locale::tr;
use std::{cell::Cell, hash::Hash, rc::Rc};

use meridian_toolkit::{
    Align, Anchor, Component, Context, Entry, Font, Insets, KeyboardInteractivity, Keysym, Label,
    Layer, LayerOptions, Secret, Sender, Spring, Surface, View, Widget, WidgetAccess, WidgetInput,
    WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion, entry, entry_row, icon, label, layer,
    overlay, password_entry, row, suffix,
};

/// Total card width including padding; long text wraps inside this width.
const CARD_RADIUS: f32 = 28.0;
const CARD_WIDTH: f32 = 380.0;
const CARD_PADDING: f32 = 24.0;
/// What is inside the card is as wide as it at most.
pub const CONTENT_WIDTH: f32 = CARD_WIDTH - 2.0 * CARD_PADDING;
/// Between what is on the card.
pub const SPACING: f32 = 12.0;
const DIMMED: f32 = 0.3;
const CAPS_LOCK: f32 = 0.3;
/// Of a dialog's card lists.
pub const LIST_RADIUS: f32 = 20.0;

/// A password field on a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    Password,
    /// The password typed again, as a new one is.
    Confirmation,
}

/// A button along the bottom of a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Button {
    Cancel,
    /// Only Meridian's keyring asks with a third.
    Other,
    Proceed,
}

/// What the views on a card tell it.
#[derive(Debug, Clone)]
pub enum Said {
    Typed(Field, Secret),
    /// Enter pressed in a field.
    Entered(Field),
    /// The keyboard's focus came into a field, or left it.
    Focused(Field, bool),
    /// A field's text shown as it is, or as dots again.
    Revealed(Field),
    /// The choice under the fields switched.
    Flipped,
    /// Who to authenticate as, picked in the menu of them.
    Picked(usize),
    Pressed(Button),
    Escape,
}

/// What shows on the overlay.
pub trait Card {
    /// What it shows, in `style`, its views telling `to`; Caps Lock is on
    /// while `caps_lock`.
    fn view(&self, to: To, caps_lock: bool) -> View<Message>;
    /// How often an answer given on it was refused, which it shakes at.
    fn refusals(&self) -> u32;
    fn heard(self: Rc<Self>, said: Said);
}

#[derive(Clone)]
pub enum Message {
    Show(u64, Rc<dyn Card>),
    Changed,
    Leave(u64),
    Said(u64, Said),
    CapsLock(bool),
}

/// Who a view's message is for: the card shown as this.
#[derive(Debug, Clone, Copy)]
pub struct To(u64);

impl To {
    pub fn said(self, said: Said) -> Message {
        Message::Said(self.0, said)
    }
}

/// Puts cards up on the overlay and takes them down.
#[derive(Clone)]
pub struct Asking {
    sender: Sender<Message>,
    shown: Rc<Cell<u64>>,
}

impl Asking {
    /// Shows `card` in place of any other, as what it is known by.
    pub fn show(&self, card: Rc<dyn Card>) -> u64 {
        let shown = self.shown.get() + 1;
        self.shown.set(shown);
        self.sender.send(Message::Show(shown, card));
        shown
    }

    /// Shows again the card shown, as what it shows changed.
    pub fn changed(&self) {
        self.sender.send(Message::Changed);
    }

    /// Gives the keyboard's focus to the view keyed `key` on the card up.
    pub fn focus(&self, key: impl Hash) {
        self.sender.focus(key);
    }

    /// Takes the card known as `shown` down, if it is up.
    pub fn leave(&self, shown: u64) {
        self.sender.send(Message::Leave(shown));
    }
}

pub struct Overlay {
    card: Option<(u64, Rc<dyn Card>)>,
    caps_lock: bool,
}

impl Overlay {
    pub fn new(sender: Sender<Message>) -> (Self, Asking) {
        let overlay = Self {
            card: None,
            caps_lock: false,
        };
        let asking = Asking {
            sender,
            shown: Rc::default(),
        };
        (overlay, asking)
    }
}

impl Component for Overlay {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Show(shown, card) => self.card = Some((shown, card)),
            Message::Changed => {}
            Message::Leave(gone) => {
                if self.card.as_ref().is_some_and(|(shown, _)| *shown == gone) {
                    self.card = None;
                }
            }
            Message::Said(to, said) => {
                if let Some((shown, card)) = &self.card
                    && *shown == to
                {
                    Rc::clone(card).heard(said);
                }
            }
            Message::CapsLock(on) => self.caps_lock = on,
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        let Some((shown, card)) = &self.card else {
            return Vec::new();
        };
        let to = To(*shown);
        let content = card
            .view(to, self.caps_lock)
            .margin(Insets::all(CARD_PADDING));
        let card = overlay![content]
            .min_size(CARD_WIDTH, 0.0)
            .radius(CARD_RADIUS)
            .dialog()
            .refused(card.refusals())
            .align(Align::Center, Align::Center);
        let dimmed = overlay![card]
            .background([0.0, 0.0, 0.0, DIMMED])
            .on_key(move |keystroke| {
                (keystroke.pressed && keystroke.keysym == Keysym::Escape)
                    .then(|| to.said(Said::Escape))
            });
        vec![
            layer(
                shown,
                LayerOptions {
                    layer: Layer::Overlay,
                    anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
                    exclusive_zone: -1,
                    keyboard: KeyboardInteractivity::Exclusive,
                    namespace: "authentication".to_owned(),
                    ..LayerOptions::default()
                },
                dimmed,
            )
            .fading(Spring::SWIFT),
        ]
    }
}

/// A card's title over it.
pub fn title<M>(text: impl Into<String>) -> View<M> {
    label(text)
        .font(Font::TITLE)
        .centered()
        .max_text_width(CONTENT_WIDTH)
        .into()
}

/// Text on a card.
pub fn text<M>(text: impl Into<String>) -> Label<M> {
    label(text).centered().max_text_width(CONTENT_WIDTH)
}

/// A heading on a card, as a name.
pub fn heading<M>(text: impl Into<String>) -> View<M> {
    label(text)
        .font(Font::HEADING)
        .centered()
        .max_text_width(CONTENT_WIDTH)
        .into()
}

/// A button along the bottom of a card, the one that does what is asked
/// `suggested`, pressed by `pressed` while `sensitive`.
pub fn button(
    text: impl Into<String>,
    suggested: bool,
    sensitive: bool,
    pressed: Message,
) -> View<Message> {
    let button = meridian_toolkit::button(text)
        .large()
        .on_glass()
        .enabled(sensitive)
        .on_press(pressed);
    if suggested {
        button.suggested().into()
    } else {
        button.into()
    }
}

/// `buttons` side by side along the bottom of a card, each as wide.
pub fn buttons(buttons: impl IntoIterator<Item = View<Message>>) -> View<Message> {
    row(buttons)
        .homogeneous()
        .spacing(SPACING)
        .margin(Insets {
            top: SPACING,
            ..Insets::default()
        })
        .into()
}

/// A password field in a row, as a card shows it.
pub struct PasswordRow<'a> {
    pub field: Field,
    pub title: String,
    pub text: &'a Secret,
    /// It has the keyboard's focus.
    pub focused: bool,
    pub revealed: bool,
    pub caps_lock: bool,
    pub sensitive: bool,
    /// It takes the focus as the card shows.
    pub autofocus: bool,
}

/// A plain text field in a row, for prompts that echo what is typed.
pub struct TextRow<'a> {
    pub field: Field,
    pub title: String,
    pub text: &'a str,
    pub sensitive: bool,
    pub autofocus: bool,
}

fn wire_entry(input: Entry<Message>, to: To, field: Field, autofocus: bool) -> Entry<Message> {
    let input = input
        .on_password_input(move |text| to.said(Said::Typed(field, text)))
        .on_submit(to.said(Said::Entered(field)))
        .on_focus(move |focused| to.said(Said::Focused(field, focused)));
    if autofocus { input.autofocus() } else { input }
}

/// The row `input` describes, showing what is typed without masking.
pub fn text_row(to: To, input: &TextRow<'_>) -> View<Message> {
    let field = wire_entry(entry(input.text), to, input.field, input.autofocus);
    entry_row(input.title.clone(), field)
        .enabled(input.sensitive)
        .key(input.field)
        .into()
}

/// The row `password` describes, telling `to` what is typed in it.
pub fn password_row(to: To, password: &PasswordRow<'_>) -> View<Message> {
    let field = password.field;
    let input = wire_entry(
        password_entry(password.text).show_password(password.revealed),
        to,
        field,
        password.autofocus,
    );
    let caps_lock = (password.caps_lock && password.focused)
        .then(|| suffix(icon("caps-lock-symbolic", 16.0).opacity(CAPS_LOCK)).key("caps lock"));
    // It takes no focus, so that the typing stays with the field.
    let peek = suffix(icon(
        if password.revealed {
            "view-conceal-symbolic"
        } else {
            "view-reveal-symbolic"
        },
        16.0,
    ))
    .flat_control()
    .accessible_name(tr!("show-text"))
    .toggled(password.revealed)
    .focusable(false)
    .on_press(to.said(Said::Revealed(field)))
    .key("peek");
    entry_row(password.title.clone(), input)
        .suffixes(caps_lock.into_iter().chain([peek]))
        .enabled(password.sensitive)
        .key(field)
        .into()
}
