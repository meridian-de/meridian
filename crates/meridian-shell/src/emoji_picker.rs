//! The emoji picker: a card at the pointer with a field to find emoji by
//! name, the emoji picked last and all the others in the groups of the
//! Unicode emoji list, and a row of the groups to go to. Enter or
//! a click picks one, the arrows move among them; the emoji picked is typed
//! into the window in use once the card is gone. The list is read once,
//! while nothing else is going on, and has widgets for a couple of hundred
//! lines around those in sight rather than for all of them.

mod emoji;

use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
    time::Duration,
};

use adw::prelude::*;
use gtk::gdk;
use gtk4_layer_shell::LayerShell;

use crate::{
    Shell,
    motion::{self, Unfold},
    overlays, picker, session,
};
use emoji::Group;
use meridian_glass::{Corners, Glass, Tier};
use meridian_i18n::gettext;

const ACTION: &str = "emoji-picker";
const STYLE: &str = include_str!("emoji_picker/emoji_picker.css");
const COLUMNS: u8 = 9;
const LINE: i32 = 40;
const LINES: i32 = 8;
/// Of the card: its lines, and its padding and border as picker.css has
/// them.
const WIDTH: i32 = COLUMNS as i32 * LINE + 26;
/// How long after it starts the emoji are measured ahead: clear of what the
/// session does as it starts.
const LAID_OUT_AFTER: Duration = Duration::from_secs(3);
/// How big an emoji is, as `emoji_picker.css` has it.
const EMOJI_SIZE: i32 = 24;
const RECENT: usize = 2 * COLUMNS as usize;
const FIELD_RADIUS: i32 = 14;
const CELL_RADIUS: i32 = 10;

#[derive(Clone)]
enum Line {
    Title(String),
    Emoji(Vec<String>),
}

pub struct EmojiPicker {
    shell: Rc<Shell>,
    settings: Option<gio::Settings>,
    window: gtk::Window,
    card: gtk::Box,
    field: gtk::Text,
    search: gtk::Box,
    scrolled: gtk::ScrolledWindow,
    lines: gio::ListStore,
    rows: RefCell<Vec<u32>>,
    titles: RefCell<Vec<(u32, &'static str, String)>>,
    bar: gtk::Box,
    none: gtk::Label,
    unfold: Unfold,
    closing: Rc<Cell<bool>>,
    groups: OnceCell<Vec<Group>>,
    chosen: Cell<Option<(u32, usize)>>,
    going_to: Cell<Option<f64>>,
}

impl EmojiPicker {
    pub fn new(shell: &Rc<Shell>, application: &adw::Application) -> Rc<Self> {
        motion::add_timed_style(STYLE);
        let window = picker::layer(application, &gettext("Emoji"), "emoji-picker");
        let field = gtk::Text::builder()
            .placeholder_text(gettext("Search Emoji"))
            .hexpand(true)
            .build();
        let search = gtk::Box::builder()
            .spacing(10)
            .css_classes(["emoji-field"])
            .build();
        search.append(&gtk::Image::from_icon_name("system-search-symbolic"));
        search.append(&field);
        let lines = gio::ListStore::new::<glib::BoxedAnyObject>();
        let list = gtk::ListView::builder()
            .model(&gtk::NoSelection::new(Some(lines.clone())))
            .focusable(false)
            .css_classes(["emoji-lines"])
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(LINES * LINE)
            .max_content_height(LINES * LINE)
            .focusable(false)
            .child(&list)
            .build();
        let none = gtk::Label::builder()
            .wrap(true)
            .width_chars(24)
            .max_width_chars(32)
            .justify(gtk::Justification::Center)
            .height_request(LINES * LINE)
            .css_classes(["emoji-none"])
            .visible(false)
            .build();
        let bar = gtk::Box::builder()
            .homogeneous(true)
            .css_classes(["emoji-bar"])
            .build();
        let inside = gtk::Box::new(gtk::Orientation::Vertical, 0);
        inside.append(&search);
        inside.append(&scrolled);
        inside.append(&none);
        inside.append(&bar);
        let card = gtk::Box::builder()
            .css_classes(["picker-card", "emoji-card"])
            .width_request(WIDTH)
            .build();
        card.append(&inside);
        window.set_child(Some(&card));
        let unfold = Unfold::new(&card, &inside);
        unfold.set(false);
        shell.glass.make(&card, Corners::Radius(24), Tier::Card);
        shell
            .glass
            .make(&search, Corners::Radius(FIELD_RADIUS), Tier::Inset);

        let picker = Rc::new(Self {
            shell: Rc::clone(shell),
            settings: motion::settings_if_installed("org.meridian.behaviour"),
            window,
            card,
            field,
            search,
            scrolled,
            lines,
            rows: RefCell::default(),
            titles: RefCell::default(),
            bar,
            none,
            unfold,
            closing: Rc::default(),
            groups: OnceCell::new(),
            chosen: Cell::new(None),
            going_to: Cell::new(None),
        });
        list.set_factory(Some(&picker.factory()));
        picker.connect();
        let action = gio::SimpleAction::new(ACTION, None);
        let weak = Rc::downgrade(&picker);
        action.connect_activate(move |_, _| {
            if let Some(picker) = weak.upgrade() {
                picker.toggle();
            }
        });
        application.add_action(&action);
        // Read and measured ahead, for the first opening to be as quick as
        // the rest.
        let weak = Rc::downgrade(&picker);
        glib::timeout_add_local_once(LAID_OUT_AFTER, move || {
            if let Some(picker) = weak.upgrade() {
                picker.warm_up();
            }
        });
        picker
    }

    fn factory(self: &Rc<Self>) -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        let weak = Rc::downgrade(self);
        factory.connect_setup(move |_, item| {
            let Some(item) = item.downcast_ref::<gtk::ListItem>() else {
                return;
            };
            item.set_activatable(false);
            item.set_focusable(false);
            let line = gtk::Box::builder().height_request(LINE).build();
            line.append(
                &gtk::Label::builder()
                    .xalign(0.0)
                    .valign(gtk::Align::End)
                    .hexpand(true)
                    .css_classes(["emoji-title"])
                    .build(),
            );
            for _ in 0..COLUMNS {
                let cell = gtk::Label::builder()
                    .width_request(LINE)
                    .height_request(LINE)
                    .css_classes(["emoji-cell"])
                    .build();
                Glass::shared().make_while(&cell, Corners::Radius(CELL_RADIUS), |cell| {
                    cell.has_css_class("chosen") || meridian_glass::lit(cell)
                });
                let click = gtk::GestureClick::new();
                let weak = weak.clone();
                click.connect_released(move |click, _, _, _| {
                    if let (Some(picker), Some(cell)) =
                        (weak.upgrade(), click.widget().and_downcast::<gtk::Label>())
                    {
                        picker.pick(&cell.label());
                    }
                });
                cell.add_controller(click);
                line.append(&cell);
            }
            item.set_child(Some(&line));
        });
        let weak = Rc::downgrade(self);
        factory.connect_bind(move |_, item| {
            if let (Some(picker), Some(item)) =
                (weak.upgrade(), item.downcast_ref::<gtk::ListItem>())
            {
                picker.bind(item);
            }
        });
        factory
    }

    fn bind(&self, item: &gtk::ListItem) {
        let (Some(line), Some(boxed)) = (
            item.child(),
            item.item().and_downcast::<glib::BoxedAnyObject>(),
        ) else {
            return;
        };
        let position = item.position();
        let chosen = self
            .chosen
            .get()
            .filter(|(at, _)| *at == position)
            .map(|(_, column)| column);
        let shown = boxed.borrow::<Line>();
        let mut child = line.first_child();
        let title = child.clone().and_downcast::<gtk::Label>();
        if let Some(title) = &title {
            title.set_visible(matches!(*shown, Line::Title(_)));
            if let Line::Title(name) = &*shown {
                title.set_label(name);
            }
        }
        child = child.and_then(|title| title.next_sibling());
        let mut column = 0;
        while let Some(cell) = child.and_downcast::<gtk::Label>() {
            let text = match &*shown {
                Line::Emoji(texts) => texts.get(column).map(String::as_str),
                Line::Title(_) => None,
            };
            cell.set_visible(text.is_some());
            cell.set_label(text.unwrap_or_default());
            if chosen == Some(column) {
                cell.add_css_class("chosen");
            } else {
                cell.remove_css_class("chosen");
            }
            column += 1;
            child = cell.next_sibling();
        }
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.field.connect_changed(move |_| {
            if let Some(picker) = weak.upgrade() {
                picker.fill();
            }
        });
        let scroll = self.scrolled.vadjustment();
        let weak = Rc::downgrade(self);
        scroll.connect_value_changed(move |_| {
            if let Some(picker) = weak.upgrade() {
                picker.mark_group_in_sight();
            }
        });
        let weak = Rc::downgrade(self);
        scroll.connect_changed(move |_| {
            if let Some(picker) = weak.upgrade()
                && let Some(top) = picker.going_to.take()
            {
                picker.scroll_to(top);
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(picker) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            match key {
                gdk::Key::Escape => picker.close(),
                gdk::Key::Return | gdk::Key::KP_Enter => picker.pick_chosen(),
                gdk::Key::Left => picker.move_by(-1, 0),
                gdk::Key::Right => picker.move_by(1, 0),
                gdk::Key::Up => picker.move_by(0, -1),
                gdk::Key::Down => picker.move_by(0, 1),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.window.add_controller(keys);
        let weak = Rc::downgrade(self);
        picker::close_outside(&self.window, &self.card, move || {
            if let Some(picker) = weak.upgrade() {
                picker.close();
            }
        });
    }

    fn groups(&self) -> &[Group] {
        self.groups.get_or_init(|| {
            let context = self.window.pango_context();
            let fontset = context
                .font_description()
                .and_then(|font| context.load_fontset(&font, &gtk::pango::Language::default()));
            emoji::read(|point| {
                fontset
                    .as_ref()
                    .is_none_or(|fontset| fontset.font(u32::from(point)).has_char(point))
            })
        })
    }

    fn warm_up(self: &Rc<Self>) {
        let context = self.window.pango_context();
        let mut font = context.font_description().unwrap_or_default();
        font.set_absolute_size(f64::from(EMOJI_SIZE * gtk::pango::SCALE));
        let layout = gtk::pango::Layout::new(&context);
        layout.set_font_description(Some(&font));
        let mut left: Vec<String> = self
            .groups()
            .iter()
            .flat_map(|group| group.emoji.iter().map(|emoji| emoji.text.clone()))
            .collect();
        glib::idle_add_local(move || {
            let Some(emoji) = left.pop() else {
                return glib::ControlFlow::Break;
            };
            layout.set_text(&emoji);
            layout.pixel_size();
            glib::ControlFlow::Continue
        });
    }

    fn recent(&self) -> Vec<String> {
        self.settings
            .as_ref()
            .filter(|settings| motion::has_key(settings, "emoji-recent"))
            .map_or_else(Vec::new, |settings| {
                settings
                    .strv("emoji-recent")
                    .iter()
                    .map(ToString::to_string)
                    .collect()
            })
    }

    fn fill(self: &Rc<Self>) {
        let query = self.field.text();
        let groups = self.groups();
        let mut lines: Vec<Line> = Vec::new();
        let mut titles = Vec::new();
        let mut rows = Vec::new();
        let mut add = |lines: &mut Vec<Line>, texts: Vec<String>| {
            for chunk in texts.chunks(usize::from(COLUMNS)) {
                rows.push(lines.len() as u32);
                lines.push(Line::Emoji(chunk.to_vec()));
            }
        };
        if query.trim().is_empty() {
            let recent = self.recent();
            if !recent.is_empty() && !groups.is_empty() {
                titles.push((
                    lines.len() as u32,
                    "emoji-recent-symbolic",
                    gettext("Recent"),
                ));
                lines.push(Line::Title(gettext("Recent")));
                add(&mut lines, recent);
            }
            for group in groups {
                let name = gettext(&group.name);
                titles.push((lines.len() as u32, group.icon, name.clone()));
                lines.push(Line::Title(name));
                add(
                    &mut lines,
                    group.emoji.iter().map(|emoji| emoji.text.clone()).collect(),
                );
            }
        } else {
            let found = emoji::find(groups, &query);
            add(
                &mut lines,
                found.iter().map(|emoji| emoji.text.clone()).collect(),
            );
        }
        self.chosen.set(rows.first().map(|&line| (line, 0)));
        self.rows.replace(rows);
        if query.trim().is_empty() {
            self.show_bar(&titles);
        }
        self.titles.replace(titles);
        self.search.set_visible(!groups.is_empty());
        self.bar.set_visible(!groups.is_empty());
        self.none.set_label(&if groups.is_empty() {
            gettext("No emoji to show")
        } else {
            gettext("No emoji found")
        });
        self.none.set_visible(lines.is_empty());
        self.scrolled.set_visible(!lines.is_empty());
        let boxed: Vec<glib::BoxedAnyObject> =
            lines.into_iter().map(glib::BoxedAnyObject::new).collect();
        self.lines.splice(0, self.lines.n_items(), &boxed);
        self.going_to.set(None);
        self.scrolled.vadjustment().set_value(0.0);
        self.mark_group_in_sight();
    }

    fn show_bar(self: &Rc<Self>, titles: &[(u32, &'static str, String)]) {
        while let Some(child) = self.bar.first_child() {
            self.bar.remove(&child);
        }
        for (line, icon, name) in titles {
            let button = gtk::Button::builder()
                .icon_name(*icon)
                .tooltip_text(name.as_str())
                .focusable(false)
                .css_classes(["flat", "emoji-group"])
                .build();
            self.shell
                .glass
                .make_while(&button, Corners::Radius(CELL_RADIUS), |button| {
                    button.has_css_class("in-sight")
                });
            let (weak, line) = (Rc::downgrade(self), *line);
            button.connect_clicked(move |_| {
                if let Some(picker) = weak.upgrade() {
                    picker.field.set_text("");
                    picker.scroll_to(top_of(line));
                }
            });
            self.bar.append(&button);
        }
    }

    fn scroll_to(&self, top: f64) {
        let scroll = self.scrolled.vadjustment();
        scroll.set_value(top);
        if scroll.value() < top {
            self.going_to.set(Some(top));
        }
    }

    fn mark_group_in_sight(&self) {
        let top = (self.scrolled.vadjustment().value() / f64::from(LINE)).round() as u32;
        let titles = self.titles.borrow();
        let in_sight = titles.iter().rposition(|(line, _, _)| *line <= top);
        let mut button = self.bar.first_child();
        let mut at = 0;
        while let Some(shown) = button {
            if Some(at) == in_sight {
                shown.add_css_class("in-sight");
            } else {
                shown.remove_css_class("in-sight");
            }
            at += 1;
            button = shown.next_sibling();
        }
    }

    fn move_by(&self, across: isize, down: isize) {
        let Some((line, column)) = self.chosen.get() else {
            return;
        };
        let rows = self.rows.borrow();
        let Some(row) = rows.iter().position(|&kept| kept == line) else {
            return;
        };
        let length = |row: usize| self.row_length(rows[row]);
        let (row, column) = if down == 0 {
            match column.checked_add_signed(across) {
                Some(column) if column < length(row) => (row, column),
                Some(_) if row + 1 < rows.len() => (row + 1, 0),
                None if row > 0 => (row - 1, length(row - 1) - 1),
                _ => (row, column),
            }
        } else {
            let row = row
                .saturating_add_signed(down)
                .min(rows.len().saturating_sub(1));
            (row, column.min(length(row) - 1))
        };
        let line = rows[row];
        drop(rows);
        let before = self.chosen.replace(Some((line, column)));
        for changed in [before.map(|(line, _)| line), Some(line)]
            .into_iter()
            .flatten()
        {
            self.bind_again(changed);
        }
        self.bring_into_sight(line);
    }

    fn bind_again(&self, line: u32) {
        let shown = self
            .lines
            .item(line)
            .and_downcast::<glib::BoxedAnyObject>()
            .map(|boxed| boxed.borrow::<Line>().clone());
        if let Some(shown) = shown {
            self.lines
                .splice(line, 1, &[glib::BoxedAnyObject::new(shown)]);
        }
    }

    fn row_length(&self, line: u32) -> usize {
        self.lines
            .item(line)
            .and_downcast::<glib::BoxedAnyObject>()
            .map_or(0, |boxed| match &*boxed.borrow::<Line>() {
                Line::Emoji(texts) => texts.len(),
                Line::Title(_) => 0,
            })
    }

    fn bring_into_sight(&self, line: u32) {
        let scroll = self.scrolled.vadjustment();
        let titled = line > 0 && self.row_length(line - 1) == 0;
        let top = top_of(line - u32::from(titled));
        let bottom = top_of(line + 1);
        if top < scroll.value() {
            scroll.set_value(top);
        } else if bottom > scroll.value() + scroll.page_size() {
            scroll.set_value(bottom - scroll.page_size());
        }
    }

    fn pick_chosen(&self) {
        let Some((line, column)) = self.chosen.get() else {
            return;
        };
        let text = self
            .lines
            .item(line)
            .and_downcast::<glib::BoxedAnyObject>()
            .and_then(|boxed| match &*boxed.borrow::<Line>() {
                Line::Emoji(texts) => texts.get(column).cloned(),
                Line::Title(_) => None,
            });
        if let Some(text) = text {
            self.pick(&text);
        }
    }

    fn pick(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(settings) = self
            .settings
            .as_ref()
            .filter(|settings| motion::has_key(settings, "emoji-recent"))
        {
            let mut recent = self.recent();
            recent.retain(|kept| kept != text);
            recent.insert(0, text.to_owned());
            recent.truncate(RECENT);
            let recent: Vec<&str> = recent.iter().map(String::as_str).collect();
            if let Err(error) = settings.set_strv("emoji-recent", recent) {
                tracing::warn!("cannot keep {text} as picked: {error}");
            }
        }
        let (wayland, text) = (Rc::clone(&self.shell.wayland), text.to_owned());
        self.close_and(move || {
            wayland.type_text(&text);
        });
    }

    fn shown(&self) -> bool {
        self.window.is_visible() && !self.closing.get()
    }

    fn toggle(self: &Rc<Self>) {
        if self.shown() {
            self.close();
            return;
        }
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let (connector, at) = session::pointer_place()
                .await
                .map_or((None, None), |(connector, at)| (Some(connector), at));
            if let Some(picker) = weak.upgrade() {
                picker.open(connector.as_deref(), at);
            }
        });
    }

    fn open(self: &Rc<Self>, connector: Option<&str>, at: Option<(i32, i32)>) {
        self.unfold.stop();
        self.closing.set(false);
        let weak = Rc::downgrade(self);
        self.shell.overlays.opening(ACTION, move || {
            if let Some(picker) = weak.upgrade() {
                picker.close();
            }
        });
        let monitor = picker::monitor_named(connector);
        self.window.set_monitor(monitor.as_ref());
        if self.field.text().is_empty() {
            self.fill();
        } else {
            self.field.set_text("");
        }
        picker::put_corner_at(&self.card, monitor.as_ref(), at);
        self.window.present();
        overlays::hold(&self.window);
        self.field.grab_focus();
        self.unfold.set(true);
    }

    fn close(&self) {
        self.close_and(|| {});
    }

    fn close_and(&self, then: impl FnOnce() + 'static) {
        if !self.shown() {
            return;
        }
        self.shell.overlays.closed(ACTION);
        overlays::let_through(&self.window);
        self.closing.set(true);
        let (window, closing) = (self.window.clone(), Rc::clone(&self.closing));
        self.unfold.to(false, move || {
            closing.set(false);
            window.set_visible(false);
            then();
        });
    }
}

fn top_of(line: u32) -> f64 {
    f64::from(line) * f64::from(LINE)
}
