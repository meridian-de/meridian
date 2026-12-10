//! The keys, on a plate along the bottom of the display that Meridian shows
//! and fades out: pages of them, which the keys along the bottom turn to, each
//! typing what it says through the seat, and a toolbar above them. A long
//! press on a letter offers its accented ones; Backspace held goes on
//! deleting. Shift, Control, Alt and Super tapped hold for the next key,
//! tapped twice stay on, and held down hold while other fingers type.
//!
//! A finger moving across the letters glides a word, and over the keys
//! the words it or the word being typed may be are offered; space corrects
//! a mistyped word. Slid left from Backspace a finger deletes words, the
//! more the further it goes, slid down the toolbar it sends the keys down,
//! and slid along the space bar it moves the text cursor. The toolbar's
//! menu sets the plate out docked, its keys across it or in its middle,
//! floating where its handle drags it, split in two for the thumbs or
//! narrowed to one side; its resize button frames the plate with handles
//! to make it larger or smaller.

mod glide;
mod look;
mod place;
mod press;
mod strip;
mod toolbar;
mod typed;

use std::{
    cell::Cell,
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

use meridian_control::{Follower, Layouts};
use meridian_toolkit::{
    Context, Display, Drag, Haptic, Phase, Placed as PopoverPlaced, Sender, Spring, Timer, Touch,
    View, Widget, WidgetInput, WidgetLayout, grid, overlay, row, stack,
    style::{Choices, Style},
    surface::{Component, Output, Surface, layer},
};
use meridian_typing::{Key as Pressed, Modifiers, Named};
use meridian_words::Lexicon;

use crate::{
    clipboard::ClipboardPage,
    emoji::{EmojiGroup, EmojiPage},
    kept::{Floating, Kept, Mode, Orientation, Side},
    layout::{self, Action, Control, Extras, Key, Modifier, Page},
    seat::{Field, Purpose, Seat},
};

use self::{
    place::{Dragging, Frame, Grip, Resize},
    press::{Offered, Press},
    strip::Strip,
    toolbar::Tool,
    typed::Replaced,
};

pub use self::look::{KEY_MARGIN, KEY_RADIUS, font};

const DOUBLE_TAP: Duration = Duration::from_millis(400);
/// Backspace held deletes again after this, then every `REPEAT`.
const REPEAT_DELAY: Duration = Duration::from_millis(400);
const REPEAT: Duration = Duration::from_millis(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shift {
    Off,
    Capital,
    Once,
    Locked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Latch {
    Once,
    Locked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Shown {
    Keys,
    Emoji,
    Clipboard,
}

#[derive(Debug, Clone)]
struct Placed {
    key: Key,
    column: u32,
    span: u32,
    row: u32,
}

#[derive(Debug, Default)]
struct Grid {
    keys: Vec<Placed>,
    columns: u32,
    rows: u32,
    size: (f32, f32),
}

type Built = (Vec<Vec<Key>>, String, bool);

#[derive(Debug, Clone)]
pub enum Message {
    /// A finger or the pointer on the grid.
    Finger(Touch),
    /// The press numbered so was held still long enough.
    Held(u64),
    /// Backspace held long enough to go on deleting, and each time it does.
    Repeating,
    Repeat,
    /// A key off the grid, as the emoji page's, pressed.
    Act(Action),
    /// Backspace off the grid, down or lifted.
    Delete(bool),
    /// One of the accents offered tapped, and where they went.
    Accent(usize),
    AccentsPlaced(PopoverPlaced),
    Tool(Tool),
    ModesDismissed,
    Mode(Mode),
    SwapSides,
    Resize(Resize),
    /// A finger on the floating plate's handle, or on the frame round it.
    Grip(Grip, Touch),
    Emoji(String),
    EmojiGroup(usize),
    EmojiLoaded(Rc<Vec<EmojiGroup>>, Vec<String>),
    EmojiRecent(Vec<String>),
    Paste(String),
    Entries(Vec<String>),
    ClipboardChanged,
    ClearClipboard,
    /// Settings, the field, the layouts or the displays changed.
    Kept,
    Field,
    Layouts(Layouts),
    Outputs(Vec<Output>),
    /// The words of the layout described so, read, or none for it.
    Words(String, Option<Rc<Lexicon>>),
    /// The toolbar dragged.
    ToolbarDragged(Drag),
    /// A word on the strip tapped, or held.
    Pick(usize),
    Keep(usize),
    /// Whether the keys were pulled in from a side edge, floating until
    /// gone whatever the mode.
    Pulled(bool),
}

pub struct Keys {
    sender: Sender<Message>,
    seat: Rc<Seat>,
    kept: Kept,
    _follower: Option<Follower>,
    layouts: Layouts,
    outputs: Vec<Output>,
    orientation: Orientation,
    mode: Mode,
    one_handed_side: Side,
    height: f64,
    centred: Option<i32>,
    floating: Floating,
    pulled: bool,
    resizing: bool,
    dragging: Option<Dragging>,
    drawn: Cell<Frame>,
    modes_open: bool,
    shown: Shown,
    page: Page,
    extras: Extras,
    built: Option<Built>,
    grid: Grid,
    presses: Vec<Press>,
    pressed: u64,
    previewed: Option<usize>,
    offered: Option<Offered>,
    shift: Shift,
    tapped: Option<(Action, Instant)>,
    modifiers: HashMap<Modifier, Latch>,
    repeating: Option<Timer>,
    active: bool,
    taken_up: u32,
    words: Option<Rc<Lexicon>>,
    words_of: Option<String>,
    replaced: Option<Replaced>,
    word: String,
    strip: Option<Strip>,
    last_typed: Option<char>,
    emoji: Option<EmojiPage>,
    clipboard: Option<ClipboardPage>,
    login_screen: bool,
}

impl Keys {
    pub fn new(
        display: &Display,
        seat: Rc<Seat>,
        sender: Sender<Message>,
        login_screen: bool,
    ) -> Self {
        let kept = Kept::new(login_screen);
        let told = sender.clone();
        kept.connect_changed(move || told.send(Message::Kept));
        let told = sender.clone();
        seat.connect_changed(move || told.send(Message::Field));
        let told = sender.clone();
        display.on_outputs(move |outputs| told.send(Message::Outputs(outputs.to_vec())));
        let told = sender.clone();
        let follower =
            meridian_control::follow(&["keyboard-layout", "on-screen-keyboard"], move |event| {
                if event["event"] == "on-screen-keyboard" {
                    told.send(Message::Pulled(
                        meridian_control::Keys::told(event).floating,
                    ));
                } else {
                    told.send(Message::Layouts(Layouts::told(event)));
                }
            });
        let mut emoji = EmojiPage::new(sender.clone());
        emoji.preload(!login_screen);
        let mut keys = Self {
            sender,
            seat,
            one_handed_side: kept.side(),
            kept,
            _follower: follower,
            layouts: Layouts::default(),
            outputs: display.outputs(),
            orientation: Orientation::Landscape,
            mode: Mode::Docked,
            height: 1.0,
            centred: None,
            floating: Floating::default(),
            pulled: false,
            resizing: false,
            dragging: None,
            drawn: Cell::default(),
            modes_open: false,
            shown: Shown::Keys,
            page: Page::Letters,
            extras: Extras::default(),
            built: None,
            grid: Grid::default(),
            presses: Vec::new(),
            pressed: 0,
            previewed: None,
            offered: None,
            shift: Shift::Off,
            tapped: None,
            modifiers: HashMap::new(),
            repeating: None,
            active: false,
            taken_up: 0,
            words: None,
            words_of: None,
            replaced: None,
            word: String::new(),
            strip: None,
            last_typed: None,
            emoji: Some(emoji),
            clipboard: None,
            login_screen,
        };
        keys.take_up_kept();
        keys
    }

    fn follow_field(&mut self) {
        let field = self.seat.field();
        if field.active && !self.active {
            self.let_go_of_presses();
            self.page = match field.purpose {
                Purpose::Digits => Page::Numbers,
                Purpose::Text | Purpose::Terminal => Page::Letters,
            };
            self.shown = Shown::Keys;
        }
        if !field.active {
            self.let_go_of_presses();
        }
        let field_changed = field.active != self.active || field.taken_up != self.taken_up;
        if field_changed {
            self.typed_other();
        }
        self.active = field.active;
        self.taken_up = field.taken_up;
        self.shift = shift_for_field(self.shift, &field, field_changed);
        self.follow_word(&field);
        self.show_page();
    }

    fn group(&self) -> (u32, usize, String) {
        let active = self.layouts.active.max(1);
        let short = self
            .layouts
            .short
            .get(active - 1)
            .cloned()
            .unwrap_or_default();
        (
            u32::try_from(active - 1).unwrap_or(0),
            self.layouts.names.len().max(1),
            short,
        )
    }

    fn show_page(&mut self) {
        let (group, layouts, short) = self.group();
        let letters = self.seat.letters(group);
        let field = self.seat.field();
        let kept = self.kept.extras();
        self.extras = Extras {
            keys: kept.keys || field.active && field.purpose == Purpose::Terminal,
            ..kept
        };
        let rows = layout::page(self.page, &letters, layouts, self.extras);
        let built = (rows, short, self.mode == Mode::Split);
        if self.built.as_ref() != Some(&built) {
            self.build(&built);
            self.built = Some(built);
        }
    }

    fn build(&mut self, (rows, _, split): &Built) {
        self.let_go_of_presses();
        let widest = rows.iter().map(|row| layout::width(row)).max().unwrap_or(0);
        let middle = widest / 2;
        let gap = if *split { widest / 2 } else { 0 };
        let mut keys = Vec::new();
        for (y, row) in (0..).zip(rows) {
            let mut x = (widest - layout::width(row)) / 2;
            for key in row {
                let end = x + key.width;
                // Split, a key across the middle goes to the half most of
                // it is in, but for the space bar, which both halves have.
                let pieces = if gap == 0 || end <= middle {
                    vec![(x, key.width)]
                } else if key.action == Action::Space && x < middle {
                    vec![(x, middle - x), (middle + gap, end - middle)]
                } else if x + key.width / 2 < middle {
                    vec![(x, key.width)]
                } else {
                    vec![(x + gap, key.width)]
                };
                for (column, span) in pieces {
                    keys.push(Placed {
                        key: key.clone(),
                        column,
                        span,
                        row: y,
                    });
                }
                x = end;
            }
        }
        self.grid.keys = keys;
        self.grid.columns = widest + gap;
        self.grid.rows = u32::try_from(rows.len()).unwrap_or(0);
    }

    fn act(&mut self, action: &Action) {
        if !holds(action) {
            self.use_held_down();
        }
        match action {
            Action::Text { plain, shifted } => {
                if self.modifiers_held() == Modifiers::NONE {
                    let text = if self.upper() { shifted } else { plain };
                    self.type_tapped(&text.clone());
                } else if let Some(character) = plain.chars().next() {
                    self.seat.press(Pressed::Character(character), self.held());
                    self.let_go_of_modifiers();
                    self.typed_other();
                }
            }
            Action::Space => self.type_space(),
            Action::Backspace => self.backspace(),
            Action::Enter => self.press(Named::Return),
            Action::Control(control) => self.press(named(*control)),
            Action::Modifier(modifier) => {
                let again = self.tapped_again(action);
                match (self.modifiers.get(modifier), again) {
                    (None, _) => {
                        self.modifiers.insert(*modifier, Latch::Once);
                    }
                    (Some(Latch::Once), true) => {
                        self.modifiers.insert(*modifier, Latch::Locked);
                    }
                    (Some(_), _) => {
                        self.modifiers.remove(modifier);
                    }
                }
            }
            Action::Shift => self.tap_shift(),
            Action::Page(page) => {
                self.let_go_of_presses();
                self.page = *page;
                self.shown = Shown::Keys;
                self.show_page();
            }
            Action::NextLayout => {
                let (group, layouts, _) = self.group();
                meridian_control::switch_layout((group as usize + 1) % layouts + 1);
            }
        }
    }

    fn type_text(&mut self, text: &str) {
        self.seat.type_text(text);
        self.took(text);
    }

    fn took(&mut self, text: &str) {
        self.replaced = None;
        self.strip.take_if(|strip| strip.glided());
        self.last_typed = text.chars().next_back().or(self.last_typed);
        if matches!(self.shift, Shift::Once | Shift::Capital) {
            self.shift = Shift::Off;
        }
    }

    fn typed_other(&mut self) {
        self.replaced = None;
        self.strip.take_if(|strip| strip.glided());
        self.last_typed = None;
    }

    fn backspace(&mut self) {
        self.seat
            .press(Pressed::Named(Named::BackSpace), self.held());
        self.typed_other();
    }

    fn start_deleting(&mut self) {
        self.use_held_down();
        if !self.take_back() {
            self.backspace();
        }
        self.repeating = Some(self.sender.after(REPEAT_DELAY, Message::Repeating));
    }

    fn press(&mut self, named: Named) {
        self.seat.press(Pressed::Named(named), self.held());
        self.let_go_of_modifiers();
        self.typed_other();
    }

    fn tap_shift(&mut self) {
        let again = self.tapped_again(&Action::Shift);
        self.shift = match (self.shift, again) {
            (Shift::Off, _) => Shift::Once,
            (Shift::Once, true) => Shift::Locked,
            (Shift::Capital | Shift::Once | Shift::Locked, _) => Shift::Off,
        };
    }

    fn tapped_again(&mut self, action: &Action) -> bool {
        let now = Instant::now();
        self.tapped
            .replace((action.clone(), now))
            .is_some_and(|(tapped, at)| tapped == *action && now.duration_since(at) < DOUBLE_TAP)
    }

    fn upper(&self) -> bool {
        self.shift != Shift::Off || self.held_down().contains(&Action::Shift)
    }

    fn modifiers_held(&self) -> Modifiers {
        let down = self.held_down();
        [
            (Modifier::Control, Modifiers::CONTROL),
            (Modifier::Alt, Modifiers::ALT),
            (Modifier::Super, Modifiers::SUPER),
        ]
        .into_iter()
        .filter(|(modifier, _)| {
            self.modifiers.contains_key(modifier) || down.contains(&Action::Modifier(*modifier))
        })
        .fold(Modifiers::NONE, |held, (_, bit)| held | bit)
    }

    fn held(&self) -> Modifiers {
        let shift = matches!(self.shift, Shift::Once | Shift::Locked)
            || self.held_down().contains(&Action::Shift);
        if shift {
            self.modifiers_held() | Modifiers::SHIFT
        } else {
            self.modifiers_held()
        }
    }

    fn let_go_of_modifiers(&mut self) {
        self.modifiers.retain(|_, latch| *latch == Latch::Locked);
        if self.shift == Shift::Once {
            self.shift = Shift::Off;
        }
    }

    fn turn_to(&mut self, shown: Shown) {
        if self.login_screen && shown == Shown::Clipboard {
            return;
        }
        self.let_go_of_presses();
        if self.shown == shown {
            self.shown = Shown::Keys;
            return;
        }
        self.shown = shown;
        match shown {
            Shown::Emoji => {
                let sender = self.sender.clone();
                self.emoji
                    .get_or_insert_with(|| EmojiPage::new(sender))
                    .show(!self.login_screen);
            }
            Shown::Clipboard => {
                let sender = self.sender.clone();
                self.clipboard
                    .get_or_insert_with(|| ClipboardPage::new(sender))
                    .show();
            }
            Shown::Keys => {}
        }
    }

    fn pick_emoji(&mut self, emoji: String) {
        self.type_text(&emoji);
        if !self.login_screen {
            meridian_loop::spawn_off_thread(move || {
                meridian_emoji::keep_picked(&emoji);
            });
        }
    }

    fn on_repeating(&mut self, start_repeat: bool) {
        if self.repeating.is_none() {
            return;
        }
        self.backspace();
        if start_repeat {
            self.repeating = Some(self.sender.every(REPEAT, Message::Repeat));
        }
    }

    fn on_delete(&mut self, down: bool) {
        if down {
            self.start_deleting();
        } else {
            self.repeating = None;
        }
    }
}

impl Component for Keys {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Finger(touch) => self.finger(touch),
            Message::Held(press) => self.held_long(press),
            Message::Repeating => self.on_repeating(true),
            Message::Repeat => self.on_repeating(false),
            Message::Act(action) => self.act(&action),
            Message::Delete(down) => self.on_delete(down),
            Message::Accent(index) => self.type_accent(index),
            Message::AccentsPlaced(placed) => {
                if let Some(offered) = &mut self.offered {
                    offered.placed = Some(placed);
                }
            }
            Message::Tool(tool) => {
                if tool == Tool::Hide {
                    self.let_go_of_presses();
                }
                self.use_tool(tool);
            }
            Message::ModesDismissed => self.modes_open = false,
            Message::Mode(_)
            | Message::SwapSides
            | Message::Resize(_)
            | Message::ClearClipboard
                if self.login_screen =>
            {
                self.modes_open = false;
            }
            Message::Mode(mode) => {
                self.modes_open = false;
                self.set_mode(mode);
            }
            Message::SwapSides => self.swap_sides(),
            Message::Resize(step) => self.resize(step),
            Message::Grip(grip, touch) => self.grip(grip, touch),
            Message::Emoji(emoji) => self.pick_emoji(emoji),
            Message::EmojiGroup(start) => {
                if let Some(page) = &mut self.emoji {
                    page.scroll_to(start);
                }
            }
            Message::EmojiLoaded(groups, recent) => {
                if let Some(page) = &mut self.emoji {
                    page.set_loaded(groups, recent);
                }
            }
            Message::EmojiRecent(recent) => {
                if let Some(page) = &mut self.emoji {
                    page.set_recent(recent);
                }
            }
            Message::Paste(text) => self.type_text(&text),
            Message::Entries(entries) => {
                if let Some(page) = &mut self.clipboard {
                    page.entries = entries;
                }
            }
            Message::ClipboardChanged => {
                if let Some(page) = self
                    .clipboard
                    .as_ref()
                    .filter(|_| self.shown == Shown::Clipboard)
                {
                    page.show();
                }
            }
            Message::ClearClipboard => crate::clipboard::clear_history(),
            Message::Kept => {
                if !self.resizing && self.dragging.is_none() {
                    self.take_up_kept();
                }
                self.follow_own_words();
            }
            Message::Field => self.follow_field(),
            Message::Layouts(layouts) => {
                self.layouts = layouts;
                self.show_page();
                self.read_words();
            }
            Message::Outputs(outputs) => {
                self.outputs = outputs;
                self.take_up_kept();
            }
            Message::Words(layout, words) => self.take_words(&layout, words),
            Message::ToolbarDragged(drag) => toolbar::dragged(drag),
            Message::Pick(index) => self.pick(index),
            Message::Keep(index) => self.keep(index),
            Message::Pulled(pulled) => {
                if self.pulled != pulled {
                    self.pulled = pulled;
                    self.take_up_kept();
                }
            }
        }
    }

    fn choices(&self, session: Choices) -> Choices {
        if self.login_screen {
            session.for_login_screen()
        } else {
            session
        }
    }

    fn view(&self, cx: &Context) -> Vec<Surface<Message>> {
        let style = cx.style();
        let Some(output) = self.output() else {
            return Vec::new();
        };
        self.drawn.set(self.frame(output));
        vec![layer(
            place::NAMESPACE,
            self.layer_options(output),
            self.plate(style, output),
        )]
    }
}

impl Keys {
    fn pages(&self, style: &Style, row_height: f32) -> View<Message> {
        let mut pages = vec![self.grid_view(style).key(Shown::Keys)];
        let (_, _, short) = self.group();
        let letters = || look::working_key(&Key::new(Action::Page(Page::Letters), 0), &short);
        let backspace = || look::working_key(&Key::new(Action::Backspace, 0), &short);
        if let Some(page) = &self.emoji {
            pages.push(
                page.view(row_height, letters(), backspace())
                    .key(Shown::Emoji),
            );
        }
        if let Some(page) = &self.clipboard {
            pages.push(
                page.view(row_height, letters(), backspace())
                    .key(Shown::Clipboard),
            );
        }
        stack(self.shown, pages).crossfade(Spring::QUICK).into()
    }

    fn grid_view(&self, style: &Style) -> View<Message> {
        let (_, _, short) = self.group();
        let upper = self.upper();
        let down = self.held_down();
        let cells = self.grid.keys.iter().enumerate().map(|(index, placed)| {
            let pressed = self
                .presses
                .iter()
                .any(|press| press.pressed && press.key == Some(index));
            let mut key = self
                .key_view(style, &placed.key, &short, upper, &down, pressed)
                .key(index)
                .cell(
                    placed.column as usize,
                    placed.row as usize,
                    placed.span as usize,
                    1,
                );
            if let Some(text) =
                press::previewed(&placed.key, upper).filter(|_| self.previewed == Some(index))
            {
                key = self.previewing(index, key, text);
            } else if let Some(offered) =
                self.offered.as_ref().filter(|offered| offered.key == index)
            {
                key = press::offering(key, offered);
            }
            key
        });
        let keys = grid(cells)
            .grid_homogeneous(true, true)
            .expand()
            .key("keys");
        overlay![keys, ..self.trail(style)]
            .expand()
            .on_touch(|touch| Some(Message::Finger(touch)))
            .touch_haptic(|touch| (touch.phase == Phase::Down).then_some(Haptic::Key))
            .into()
    }

    fn body(&self, style: &Style, display: &Output, row_height: f32) -> View<Message> {
        let rows = self.extras.rows() as f32;
        let (width, expand) = match self.mode {
            Mode::Floating => (self.floating_now(display).2 as f32, true),
            Mode::Centred => (self.centred_now(display) as f32, true),
            Mode::OneHanded => (place::one_handed_width(display) as f32, false),
            Mode::Docked | Mode::Split => (0.0, true),
        };
        let pages = self
            .pages(style, row_height)
            .min_size(width, row_height * rows);
        let pages = if expand {
            pages.expand_width()
        } else {
            pages.no_expand()
        };
        let keys = if self.mode == Mode::OneHanded {
            let side = self.side_view();
            match self.one_handed_side {
                Side::Right => row![side, pages],
                Side::Left => row![pages, side],
            }
        } else {
            row![pages]
        };
        if self.resizing {
            overlay![keys, self.frame_view(style)].into()
        } else {
            overlay![keys].into()
        }
    }
}

fn shift_for_field(current: Shift, field: &Field, field_changed: bool) -> Shift {
    if current == Shift::Locked || (!field_changed && current == Shift::Once) {
        return current;
    }
    let before = field.before.trim_end_matches(' ');
    let starts =
        before.is_empty() || before.ends_with(['.', '!', '?', '\n']) && field.before.ends_with(' ');
    let capital = field.active && field.capitalized && starts;
    if capital { Shift::Capital } else { Shift::Off }
}

fn holds(action: &Action) -> bool {
    matches!(action, Action::Shift | Action::Modifier(_))
}

fn named(control: Control) -> Named {
    match control {
        Control::Escape => Named::Escape,
        Control::Tab => Named::Tab,
        Control::Left => Named::Left,
        Control::Right => Named::Right,
        Control::Up => Named::Up,
        Control::Down => Named::Down,
        Control::Home => Named::Home,
        Control::End => Named::End,
        Control::PageUp => Named::PageUp,
        Control::PageDown => Named::PageDown,
        Control::Delete => Named::Delete,
        Control::Function(number) => Named::FUNCTIONS[usize::from(number - 1)],
    }
}

#[cfg(test)]
mod tests {
    use super::{Field, Shift, shift_for_field};

    fn active_field(before: &str, capitalized: bool) -> Field {
        Field {
            active: true,
            capitalized,
            before: before.to_owned(),
            ..Field::default()
        }
    }

    #[test]
    fn shift_once_persists_across_same_field_events_and_resets_on_focus_change() {
        assert_eq!(
            shift_for_field(Shift::Once, &active_field("hello ", true), false),
            Shift::Once,
            "in-place surrounding_text mid-sentence must keep Shift::Once"
        );
        assert_eq!(
            shift_for_field(Shift::Once, &active_field("hello. ", true), false),
            Shift::Once,
            "in-place surrounding_text at sentence start must keep Shift::Once"
        );
        assert_eq!(
            shift_for_field(Shift::Once, &active_field("hello", false), false),
            Shift::Once,
            "in-place content_type update must keep Shift::Once"
        );

        assert_eq!(
            shift_for_field(Shift::Off, &active_field("hello. ", true), false),
            Shift::Capital,
            "in-place sentence boundary still auto-capitalizes from Shift::Off"
        );
        assert_eq!(
            shift_for_field(Shift::Capital, &active_field("hello", true), false),
            Shift::Off,
            "in-place mid-sentence cursor still drops Shift::Capital to Shift::Off"
        );

        assert_eq!(
            shift_for_field(Shift::Once, &active_field("", true), true),
            Shift::Capital,
            "switching to a capitalized field at start resets Shift::Once to Shift::Capital"
        );
        assert_eq!(
            shift_for_field(Shift::Once, &active_field("abc", false), true),
            Shift::Off,
            "switching to a non-capitalized field resets Shift::Once to Shift::Off"
        );
        assert_eq!(
            shift_for_field(Shift::Once, &Field::default(), true),
            Shift::Off,
            "deactivating the field resets Shift::Once to Shift::Off"
        );
        assert_eq!(
            shift_for_field(Shift::Locked, &Field::default(), true),
            Shift::Locked,
            "Shift::Locked persists across field switches and deactivation"
        );
    }
}
