//! Which items of a list or grid are chosen, as presses with Ctrl and
//! Shift held choose them.

use std::collections::BTreeSet;

use crate::view::Modifiers;

/// The items chosen of a list or grid, by their indices, and the one last
/// pressed, which a press with Shift chooses from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    chosen: BTreeSet<usize>,
    anchor: Option<usize>,
}

impl Selection {
    /// Reports whether item `at` is currently selected.
    pub fn is_chosen(&self, at: usize) -> bool {
        self.chosen.contains(&at)
    }

    /// The items chosen, first to last.
    pub fn chosen(&self) -> impl Iterator<Item = usize> + '_ {
        self.chosen.iter().copied()
    }

    /// Number of selected items.
    pub fn len(&self) -> usize {
        self.chosen.len()
    }

    /// Reports whether no items are selected.
    pub fn is_empty(&self) -> bool {
        self.chosen.is_empty()
    }

    /// Item `at` pressed with `keys` held: alone, it alone is chosen; with
    /// Ctrl, it is added or taken out; with Shift, the items from the one
    /// last pressed to it are chosen in place of the rest, or added to them
    /// with Ctrl too.
    pub fn press(&mut self, at: usize, keys: Modifiers) {
        match (keys.shift, keys.control) {
            (true, adding) => {
                let from = self.anchor.unwrap_or(at);
                if !adding {
                    self.chosen.clear();
                }
                self.chosen.extend(from.min(at)..=from.max(at));
                return;
            }
            (false, true) => {
                if !self.chosen.remove(&at) {
                    self.chosen.insert(at);
                }
            }
            (false, false) => {
                self.chosen.clear();
                self.chosen.insert(at);
            }
        }
        self.anchor = Some(at);
    }

    /// Every one of `count` items chosen.
    pub fn all(&mut self, count: usize) {
        self.chosen = (0..count).collect();
    }

    /// Deselects all items and clears the Shift-click anchor.
    pub fn clear(&mut self) {
        self.chosen.clear();
        self.anchor = None;
    }

    /// The items `within` chosen, as a band drawn over them chooses them:
    /// in place of the rest, or added to them with Ctrl held.
    pub fn band(&mut self, within: impl IntoIterator<Item = usize>, keys: Modifiers) {
        if !keys.control {
            self.chosen.clear();
        }
        self.chosen.extend(within);
    }

    /// Each item moved to the place `to` gives it as the list changed,
    /// and let go where it gives none; the one last pressed with them, so
    /// a press with Shift still runs from it.
    pub fn remap(&mut self, mut to: impl FnMut(usize) -> Option<usize>) {
        self.chosen = self.chosen.iter().filter_map(|&at| to(at)).collect();
        self.anchor = self.anchor.and_then(to);
    }

    /// Only those among the first `count` items kept, as the list became
    /// shorter.
    pub fn keep_within(&mut self, count: usize) {
        self.chosen.retain(|&at| at < count);
        self.anchor = self.anchor.filter(|&at| at < count);
    }
}

#[cfg(test)]
mod tests {
    use super::Selection;
    use crate::view::Modifiers;

    const NONE: Modifiers = Modifiers {
        shift: false,
        control: false,
        alt: false,
        logo: false,
        caps_lock: false,
        num_lock: false,
        altgr: false,
    };
    const CONTROL: Modifiers = Modifiers {
        control: true,
        ..NONE
    };
    const SHIFT: Modifiers = Modifiers {
        shift: true,
        ..NONE
    };

    fn chosen(selection: &Selection) -> Vec<usize> {
        selection.chosen().collect()
    }

    #[test]
    fn presses_choose_one_add_one_and_run_from_the_last() {
        let mut selection = Selection::default();
        selection.press(2, NONE);
        selection.press(5, CONTROL);
        assert_eq!(chosen(&selection), [2, 5]);
        selection.press(2, CONTROL);
        assert_eq!(chosen(&selection), [5]);
        selection.press(3, SHIFT);
        assert_eq!(chosen(&selection), [2, 3]);
        selection.press(
            7,
            Modifiers {
                shift: true,
                ..CONTROL
            },
        );
        assert_eq!(chosen(&selection), [2, 3, 4, 5, 6, 7]);
        selection.press(4, NONE);
        assert_eq!(chosen(&selection), [4]);
    }

    #[test]
    fn a_band_chooses_what_it_covers_and_a_shorter_list_keeps_what_is_left() {
        let mut selection = Selection::default();
        selection.press(1, NONE);
        selection.band(5..8, NONE);
        assert_eq!(chosen(&selection), [5, 6, 7]);
        selection.band([1], CONTROL);
        assert_eq!(chosen(&selection), [1, 5, 6, 7]);
        selection.keep_within(6);
        assert_eq!(chosen(&selection), [1, 5]);
        selection.all(3);
        assert_eq!(selection.len(), 3);
        selection.clear();
        assert_eq!(selection, Selection::default());
    }

    #[test]
    fn items_moved_stay_chosen_and_shift_runs_from_where_the_last_pressed_went() {
        let mut selection = Selection::default();
        selection.press(1, NONE);
        selection.press(3, CONTROL);
        selection.remap(|at| (at != 1).then_some(at + 2));
        assert_eq!(chosen(&selection), [5]);
        selection.press(8, SHIFT);
        assert_eq!(chosen(&selection), [5, 6, 7, 8]);
    }
}
