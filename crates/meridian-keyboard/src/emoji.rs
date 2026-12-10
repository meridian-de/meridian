//! The page of emoji: the emoji picked last, then all the others in their
//! groups, as the shell's picker has them, scrolled through; along the
//! bottom a key back to the letters, a button to each group and Backspace.

use std::rc::Rc;

use meridian_locale::tr;
use meridian_toolkit::{
    Align, Axis, Insets, Sender, View, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, column,
    grid, icon, label, lazy_grid, overlay, row, scroll, surface::WidgetMaterial,
};

use crate::keys::{Message, font};

/// Each emoji's cell at least, and how many fit across at least and most.
const CELL: f32 = 48.0;
const COLUMNS: (usize, usize) = (6, 32);

#[derive(Debug, Clone)]
pub struct EmojiGroup {
    icon: &'static str,
    name: String,
    texts: Vec<String>,
}

pub struct EmojiPage {
    groups: Option<Rc<Vec<EmojiGroup>>>,
    recent: Vec<String>,
    loading: bool,
    sender: Sender<Message>,
    list: Rc<Vec<String>>,
    starts: Vec<(&'static str, String, usize)>,
    scrolled: (usize, u64),
}

impl EmojiPage {
    pub fn new(sender: Sender<Message>) -> Self {
        Self {
            groups: None,
            recent: Vec::new(),
            loading: false,
            sender,
            list: Rc::default(),
            starts: Vec::new(),
            scrolled: (0, 0),
        }
    }

    pub fn preload(&mut self, include_recent: bool) {
        if self.groups.is_some() || self.loading {
            return;
        }
        self.loading = true;
        let sender = self.sender.clone();
        let emoji_font = font(28.0);
        meridian_loop::spawn(async move {
            let loaded = meridian_loop::off_thread(move || {
                let groups = meridian_emoji::read_drawn_in(&emoji_font)
                    .into_iter()
                    .map(|group| EmojiGroup {
                        icon: group.icon,
                        name: group.name,
                        texts: group.emoji.into_iter().map(|emoji| emoji.text).collect(),
                    })
                    .collect();
                let recent = if include_recent {
                    meridian_emoji::recent()
                } else {
                    Vec::new()
                };
                (groups, recent)
            })
            .await;
            match loaded {
                Ok((groups, recent)) => sender.send(Message::EmojiLoaded(Rc::new(groups), recent)),
                Err(_) => sender.send(Message::EmojiLoaded(Rc::default(), Vec::new())),
            }
        });
    }

    /// Fills the page anew, with the emoji picked last first, at its top.
    pub fn show(&mut self, include_recent: bool) {
        if self.groups.is_none() {
            self.preload(include_recent);
            return;
        }
        self.fill();
        if include_recent {
            let sender = self.sender.clone();
            meridian_loop::spawn(async move {
                if let Ok(recent) = meridian_loop::off_thread(meridian_emoji::recent).await {
                    sender.send(Message::EmojiRecent(recent));
                }
            });
        }
    }

    pub fn set_loaded(&mut self, groups: Rc<Vec<EmojiGroup>>, recent: Vec<String>) {
        self.loading = false;
        self.groups = Some(groups);
        self.recent = recent;
        self.fill();
    }

    pub fn set_recent(&mut self, recent: Vec<String>) {
        self.recent = recent;
        if self.groups.is_some() {
            self.fill();
        }
    }

    fn fill(&mut self) {
        let Some(groups) = &self.groups else {
            return;
        };
        let mut starts = Vec::new();
        let mut list = Vec::new();
        if !self.recent.is_empty() {
            starts.push(("emoji-recent-symbolic", tr!("recent"), 0));
            list.extend(self.recent.iter().cloned());
        }
        for group in groups.iter() {
            starts.push((group.icon, tr!(&group.name), list.len()));
            list.extend(group.texts.iter().cloned());
        }
        self.list = Rc::new(list);
        self.starts = starts;
        self.scroll_to(0);
    }

    /// Scrolls to the emoji at `index`.
    pub fn scroll_to(&mut self, index: usize) {
        self.scrolled = (index, self.scrolled.1 + 1);
    }

    /// The page, `row` the height of a row of keys, `first` and `last` at
    /// the ends of its bottom row.
    pub fn view(
        &self,
        row_height: f32,
        first: View<Message>,
        last: View<Message>,
    ) -> View<Message> {
        let emoji = Rc::clone(&self.list);
        let cells = lazy_grid(COLUMNS.0, self.list.len(), (CELL, CELL), move |index| {
            label(emoji[index].clone())
                .font(font(28.0))
                .align(Align::Center, Align::Center)
                .on_press(Message::Emoji(emoji[index].clone()))
        })
        .fit_columns(COLUMNS.0, COLUMNS.1)
        .scroll_to(self.scrolled.0, self.scrolled.1);
        let groups = row(self.starts.iter().map(|&(name, ref title, start)| {
            overlay![icon(name, 16.0).align(Align::Center, Align::Center)]
                .accessible_name(title.clone())
                .margin(Insets::all(crate::keys::KEY_MARGIN))
                .radius(crate::keys::KEY_RADIUS)
                .control(true)
                .on_press(Message::EmojiGroup(start))
        }))
        .homogeneous();
        // Its ends as wide as the keys they are, of the 40 the letters are
        // laid out in; the groups scroll where the keys are too narrow for
        // them, never widening the keys.
        let bar = grid([
            first.cell(0, 0, 6, 1),
            scroll(Axis::Across, groups).cell(6, 0, 28, 1).into(),
            last.cell(34, 0, 6, 1),
        ])
        .grid_homogeneous(true, true)
        .min_size(0.0, row_height);
        column![scroll(Axis::Down, cells).expand(), bar].into()
    }
}
