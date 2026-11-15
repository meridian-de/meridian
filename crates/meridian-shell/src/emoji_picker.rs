//! The emoji picker: a card at the pointer with a field to find emoji by
//! name, the emoji picked last and all the others in the groups of the
//! Unicode emoji list, and a row of the groups to go to. Enter or a click
//! picks one, the arrows move among them; the emoji picked is typed into
//! the window in use once the card is gone. The list is read once, while
//! nothing else is going on, and has views for the lines in sight alone.

use std::{rc::Rc, time::Duration};

use gio::prelude::*;
use meridian_emoji::Group;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, App, Axis, Component, Context, Font, Insets, Keysym, Sender, Surface, View,
    WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, column, entry, icon,
    label, lazy_grid, overlay, row, scroll, style::Choices,
};

use crate::{
    Shell,
    picker::{self, At},
};

const ACTION: &str = "emoji-picker";
const COLUMNS: usize = 9;
const LINE: f32 = 40.0;
const LINES: usize = 8;
/// Of the card, at least: as wide as its lines with its padding.
const WIDTH: f32 = COLUMNS as f32 * LINE + 40.0;
/// How long after it starts the emoji are read: clear of what the session
/// does as it starts.
const READ_AFTER: Duration = Duration::from_secs(3);
const EMOJI_FONT: Font = Font::BODY.pixel_size(24.0);
const FIELD_HEIGHT: f32 = 40.0;
const FIELD_RADIUS: f32 = 14.0;
const FIELD_SIDES: f32 = 4.0;
const FIELD_GAP: f32 = 8.0;
const FIELD_PADDING: f32 = 12.0;
const FIELD_SPACING: f32 = 10.0;
const MAGNIFIER: f32 = 16.0;
const MAGNIFIER_OPACITY: f32 = 0.7;
const TITLE_FONT: Font = Font::HEADING.size(9.17);
const TITLE_OPACITY: f32 = 0.7;
const TITLE_SIDES: f32 = 8.0;
const TITLE_GAP: f32 = 4.0;
const CELL_RADIUS: f32 = 10.0;
const NONE_OPACITY: f32 = 0.7;
const NONE_SIDES: f32 = 24.0;
const BAR_GAP: f32 = 8.0;
const GROUP_HEIGHT: f32 = 32.0;
const GROUP_ICON: f32 = 16.0;
const GROUP_OPACITY: f32 = 0.6;

enum Line {
    Title(String),
    Emoji(Vec<String>),
}

#[derive(Clone)]
struct Title {
    line: usize,
    icon: &'static str,
    name: String,
}

pub struct EmojiPicker {
    app: App<Card>,
}

impl EmojiPicker {
    pub fn new(shell: &Rc<Shell>, application: &gio::Application) -> Rc<Self> {
        let picker = Rc::new(Self {
            app: App::new(&shell.display, |sender| Card {
                shell: Rc::clone(shell),
                sender,
                groups: None,
                open: None,
                opened: 0,
                picked: None,
            }),
        });
        let action = gio::SimpleAction::new(ACTION, None);
        let weak = Rc::downgrade(&picker);
        action.connect_activate(move |_, _| {
            if let Some(picker) = weak.upgrade() {
                picker.toggle();
            }
        });
        application.add_action(&action);
        // Read ahead, for the first opening to be as quick as the rest, and
        // apart, as reading takes long enough to hold up input.
        let sender = picker.app.sender();
        glib::spawn_future_local(async move {
            glib::timeout_future(READ_AFTER).await;
            if let Ok(groups) =
                gio::spawn_blocking(|| meridian_emoji::read_drawn_in(&EMOJI_FONT)).await
            {
                sender.send(Message::Read(Rc::new(groups)));
            }
        });
        picker
    }

    fn toggle(&self) {
        if self.app.with(|card| card.open.is_some()) {
            self.app.sender().send(Message::Close);
            return;
        }
        let sender = self.app.sender();
        glib::spawn_future_local(async move {
            sender.send(Message::Open(picker::pointer().await));
        });
    }
}

#[derive(Clone)]
enum Message {
    Read(Rc<Vec<Group>>),
    Open(At),
    Typed(String),
    Scrolled(f32),
    Move(isize, isize),
    PickChosen,
    Pick(String),
    Group(usize),
    Close,
    Gone,
}

#[derive(Clone, Copy)]
enum ScrollTo {
    Top(usize),
    Sight(usize, usize),
}

struct Open {
    at: At,
    query: String,
    lines: Rc<Vec<Line>>,
    rows: Vec<usize>,
    titles: Vec<Title>,
    bar: Vec<Title>,
    chosen: Option<(usize, usize)>,
    top: usize,
    scroll: (ScrollTo, u64),
}

struct Card {
    shell: Rc<Shell>,
    sender: Sender<Message>,
    groups: Option<Rc<Vec<Group>>>,
    open: Option<Open>,
    opened: u64,
    picked: Option<String>,
}

impl Card {
    fn groups(&mut self) -> Rc<Vec<Group>> {
        Rc::clone(
            self.groups
                .get_or_insert_with(|| Rc::new(meridian_emoji::read_drawn_in(&EMOJI_FONT))),
        )
    }

    fn close(&mut self) {
        if self.open.take().is_some() {
            self.shell.overlays.closed(ACTION);
        }
    }

    fn fill(open: &mut Open, groups: &[Group], query: String) {
        let mut lines = Vec::new();
        let mut titles = Vec::new();
        let mut rows = Vec::new();
        let mut add = |lines: &mut Vec<Line>, texts: Vec<String>| {
            for chunk in texts.chunks(COLUMNS) {
                rows.push(lines.len());
                lines.push(Line::Emoji(chunk.to_vec()));
            }
        };
        let mut title = |lines: &mut Vec<Line>, icon, name: String| {
            titles.push(Title {
                line: lines.len(),
                icon,
                name: name.clone(),
            });
            lines.push(Line::Title(name));
        };
        if query.trim().is_empty() {
            let recent = meridian_emoji::recent();
            if !recent.is_empty() && !groups.is_empty() {
                title(&mut lines, "emoji-recent-symbolic", gettext("Recent"));
                add(&mut lines, recent);
            }
            for group in groups {
                title(&mut lines, group.icon, gettext(&group.name));
                add(
                    &mut lines,
                    group.emoji.iter().map(|emoji| emoji.text.clone()).collect(),
                );
            }
        } else {
            let found = meridian_emoji::find(groups, &query);
            add(
                &mut lines,
                found.iter().map(|emoji| emoji.text.clone()).collect(),
            );
        }
        open.chosen = rows.first().map(|&line| (line, 0));
        open.rows = rows;
        if query.trim().is_empty() {
            open.bar.clone_from(&titles);
        }
        open.titles = titles;
        open.lines = Rc::new(lines);
        open.query = query;
        open.top = 0;
        open.scroll = (ScrollTo::Top(0), open.scroll.1 + 1);
    }

    fn picked(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        meridian_emoji::keep_picked(&text);
        self.picked = Some(text);
        self.close();
    }
}

impl Open {
    fn row_length(&self, line: usize) -> usize {
        match self.lines.get(line) {
            Some(Line::Emoji(texts)) => texts.len(),
            Some(Line::Title(_)) | None => 0,
        }
    }

    fn move_by(&mut self, across: isize, down: isize) {
        let Some((line, column)) = self.chosen else {
            return;
        };
        let Some(row) = self.rows.iter().position(|&kept| kept == line) else {
            return;
        };
        let length = |row: usize| self.row_length(self.rows[row]);
        let (row, column) = if down == 0 {
            match column.checked_add_signed(across) {
                Some(column) if column < length(row) => (row, column),
                Some(_) if row + 1 < self.rows.len() => (row + 1, 0),
                None if row > 0 => (row - 1, length(row - 1) - 1),
                _ => (row, column),
            }
        } else {
            let row = row
                .saturating_add_signed(down)
                .min(self.rows.len().saturating_sub(1));
            (row, column.min(length(row) - 1))
        };
        let line = self.rows[row];
        self.chosen = Some((line, column));
        let titled = line > 0 && self.row_length(line - 1) == 0;
        self.scroll = (
            ScrollTo::Sight(line - usize::from(titled), line),
            self.scroll.1 + 1,
        );
    }

    fn chosen_text(&self) -> Option<String> {
        let (line, column) = self.chosen?;
        match self.lines.get(line)? {
            Line::Emoji(texts) => texts.get(column).cloned(),
            Line::Title(_) => None,
        }
    }

    fn group_in_sight(&self) -> Option<usize> {
        self.titles.iter().rposition(|title| title.line <= self.top)
    }
}

impl Component for Card {
    type Message = Message;

    fn choices(&self, session: Choices) -> Choices {
        session.for_shell()
    }

    fn update(&mut self, message: Message) {
        match message {
            Message::Read(groups) => {
                self.groups.get_or_insert(groups);
            }
            Message::Open(at) => {
                let sender = self.sender.clone();
                self.shell
                    .overlays
                    .opening(ACTION, move || sender.send(Message::Close));
                let groups = self.groups();
                let mut open = Open {
                    at,
                    query: String::new(),
                    lines: Rc::default(),
                    rows: Vec::new(),
                    titles: Vec::new(),
                    bar: Vec::new(),
                    chosen: None,
                    top: 0,
                    scroll: (ScrollTo::Top(0), 0),
                };
                Card::fill(&mut open, &groups, String::new());
                self.open = Some(open);
                self.opened += 1;
            }
            Message::Typed(query) => {
                let groups = self.groups();
                if let Some(open) = &mut self.open {
                    Card::fill(open, &groups, query);
                }
            }
            Message::Scrolled(offset) => {
                if let Some(open) = &mut self.open {
                    #[expect(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "a line of a list, never negative"
                    )]
                    let top = (offset / LINE).round().max(0.0) as usize;
                    open.top = top;
                }
            }
            Message::Move(across, down) => {
                if let Some(open) = &mut self.open {
                    open.move_by(across, down);
                }
            }
            Message::PickChosen => {
                if let Some(text) = self.open.as_ref().and_then(Open::chosen_text) {
                    self.picked(text);
                }
            }
            Message::Pick(text) => self.picked(text),
            Message::Group(line) => {
                let groups = self.groups();
                if let Some(open) = &mut self.open {
                    Card::fill(open, &groups, String::new());
                    open.scroll = (ScrollTo::Top(line), open.scroll.1 + 1);
                }
            }
            Message::Close => self.close(),
            Message::Gone => {
                if let Some(text) = self.picked.take() {
                    self.shell.wayland.type_text(&text);
                }
            }
        }
    }

    fn view(&self, _: &Context) -> Vec<Surface<Message>> {
        let Some(open) = &self.open else {
            return Vec::new();
        };
        let drawn = self
            .groups
            .as_ref()
            .is_some_and(|groups| !groups.is_empty());
        let mut content = Vec::new();
        if drawn {
            content.push(field(&open.query));
        }
        content.push(if open.lines.is_empty() {
            let none = if drawn {
                gettext("No emoji found")
            } else {
                gettext("No emoji to show")
            };
            label(none)
                .wrap()
                .centered()
                .opacity(NONE_OPACITY)
                .align(Align::Center, Align::Center)
                .min_size(0.0, LINES as f32 * LINE)
                .margin(Insets {
                    right: NONE_SIDES,
                    left: NONE_SIDES,
                    ..Insets::default()
                })
                .into()
        } else {
            list(open)
        });
        if drawn {
            content.push(bar(open));
        }
        let card = picker::card(WIDTH, column(content).into());
        vec![
            picker::surface("emoji-picker", self.opened, &open.at, card, Message::Close)
                .on_gone(Message::Gone),
        ]
    }
}

fn field(query: &str) -> View<Message> {
    let text = entry(query)
        .placeholder(gettext("Search Emoji"))
        .no_focus_ring()
        .autofocus()
        .on_input(|typed| Message::Typed(typed.clone()))
        .on_key(|keystroke| {
            if !keystroke.pressed {
                return None;
            }
            match keystroke.keysym {
                Keysym::Return | Keysym::KP_Enter => Some(Message::PickChosen),
                Keysym::Left => Some(Message::Move(-1, 0)),
                Keysym::Right => Some(Message::Move(1, 0)),
                Keysym::Up => Some(Message::Move(0, -1)),
                Keysym::Down => Some(Message::Move(0, 1)),
                _ => None,
            }
        })
        .expand_width()
        .align(Align::Fill, Align::Center);
    overlay![
        row![
            icon("system-search-symbolic", MAGNIFIER)
                .opacity(MAGNIFIER_OPACITY)
                .align(Align::Center, Align::Center),
            text,
        ]
        .spacing(FIELD_SPACING)
        .margin(Insets {
            right: FIELD_PADDING,
            left: FIELD_PADDING,
            ..Insets::default()
        })
    ]
    .min_size(0.0, FIELD_HEIGHT)
    .radius(FIELD_RADIUS)
    .held_control(true, false)
    .margin(Insets {
        right: FIELD_SIDES,
        bottom: FIELD_GAP,
        left: FIELD_SIDES,
        ..Insets::default()
    })
}

fn list(open: &Open) -> View<Message> {
    let (lines, chosen) = (Rc::clone(&open.lines), open.chosen);
    let grid = lazy_grid(
        1,
        lines.len(),
        (COLUMNS as f32 * LINE, LINE),
        move |at| -> View<Message> {
            match &lines[at] {
                Line::Title(name) => label(name.clone())
                    .font(TITLE_FONT)
                    .opacity(TITLE_OPACITY)
                    .align(Align::Start, Align::End)
                    .margin(Insets {
                        right: TITLE_SIDES,
                        bottom: TITLE_GAP,
                        left: TITLE_SIDES,
                        ..Insets::default()
                    })
                    .into(),
                Line::Emoji(texts) => row(texts.iter().enumerate().map(|(column, text)| {
                    let cell = overlay![
                        label(text.clone())
                            .font(EMOJI_FONT)
                            .align(Align::Center, Align::Center)
                    ]
                    .min_size(LINE, LINE)
                    .radius(CELL_RADIUS)
                    .focusable(false)
                    .on_press(Message::Pick(text.clone()));
                    if chosen == Some((at, column)) {
                        cell.chosen(true).inset()
                    } else {
                        cell.item_control(true)
                    }
                }))
                .into(),
            }
        },
    );
    let (scroll_to, generation) = open.scroll;
    let grid = match scroll_to {
        ScrollTo::Top(line) => grid.scroll_to(line, generation),
        ScrollTo::Sight(first, last) => grid.scroll_into_view(first, last, generation),
    };
    let shown = LINES as f32 * LINE;
    scroll(Axis::Down, grid)
        .max_content_size(shown)
        .min_size(0.0, shown)
        .on_scrolled(Message::Scrolled)
        .into()
}

fn bar(open: &Open) -> View<Message> {
    let in_sight = open.group_in_sight();
    row(open.bar.iter().enumerate().map(|(at, title)| {
        let button = overlay![icon(title.icon, GROUP_ICON).align(Align::Center, Align::Center)]
            .min_size(0.0, GROUP_HEIGHT)
            .radius(CELL_RADIUS)
            .focusable(false)
            .accessible_name(title.name.clone())
            .on_press(Message::Group(title.line));
        if in_sight == Some(at) {
            button.held_control(true, false)
        } else {
            button.flat_control().opacity(GROUP_OPACITY)
        }
    }))
    .homogeneous()
    .margin(Insets {
        top: BAR_GAP,
        ..Insets::default()
    })
    .into()
}
