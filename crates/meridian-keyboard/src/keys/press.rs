//! Presses on the keys, read on the grid for fingers and the pointer alike:
//! the key a finger came down on types as it lifts, though it drifted
//! meanwhile, and another finger coming down types it at once, as thumbs
//! roll from key to key. Moved off a letter, a finger glides a word
//! instead; slid along the space bar it moves the cursor, and slid left
//! from Backspace it deletes a word for each key it goes. Held on a letter,
//! it offers the letter's accents, and slid onto one and lifted types it;
//! lifted where it was, the accents stay to be tapped, but for a letter's
//! digit, which is offered first and typed. Held on shift or a modifier, it
//! holds that for the keys other fingers type.

use std::time::Duration;

use meridian_toolkit::{
    Align, Finger, Phase, Placed as PopoverPlaced, Side, Sides, Timer, Touch, View, label, row,
    style::{Style, Tier},
};
use meridian_typing::{Key as Pressed, Modifiers, Named};

use super::{Keys, Message, holds, look};
use crate::layout::{Action, Key};

const LONG_PRESS: Duration = Duration::from_millis(400);
const CURSOR_STEP: f32 = 16.0;
const NEAR: f32 = 8.0;
const ACCENT: (f32, f32) = (44.0, 52.0);
const ACCENT_MARGIN: f32 = 3.0;
const CARD_PADDING: f32 = 4.0;

/// A finger, or the pointer's button, down on the keys.
pub struct Press {
    /// Numbered so that a long press told late finds it, or none.
    id: u64,
    finger: Finger,
    pub(super) key: Option<usize>,
    from: (f32, f32),
    moved: i32,
    pub(super) done: bool,
    pub(super) pressed: bool,
    pub(super) held: Option<Timer>,
    pub(super) gliding: bool,
    pub(super) path: Vec<(f32, f32)>,
    offering: bool,
}

/// The accents a letter held offers, over it.
pub struct Offered {
    pub(super) key: usize,
    choices: Vec<String>,
    picked: Option<usize>,
    first: Option<usize>,
    pub(super) placed: Option<PopoverPlaced>,
}

impl Keys {
    pub(super) fn finger(&mut self, touch: Touch) {
        self.grid.size = (touch.width, touch.height);
        let at = (touch.x, touch.y);
        match touch.phase {
            Phase::Down => self.begin(touch.finger, at),
            Phase::Moved => self.moved(touch.finger, at),
            Phase::Up => self.end(touch.finger, false),
            Phase::Cancelled => self.end(touch.finger, true),
        }
    }

    fn begin(&mut self, finger: Finger, at: (f32, f32)) {
        // A finger down beside the accents only puts them away.
        if self.put_accents_away() {
            return;
        }
        // A glide on its way ends as another finger comes down.
        let glides: Vec<Press> = self.presses.extract_if(.., |press| press.gliding).collect();
        for glide in &glides {
            self.end_glide(glide);
        }
        // The keys under the other fingers type now, before this one's,
        // but for shift and the modifiers, which go on holding.
        let mut rolled = Vec::new();
        for press in &mut self.presses {
            if press.done || self.grid.holds(press.key) {
                continue;
            }
            press.done = true;
            press.held = None;
            if let Some(key) = press.key {
                rolled.push((key, press.moved));
            }
        }
        for (key, moved) in rolled {
            self.let_go_of_key(key);
            self.type_key(key, moved);
        }
        let key = self.key_at(at);
        let id = self.pressed;
        self.pressed += 1;
        let mut press = Press {
            id,
            finger,
            key,
            from: at,
            moved: 0,
            done: false,
            pressed: key.is_some(),
            held: None,
            gliding: false,
            path: vec![at],
            offering: false,
        };
        if let Some(index) = key {
            let placed = &self.grid.keys[index].key;
            let offers = !placed.offers().is_empty();
            match placed.action {
                Action::Backspace => {
                    press.done = true;
                    self.start_deleting();
                }
                Action::Text { .. } => {
                    self.previewed = Some(index);
                    if offers {
                        press.held = Some(self.sender.after(LONG_PRESS, Message::Held(id)));
                    }
                }
                _ => {
                    if offers {
                        press.held = Some(self.sender.after(LONG_PRESS, Message::Held(id)));
                    }
                }
            }
        }
        self.presses.push(press);
    }

    fn moved(&mut self, finger: Finger, at: (f32, f32)) {
        // A glide or a slide is one finger's.
        let [press] = self.presses.as_mut_slice() else {
            return;
        };
        if press.finger != finger {
            return;
        }
        if press.offering {
            let from = press.from;
            self.slide_over_accents(from, at);
            return;
        }
        if press.gliding {
            press.path.push(at);
            return;
        }
        let Some(key) = press.key else {
            return;
        };
        let (dx, dy) = (at.0 - press.from.0, at.1 - press.from.1);
        if dx.hypot(dy) > NEAR {
            press.held = None;
        }
        let done = press.done;
        match self.grid.keys[key].key.action.clone() {
            Action::Space if !done => self.slide_cursor(dx),
            Action::Backspace => self.delete_words(key, -dx),
            Action::Text { .. } if !done && self.glides_from(key, dx.hypot(dy)) => {
                self.begin_glide(at);
            }
            _ => {}
        }
    }

    fn slide_cursor(&mut self, dx: f32) {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a finger moves the cursor a few hundred characters at most"
        )]
        let steps = (dx / CURSOR_STEP).trunc() as i32;
        let Some(press) = self.presses.first_mut() else {
            return;
        };
        if press.moved == steps {
            return;
        }
        while press.moved != steps {
            let (named, step) = if press.moved < steps {
                (Named::Right, 1)
            } else {
                (Named::Left, -1)
            };
            self.seat.press(Pressed::Named(named), Modifiers::NONE);
            press.moved += step;
        }
        self.typed_other();
    }

    fn delete_words(&mut self, key: usize, left: f32) {
        let Some(width) = self.key_width(key) else {
            return;
        };
        #[expect(
            clippy::cast_possible_truncation,
            reason = "a finger goes a few dozen keys at most"
        )]
        let words = (left / width + 0.5).floor() as i32;
        let Some(press) = self.presses.first_mut() else {
            return;
        };
        if words <= press.moved {
            return;
        }
        self.repeating = None;
        while press.moved < words {
            self.seat
                .press(Pressed::Named(Named::BackSpace), Modifiers::CONTROL);
            press.moved += 1;
        }
        self.typed_other();
    }

    fn end(&mut self, finger: Finger, cancelled: bool) {
        let Some(at) = self.presses.iter().position(|press| press.finger == finger) else {
            return;
        };
        let press = self.presses.remove(at);
        if press.gliding {
            if !cancelled {
                self.end_glide(&press);
            }
            return;
        }
        if press.offering {
            if cancelled {
                self.put_accents_away();
            } else {
                self.type_picked_accent();
            }
            return;
        }
        let Some(key) = press.key else {
            return;
        };
        self.let_go_of_key(key);
        if self.grid.keys[key].key.action == Action::Backspace {
            self.repeating = None;
        }
        if !cancelled && !press.done {
            self.type_key(key, press.moved);
        }
    }

    pub(super) fn held_down(&self) -> Vec<Action> {
        self.presses
            .iter()
            .filter_map(|press| self.grid.keys.get(press.key?))
            .map(|placed| placed.key.action.clone())
            .filter(holds)
            .collect()
    }

    pub(super) fn use_held_down(&mut self) {
        for press in &mut self.presses {
            if self.grid.holds(press.key) {
                press.done = true;
            }
        }
    }

    pub(super) fn type_key(&mut self, key: usize, moved: i32) {
        let Some(action) = self
            .grid
            .keys
            .get(key)
            .map(|placed| placed.key.action.clone())
        else {
            return;
        };
        if action == Action::Space && moved != 0 {
            return;
        }
        self.act(&action);
    }

    pub(super) fn let_go_of_presses(&mut self) {
        self.presses.clear();
        self.put_accents_away();
        self.previewed = None;
    }

    pub(super) fn key_place(&self, index: usize) -> Option<(f32, f32, f32, f32)> {
        let placed = self.grid.keys.get(index)?;
        let (width, height) = self.grid.size;
        let column = width / self.grid.columns.max(1) as f32;
        let row = height / self.grid.rows.max(1) as f32;
        Some((
            placed.column as f32 * column + look::KEY_MARGIN,
            placed.row as f32 * row + look::KEY_MARGIN,
            placed.span as f32 * column - 2.0 * look::KEY_MARGIN,
            row - 2.0 * look::KEY_MARGIN,
        ))
    }

    fn key_at(&self, (x, y): (f32, f32)) -> Option<usize> {
        (0..self.grid.keys.len())
            .filter_map(|index| {
                let (left, top, width, height) = self.key_place(index)?;
                let away_x = (left - x).max(x - left - width).max(0.0);
                let away_y = (top - y).max(y - top - height).max(0.0);
                Some((index, away_x.hypot(away_y)))
            })
            .filter(|&(_, away)| away <= NEAR)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    }

    pub(super) fn let_go_of_key(&mut self, key: usize) {
        for press in &mut self.presses {
            if press.key == Some(key) {
                press.pressed = false;
            }
        }
        if self.previewed == Some(key) {
            self.previewed = None;
        }
    }

    pub(super) fn held_long(&mut self, id: u64) {
        let Some(press) = self
            .presses
            .iter_mut()
            .find(|press| press.id == id && !press.done)
        else {
            return;
        };
        press.held = None;
        press.done = true;
        press.offering = true;
        let Some(key) = press.key else {
            return;
        };
        self.let_go_of_key(key);
        let upper = self.upper();
        let placed = &self.grid.keys[key].key;
        let choices = placed
            .offers()
            .into_iter()
            .map(|accent| {
                if upper {
                    accent.to_uppercase()
                } else {
                    accent.to_owned()
                }
            })
            .collect();
        let first = placed.digit.is_some().then_some(0);
        self.offered = Some(Offered {
            key,
            choices,
            picked: first,
            first,
            placed: None,
        });
    }

    fn slide_over_accents(&mut self, from: (f32, f32), at: (f32, f32)) {
        let slid = (at.0 - from.0).hypot(at.1 - from.1) > NEAR;
        let picked = if slid {
            self.accent_at(at)
        } else {
            self.offered.as_ref().and_then(|offered| offered.first)
        };
        if let Some(offered) = &mut self.offered {
            offered.picked = picked;
        }
    }

    fn accent_at(&self, (x, y): (f32, f32)) -> Option<usize> {
        let offered = self.offered.as_ref()?;
        let placed = offered.placed?;
        let (key_x, key_y, _, _) = self.key_place(offered.key)?;
        let (left, top) = (key_x + placed.x, key_y + placed.y);
        let (width, height) = ACCENT;
        let bottom = top + CARD_PADDING + ACCENT_MARGIN + height;
        if y > bottom + height {
            return None;
        }
        (0..offered.choices.len())
            .map(|index| {
                let from = left
                    + CARD_PADDING
                    + ACCENT_MARGIN
                    + index as f32 * (width + 2.0 * ACCENT_MARGIN);
                (index, (from - x).max(x - from - width).max(0.0))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    }

    fn type_picked_accent(&mut self) {
        if let Some(picked) = self.offered.as_ref().and_then(|offered| offered.picked) {
            self.type_accent(picked);
        }
    }

    pub(super) fn type_accent(&mut self, index: usize) {
        let Some(text) = self
            .offered
            .take()
            .and_then(|offered| offered.choices.into_iter().nth(index))
        else {
            return;
        };
        self.type_text(&text);
    }

    pub(super) fn put_accents_away(&mut self) -> bool {
        self.offered.take().is_some()
    }

    pub(super) fn previewing(
        &self,
        style: &Style,
        index: usize,
        key: View<Message>,
        text: String,
    ) -> View<Message> {
        let Some((_, _, width, height)) = self.key_place(index) else {
            return key;
        };
        // As wide as the key and a little more, as tall as it again, its
        // bottom half way down the key.
        let preview = label(text)
            .font(look::font(30))
            .align(Align::Center, Align::Center)
            .least((width * 1.25).max(48.0).round(), (height * 1.4).round())
            .part(style, Tier::Menu)
            .radius(look::CARD_RADIUS);
        key.popover(Side::Top, preview)
            .popover_offset(0.0, (height / 2.0).round())
            .passive_popover()
    }
}

pub(super) fn offering(style: &Style, key: View<Message>, offered: &Offered) -> View<Message> {
    let choices = offered.choices.iter().enumerate().map(|(index, text)| {
        let choice = label(text.clone())
            .font(look::font(20))
            .align(Align::Center, Align::Center)
            .least(ACCENT.0, ACCENT.1)
            .margin(Sides::all(ACCENT_MARGIN))
            .radius(look::KEY_RADIUS);
        let choice = if offered.picked == Some(index) {
            choice.held_control(style, true, true)
        } else {
            choice.control(style, true)
        };
        choice.on_press(Message::Accent(index))
    });
    let card = row([row(choices).margin(Sides::all(CARD_PADDING))])
        .part(style, Tier::Menu)
        .radius(look::CARD_RADIUS);
    key.popover(Side::Top, card)
        .on_popover_placed(Message::AccentsPlaced)
}

impl super::Grid {
    fn holds(&self, key: Option<usize>) -> bool {
        key.and_then(|key| self.keys.get(key))
            .is_some_and(|placed| holds(&placed.key.action))
    }
}

pub(super) fn previewed(key: &Key, upper: bool) -> Option<String> {
    match &key.action {
        Action::Text { plain, shifted } => Some(if upper { shifted } else { plain }.clone()),
        _ => None,
    }
}
