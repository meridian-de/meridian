//! The order home's tiles fill their cells in, where they have none kept:
//! the folders and then the apps, each by name, or the order kept from
//! when they were last dragged into one, page by page, by their keys, an
//! empty one between two pages. What that does not list comes after the
//! rest. Each page holds its tiles from its first place on; one given more
//! than it has room for hands its last on to the start of the next. In an
//! open folder a tile carried goes before or after another.

use std::collections::HashMap;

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

/// Where among the others a tile carried over `cell` would go if let go,
/// `across` of the way over it from 0 to 1: before the one at that index,
/// or after them all. The cells are those of all the pages in a row,
/// showing the `others` in their order with a gap at `hole`, where it would
/// go now; each half of a tile is a side of it. Cells are taken as they
/// will be once the others have made room, so that the gap, once under the
/// pointer, stays there.
pub fn aimed(cell: usize, across: f64, hole: usize, others: usize) -> usize {
    if cell == hole {
        return hole;
    }
    let under = if cell < hole { cell } else { cell - 1 };
    if under >= others {
        others
    } else if across < 0.5 {
        under
    } else {
        under + 1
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
    fn a_tile_goes_before_or_after_another_by_the_half_it_is_over() {
        // Carried from the first of four places, over the tile next to it.
        assert_eq!(aimed(1, 0.4, 0, 3), 0);
        assert_eq!(aimed(1, 0.6, 0, 3), 1);
        // Past the last of them, after them all.
        assert_eq!(aimed(7, 0.5, 0, 3), 3);
    }

    #[test]
    fn the_gap_stays_where_it_opened_under_the_pointer() {
        for hole in 0..=5 {
            for cell in 0..6 {
                for across in [0.1, 0.9] {
                    let opened = aimed(cell, across, hole, 5);
                    assert_eq!(
                        aimed(cell, across, opened, 5),
                        opened,
                        "cell {cell}, {across} across, from {hole}"
                    );
                }
            }
        }
    }
}
