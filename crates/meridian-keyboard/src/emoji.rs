//! The page of emoji: the emoji picked last, then all the others in their
//! groups, as the shell's picker has them, scrolled through; along the
//! bottom a key back to the letters, a button to each group and Backspace.

use std::rc::Rc;

use meridian_emoji::Group;
use meridian_i18n::gettext;
use meridian_toolkit::{
    Align, Axis, Insets, View, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial,
    column, grid, icon, label, lazy_grid, overlay, row, scroll,
};

use crate::keys::{Message, font};

/// Each emoji's cell at least, and how many fit across at least and most.
const CELL: f32 = 48.0;
const COLUMNS: (usize, usize) = (6, 32);

pub struct EmojiPage {
    groups: Option<Vec<Group>>,
    list: Rc<Vec<String>>,
    starts: Vec<(&'static str, String, usize)>,
    scrolled: (usize, u64),
}

impl EmojiPage {
    pub fn new() -> Self {
        Self {
            groups: None,
            list: Rc::default(),
            starts: Vec::new(),
            scrolled: (0, 0),
        }
    }

    /// Fills the page anew, with the emoji picked last first, at its top.
    pub fn show(&mut self) {
        let groups = self
            .groups
            .get_or_insert_with(|| meridian_emoji::read_drawn_in(&font(28.0)));
        let recent = meridian_emoji::recent();
        let mut starts = Vec::new();
        let mut list = Vec::new();
        if !recent.is_empty() {
            starts.push(("emoji-recent-symbolic", gettext("Recent"), 0));
            list.extend(recent);
        }
        for group in groups.iter() {
            starts.push((group.icon, gettext(&group.name), list.len()));
            list.extend(group.emoji.iter().map(|emoji| emoji.text.clone()));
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
