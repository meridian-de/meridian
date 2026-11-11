//! The order of the tiles of Show Apps: the folders and then the apps, each
//! by name, until one is dragged, and from then the order they were dragged
//! into, page by page, which `org.meridian.dock` keeps by their keys, an
//! empty one between two pages. What that does not list comes after the
//! rest. Each page holds its tiles from its first place on; one given more
//! than it has room for hands its last on to the start of the next.

use std::collections::HashMap;

/// Where `org.meridian.dock` keeps the order.
pub const KEY: &str = "app-grid-order";
const PAGE_BREAK: &str = "";

/// `tiles` on pages of `room` places as `kept` orders them by their keys:
/// a page for each run of it between breaks, those it does not list after
/// the rest, as they came.
pub fn paged<T>(
    tiles: Vec<T>,
    kept: &[String],
    key: impl Fn(&T) -> String,
    room: usize,
) -> Vec<Vec<T>> {
    let mut places: HashMap<&str, (usize, usize)> = HashMap::new();
    let mut page = 0;
    for (place, key) in kept.iter().enumerate() {
        if key == PAGE_BREAK {
            page += 1;
        } else {
            places.insert(key.as_str(), (page, place));
        }
    }
    let mut pages: Vec<Vec<(usize, T)>> = (0..=page).map(|_| Vec::new()).collect();
    let mut rest = Vec::new();
    for tile in tiles {
        match places.get(key(&tile).as_str()) {
            Some(&(page, place)) => pages[page].push((place, tile)),
            None => rest.push(tile),
        }
    }
    let mut pages: Vec<Vec<T>> = pages
        .into_iter()
        .map(|mut page| {
            page.sort_by_key(|(place, _)| *place);
            page.into_iter().map(|(_, tile)| tile).collect()
        })
        .filter(|page: &Vec<T>| !page.is_empty())
        .collect();
    match pages.last_mut() {
        Some(last) => last.extend(rest),
        None => pages.push(rest),
    }
    flowed(pages, room)
}

/// `pages` holding `room` tiles at most: those past it go on to the start
/// of the next page, past the last onto pages of their own. Empty pages
/// go.
pub fn flowed<T>(pages: Vec<Vec<T>>, room: usize) -> Vec<Vec<T>> {
    let room = room.max(1);
    let mut flowed = Vec::new();
    let mut over: Vec<T> = Vec::new();
    for page in pages {
        let mut page: Vec<T> = over.drain(..).chain(page).collect();
        if page.len() > room {
            over = page.split_off(room);
        }
        if !page.is_empty() {
            flowed.push(page);
        }
    }
    while !over.is_empty() {
        let past = if over.len() > room {
            over.split_off(room)
        } else {
            Vec::new()
        };
        flowed.push(std::mem::replace(&mut over, past));
    }
    flowed
}

/// The keys of `pages` as the order is kept: a break between each two.
pub fn kept(pages: &[Vec<String>]) -> Vec<String> {
    let mut order = Vec::new();
    for (index, page) in pages.iter().enumerate() {
        if index > 0 {
            order.push(PAGE_BREAK.to_owned());
        }
        order.extend(page.iter().cloned());
    }
    order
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
    fn each_page_keeps_its_own_tiles_and_the_rest_come_after_on_the_last() {
        let tiles = keys(&["alpha", "beta", "gamma", "delta", "new"]);
        let kept = keys(&["beta", "", "alpha", "gamma", "", "delta"]);
        assert_eq!(
            paged(tiles, &kept, Clone::clone, 4),
            vec![
                keys(&["beta"]),
                keys(&["alpha", "gamma"]),
                keys(&["delta", "new"])
            ]
        );
    }

    #[test]
    fn a_page_too_full_hands_its_last_tiles_on_to_the_next() {
        let pages = vec![
            keys(&["a", "b", "c"]),
            keys(&["d"]),
            Vec::new(),
            keys(&["e"]),
        ];
        assert_eq!(
            flowed(pages, 2),
            vec![keys(&["a", "b"]), keys(&["c", "d"]), keys(&["e"])]
        );
        assert_eq!(
            flowed(vec![keys(&["a", "b", "c", "d", "e"])], 2),
            vec![keys(&["a", "b"]), keys(&["c", "d"]), keys(&["e"])]
        );
    }

    #[test]
    fn an_order_kept_without_breaks_fills_the_pages_in_turn() {
        let tiles = keys(&["a", "b", "c"]);
        assert_eq!(
            paged(tiles, &keys(&["c", "b"]), Clone::clone, 2),
            vec![keys(&["c", "b"]), keys(&["a"])]
        );
    }

    #[test]
    fn pages_are_kept_with_a_break_between_each_two() {
        let pages = vec![keys(&["a"]), keys(&["b", "c"])];
        assert_eq!(kept(&pages), keys(&["a", "", "b", "c"]));
        assert_eq!(
            paged(keys(&["c", "b", "a"]), &kept(&pages), Clone::clone, 4),
            pages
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
