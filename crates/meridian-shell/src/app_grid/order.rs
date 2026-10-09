//! The order of the tiles of Show Apps: the folders and then the apps, each
//! by name, until one is dragged, and from then the order they were dragged
//! into, which `org.meridian.dock` keeps by their keys. What that does not
//! list comes after the rest.

use std::collections::HashMap;

/// Where `org.meridian.dock` keeps the order.
pub const KEY: &str = "app-grid-order";

/// `tiles` as `kept` orders them by their keys, those it does not list
/// after the rest, as they came.
pub fn arranged<T>(mut tiles: Vec<T>, kept: &[String], key: impl Fn(&T) -> String) -> Vec<T> {
    let places: HashMap<&str, usize> = kept
        .iter()
        .enumerate()
        .map(|(place, key)| (key.as_str(), place))
        .collect();
    tiles.sort_by_key(|tile| {
        places
            .get(key(tile).as_str())
            .copied()
            .unwrap_or(usize::MAX)
    });
    tiles
}

/// `order` with `folder` in the place of `onto`, the tile `dropped` went
/// into, and `dropped` no longer in it.
pub fn folded(order: &mut Vec<String>, onto: &str, folder: &str, dropped: &str) {
    order.retain(|key| key != dropped);
    if let Some(place) = order.iter_mut().find(|key| *key == onto) {
        folder.clone_into(place);
    }
}

/// `order` with `app`, taken out of `folder`, right after it, or in its
/// place when the folder is `gone`.
pub fn taken_out(order: &mut Vec<String>, folder: &str, app: &str, gone: bool) {
    order.retain(|key| key != app);
    let Some(at) = order.iter().position(|key| key == folder) else {
        return;
    };
    if gone {
        app.clone_into(&mut order[at]);
    } else {
        order.insert(at + 1, app.to_owned());
    }
}

/// Where a tile carried over the others would go if let go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aim {
    /// Before the one of the others at this index, or after them all.
    Before(usize),
    /// Into the one at this index, or together with it into a folder.
    Onto(usize),
}

/// What a tile carried over `cell` aims at, `across` of the way over it
/// from 0 to 1. The cells are those of all the pages in a row, showing the
/// `others` in their order with a gap at `hole`, where it would go now. The
/// outer quarters of a tile are beside it and the rest onto it, or each
/// half beside it for a tile that `joins` nothing. Cells are taken as they
/// will be once the others have made room, so that the gap, once under the
/// pointer, stays there.
pub fn aimed(cell: usize, across: f64, hole: usize, others: usize, joins: bool) -> Aim {
    if cell == hole {
        return Aim::Before(hole);
    }
    let under = if cell < hole { cell } else { cell - 1 };
    if under >= others {
        return Aim::Before(others);
    }
    let edge = if joins { 0.25 } else { 0.5 };
    if across < edge {
        Aim::Before(under)
    } else if across >= 1.0 - edge {
        Aim::Before(under + 1)
    } else {
        Aim::Onto(under)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(keys: &[&str]) -> Vec<String> {
        keys.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn tiles_come_as_they_are_kept_and_the_rest_after_them_as_they_were() {
        let by_name = keys(&["folder:a", "alpha", "beta", "gamma"]);
        assert_eq!(arranged(by_name.clone(), &[], Clone::clone), by_name);
        assert_eq!(
            arranged(by_name, &keys(&["gamma", "gone", "folder:a"]), Clone::clone),
            keys(&["gamma", "folder:a", "alpha", "beta"])
        );
    }

    #[test]
    fn a_folder_made_or_joined_takes_the_place_of_the_tile_dropped_on() {
        let mut order = keys(&["alpha", "beta", "gamma"]);
        folded(&mut order, "beta", "folder:new", "alpha");
        assert_eq!(order, keys(&["folder:new", "gamma"]));
        folded(&mut order, "folder:new", "folder:new", "gamma");
        assert_eq!(order, keys(&["folder:new"]));
    }

    #[test]
    fn an_app_taken_out_of_a_folder_comes_after_it_or_in_its_place() {
        let mut order = keys(&["folder:a", "alpha", "beta"]);
        taken_out(&mut order, "folder:a", "beta", false);
        assert_eq!(order, keys(&["folder:a", "beta", "alpha"]));
        taken_out(&mut order, "folder:a", "gamma", true);
        assert_eq!(order, keys(&["gamma", "beta", "alpha"]));
    }

    #[test]
    fn a_tile_goes_beside_another_by_its_edges_and_onto_it_by_its_middle() {
        // Carried from the first of four places, over the tile next to it.
        assert_eq!(aimed(1, 0.1, 0, 3, true), Aim::Before(0));
        assert_eq!(aimed(1, 0.5, 0, 3, true), Aim::Onto(0));
        assert_eq!(aimed(1, 0.9, 0, 3, true), Aim::Before(1));
        // A folder goes into nothing: a half of the tile each way.
        assert_eq!(aimed(1, 0.4, 0, 3, false), Aim::Before(0));
        assert_eq!(aimed(1, 0.6, 0, 3, false), Aim::Before(1));
        // Past the last of them, after them all.
        assert_eq!(aimed(7, 0.5, 0, 3, true), Aim::Before(3));
    }

    #[test]
    fn the_gap_stays_where_it_opened_under_the_pointer() {
        for hole in 0..=5 {
            for cell in 0..6 {
                for across in [0.1, 0.9] {
                    let Aim::Before(opened) = aimed(cell, across, hole, 5, true) else {
                        panic!("beside a tile, not onto it");
                    };
                    assert_eq!(
                        aimed(cell, across, opened, 5, true),
                        Aim::Before(opened),
                        "cell {cell}, {across} across, from {hole}"
                    );
                }
            }
        }
    }
}
