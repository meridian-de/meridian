//! The page of emoji: the emoji picked last, then all the others in their
//! groups, as the shell's picker has them, scrolled through; along the
//! bottom a key back to the letters, a button to each group and Backspace.

use std::{cell::RefCell, rc::Rc};

use adw::prelude::*;
use meridian_emoji::Group;

pub struct EmojiPage {
    pub widget: gtk::Box,
    bar: gtk::Grid,
    view: gtk::GridView,
    list: gtk::StringList,
    groups_bar: gtk::Box,
    groups: RefCell<Option<Vec<Group>>>,
}

impl EmojiPage {
    /// The page, `first` and `last` at the ends of its bottom row, typing
    /// the emoji tapped through `picked`.
    pub fn new(
        first: &gtk::Widget,
        last: &gtk::Widget,
        picked: impl Fn(&str) + 'static,
    ) -> Rc<Self> {
        let emoji = gtk::StringList::new(&[]);
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
                item.set_child(Some(&gtk::Label::builder().css_classes(["emoji"]).build()));
            }
        });
        factory.connect_bind(|_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            if let (Some(label), Some(emoji)) = (
                item.child().and_downcast::<gtk::Label>(),
                item.item().and_downcast::<gtk::StringObject>(),
            ) {
                label.set_label(&emoji.string());
            }
        });
        let view = gtk::GridView::builder()
            .model(&gtk::NoSelection::new(Some(emoji.clone())))
            .factory(&factory)
            .single_click_activate(true)
            .min_columns(6)
            .max_columns(32)
            .focusable(false)
            .build();
        view.connect_activate(move |view, position| {
            let emoji = view
                .model()
                .and_then(|model| model.item(position))
                .and_downcast::<gtk::StringObject>();
            if let Some(emoji) = emoji {
                picked(&emoji.string());
            }
        });
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&view)
            .build();
        let groups_bar = gtk::Box::builder().homogeneous(true).hexpand(true).build();
        // Its ends as wide as the keys they are.
        let bar = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_homogeneous(true)
            .build();
        bar.attach(first, 0, 0, 3, 1);
        bar.attach(&groups_bar, 3, 0, 20, 1);
        bar.attach(last, 23, 0, 3, 1);
        let widget = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .css_classes(["emoji-page"])
            .build();
        widget.append(&scrolled);
        widget.append(&bar);
        Rc::new(Self {
            widget,
            bar,
            view,
            list: emoji,
            groups_bar,
            groups: RefCell::default(),
        })
    }

    /// Has the row along the bottom as tall as a row of keys, `row`.
    pub fn fit(&self, row: i32) {
        self.bar.set_height_request(row);
    }

    /// Fills the page anew, with the emoji picked last first, at its top.
    pub fn show(&self) {
        let mut groups = self.groups.borrow_mut();
        let groups = groups.get_or_insert_with(|| meridian_emoji::read_drawn(&self.widget));
        let recent = meridian_emoji::recent();
        let mut starts: Vec<(&str, u32)> = Vec::new();
        let mut texts: Vec<&str> = Vec::new();
        if !recent.is_empty() {
            starts.push(("emoji-recent-symbolic", 0));
            texts.extend(recent.iter().map(String::as_str));
        }
        for group in groups.iter() {
            starts.push((group.icon, texts.len() as u32));
            texts.extend(group.emoji.iter().map(|emoji| emoji.text.as_str()));
        }
        self.list.splice(0, self.list.n_items(), &texts);
        while let Some(child) = self.groups_bar.first_child() {
            self.groups_bar.remove(&child);
        }
        for (icon, start) in starts {
            let button = gtk::Button::builder()
                .icon_name(icon)
                .css_classes(["key", "function"])
                .focusable(false)
                .build();
            let view = self.view.downgrade();
            button.connect_clicked(move |_| {
                if let Some(view) = view.upgrade() {
                    view.scroll_to(start, gtk::ListScrollFlags::NONE, None);
                }
            });
            self.groups_bar.append(&button);
        }
        if self.list.n_items() > 0 {
            self.view.scroll_to(0, gtk::ListScrollFlags::NONE, None);
        }
    }
}
