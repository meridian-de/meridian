//! Where home's tiles are: each in a cell of its own on its page, with
//! empty cells between them as they were left, kept by page, column and
//! row in `org.meridian.mobile`. Until one is moved they fill the cells in
//! the app grid's order. A tile kept past the grid, as it is made smaller,
//! goes to the first free cell after where it was; one not kept at all, as
//! an app just installed, to the first free cell of the last page, or a new
//! page after it. A page left empty goes.

use std::collections::HashMap;

use gio::prelude::*;

/// Where `org.meridian.mobile` keeps the cells.
pub const KEY: &str = "home-places";

/// A cell of home: its page, and its column and row on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub page: usize,
    pub column: usize,
    pub row: usize,
}

/// `tiles`, in the app grid's order, in pages of `columns` by `rows`
/// cells as `kept` has them by their keys: each page's tiles with their
/// slots, numbered row by row from the top left, in that order.
pub fn placed<T>(
    tiles: Vec<T>,
    kept: &HashMap<String, Cell>,
    key: impl Fn(&T) -> String,
    (columns, rows): (usize, usize),
) -> Vec<Vec<(usize, T)>> {
    let (columns, rows) = (columns.max(1), rows.max(1));
    let room = columns * rows;
    let mut pages: Vec<Vec<Option<T>>> = Vec::new();
    let mut past = Vec::new();
    let mut unkept = Vec::new();
    for tile in tiles {
        match kept.get(&key(&tile)) {
            None => unkept.push(tile),
            Some(cell) if cell.column >= columns || cell.row >= rows => past.push((*cell, tile)),
            Some(cell) => {
                let page = page_of(&mut pages, cell.page, room);
                let slot = cell.row * columns + cell.column;
                if page[slot].is_none() {
                    page[slot] = Some(tile);
                } else {
                    past.push((*cell, tile));
                }
            }
        }
    }
    past.sort_by_key(|(cell, _)| (cell.page, cell.row, cell.column));
    for (cell, tile) in past {
        let from = cell.row.min(rows - 1) * columns + cell.column.min(columns - 1);
        put_from(&mut pages, (cell.page, from), room, tile);
    }
    for tile in unkept {
        let last = pages
            .iter()
            .rposition(|page| page.iter().any(Option::is_some))
            .unwrap_or(0);
        put_on(&mut pages, last, room, tile);
    }
    let placed: Vec<Vec<(usize, T)>> = pages
        .into_iter()
        .map(|page| {
            page.into_iter()
                .enumerate()
                .filter_map(|(slot, tile)| Some((slot, tile?)))
                .collect::<Vec<_>>()
        })
        .filter(|page| !page.is_empty())
        .collect();
    if placed.is_empty() {
        vec![Vec::new()]
    } else {
        placed
    }
}

fn page_of<T>(pages: &mut Vec<Vec<Option<T>>>, index: usize, room: usize) -> &mut Vec<Option<T>> {
    while pages.len() <= index {
        pages.push((0..room).map(|_| None).collect());
    }
    &mut pages[index]
}

fn put_from<T>(
    pages: &mut Vec<Vec<Option<T>>>,
    (page, slot): (usize, usize),
    room: usize,
    tile: T,
) {
    let mut at = (page, slot);
    loop {
        let cells = page_of(pages, at.0, room);
        if let Some(free) = (at.1..room).find(|&slot| cells[slot].is_none()) {
            cells[free] = Some(tile);
            return;
        }
        at = (at.0 + 1, 0);
    }
}

fn put_on<T>(pages: &mut Vec<Vec<Option<T>>>, page: usize, room: usize, tile: T) {
    let cells = page_of(pages, page, room);
    if let Some(free) = cells.iter().position(Option::is_none) {
        cells[free] = Some(tile);
    } else {
        let next = pages.len();
        page_of(pages, next, room)[0] = Some(tile);
    }
}

/// The free cell of a page `columns` by `rows` nearest the one numbered
/// `slot`, as `taken` says which are not: across and down together, the
/// first row by row of those as near. None when all are taken.
pub fn nearest_free(
    slot: usize,
    taken: impl Fn(usize) -> bool,
    (columns, rows): (usize, usize),
) -> Option<usize> {
    let columns = columns.max(1);
    let (column, row) = (slot % columns, slot / columns);
    (0..columns * rows)
        .filter(|&other| !taken(other))
        .min_by_key(|&other| {
            let across = (other % columns).abs_diff(column);
            let down = (other / columns).abs_diff(row);
            (across * across + down * down, other)
        })
}

/// The cells `settings` keeps, by key; none in a schema without them.
pub fn kept(settings: Option<&gio::Settings>) -> HashMap<String, Cell> {
    let Some(settings) = settings.filter(|settings| crate::motion::has_key(settings, KEY)) else {
        return HashMap::new();
    };
    settings
        .value(KEY)
        .get::<Vec<(String, u32, u32, u32)>>()
        .unwrap_or_default()
        .into_iter()
        .map(|(key, page, column, row)| {
            let index = |value: u32| usize::try_from(value).unwrap_or(usize::MAX);
            (
                key,
                Cell {
                    page: index(page),
                    column: index(column),
                    row: index(row),
                },
            )
        })
        .collect()
}

/// Keeps `cells` in `settings`, page by page, row by row.
pub fn keep(settings: Option<&gio::Settings>, cells: &HashMap<String, Cell>) {
    let Some(settings) = settings.filter(|settings| crate::motion::has_key(settings, KEY)) else {
        return;
    };
    let number = |value: usize| u32::try_from(value).unwrap_or(u32::MAX);
    let mut listed: Vec<(String, u32, u32, u32)> = cells
        .iter()
        .map(|(key, cell)| {
            (
                key.clone(),
                number(cell.page),
                number(cell.column),
                number(cell.row),
            )
        })
        .collect();
    listed.sort_by_key(|a| (a.1, a.3, a.2));
    if let Err(error) = settings.set_value(KEY, &listed.to_variant()) {
        tracing::warn!("cannot keep home's cells: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(keys: &[&str]) -> Vec<String> {
        keys.iter().map(ToString::to_string).collect()
    }

    fn at(page: usize, column: usize, row: usize) -> Cell {
        Cell { page, column, row }
    }

    fn kept(cells: &[(&str, Cell)]) -> HashMap<String, Cell> {
        cells
            .iter()
            .map(|(key, cell)| ((*key).to_owned(), *cell))
            .collect()
    }

    fn page(cells: &[(usize, &str)]) -> Vec<(usize, String)> {
        cells
            .iter()
            .map(|(slot, key)| (*slot, (*key).to_owned()))
            .collect()
    }

    #[test]
    fn with_nothing_kept_the_tiles_fill_the_cells_in_order() {
        let placed = placed(
            keys(&["a", "b", "c"]),
            &HashMap::new(),
            Clone::clone,
            (2, 1),
        );
        assert_eq!(placed, vec![page(&[(0, "a"), (1, "b")]), page(&[(0, "c")])]);
    }

    #[test]
    fn kept_tiles_stay_in_their_cells_with_empty_ones_between() {
        let kept = kept(&[("a", at(0, 1, 2)), ("b", at(0, 0, 0)), ("c", at(1, 2, 0))]);
        let placed = placed(keys(&["a", "b", "c"]), &kept, Clone::clone, (3, 3));
        assert_eq!(placed, vec![page(&[(0, "b"), (7, "a")]), page(&[(2, "c")])]);
    }

    #[test]
    fn a_page_left_empty_goes() {
        let kept = kept(&[("a", at(0, 0, 0)), ("b", at(2, 1, 0))]);
        let placed = placed(keys(&["a", "b"]), &kept, Clone::clone, (2, 2));
        assert_eq!(placed, vec![page(&[(0, "a")]), page(&[(1, "b")])]);
    }

    #[test]
    fn a_tile_not_kept_goes_to_the_first_free_cell_of_the_last_page() {
        let kept = kept(&[("a", at(0, 0, 0)), ("b", at(1, 1, 1))]);
        let placed = placed(keys(&["a", "b", "new"]), &kept, Clone::clone, (2, 2));
        assert_eq!(
            placed,
            vec![page(&[(0, "a")]), page(&[(0, "new"), (3, "b")])]
        );
    }

    #[test]
    fn a_tile_not_kept_starts_a_new_page_when_the_last_is_full() {
        let kept = kept(&[("a", at(0, 0, 0)), ("b", at(0, 1, 0))]);
        let placed = placed(keys(&["a", "b", "new"]), &kept, Clone::clone, (2, 1));
        assert_eq!(
            placed,
            vec![page(&[(0, "a"), (1, "b")]), page(&[(0, "new")])]
        );
    }

    #[test]
    fn on_a_smaller_grid_what_fits_stays_and_the_rest_goes_to_the_next_free_cells() {
        // 4 by 2 made 2 by 2: a and b keep their cells, c and d go on from
        // where they were, onto a new page once the first is full.
        let kept = kept(&[
            ("a", at(0, 0, 0)),
            ("b", at(0, 1, 1)),
            ("c", at(0, 3, 0)),
            ("d", at(0, 2, 1)),
        ]);
        let placed = placed(keys(&["a", "b", "c", "d"]), &kept, Clone::clone, (2, 2));
        assert_eq!(
            placed,
            vec![page(&[(0, "a"), (1, "c"), (3, "b")]), page(&[(0, "d")])]
        );
    }

    #[test]
    fn the_nearest_free_cell_is_the_closest_and_then_the_first() {
        let taken = |slot: usize| [1, 4, 5].contains(&slot);
        // Three by three, from the middle: 3 and 7 are as near as the
        // free 1 would be; 3 comes first.
        assert_eq!(
            nearest_free(4, |slot| slot == 4 || taken(slot), (3, 3)),
            Some(3)
        );
        assert_eq!(nearest_free(0, |slot| slot != 8, (3, 3)), Some(8));
        assert_eq!(nearest_free(0, |_| true, (3, 3)), None);
    }
}
