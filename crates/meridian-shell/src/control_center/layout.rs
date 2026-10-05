//! Where the controls go on the card: four columns, each control taking one
//! to all of them and one or two rows, in the order the user keeps them,
//! each in the first room it fits in.

/// Columns across the card.
pub const COLUMNS: u32 = 4;
/// Between columns, and between rows.
pub const SPACING: i32 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    /// One column: a round tile with its icon alone.
    Small,
    /// Two columns: an icon with a title and a subtitle.
    Medium,
    /// Two columns, two rows.
    Large,
    /// All the columns.
    Wide,
}

impl Size {
    /// Columns and rows taken.
    pub const fn span(self) -> (u32, u32) {
        match self {
            Self::Small => (1, 1),
            Self::Medium => (2, 1),
            Self::Large => (2, 2),
            Self::Wide => (COLUMNS, 1),
        }
    }

    /// As the layout keeps it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
            Self::Wide => "wide",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        [Self::Small, Self::Medium, Self::Large, Self::Wide]
            .into_iter()
            .find(|size| size.name() == name)
    }

    /// How wide it is on a grid `width` across.
    pub fn across(self, width: f64) -> f64 {
        spanned(self.span().0, column_width(width))
    }
}

fn column_width(width: f64) -> f64 {
    (width - f64::from(SPACING) * f64::from(COLUMNS - 1)) / f64::from(COLUMNS)
}

fn spanned(lines: u32, each: f64) -> f64 {
    f64::from(lines) * each + f64::from(lines.saturating_sub(1)) * f64::from(SPACING)
}

/// Where a control is put, in columns and rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cell {
    pub column: u32,
    pub row: u32,
    pub width: u32,
    pub height: u32,
}

/// Puts controls of `sizes`, in order, each in the first room it fits:
/// the highest row, then the leftmost column. A hole left by one too wide
/// for it is taken by the next that fits.
pub fn pack(sizes: &[Size]) -> Vec<Cell> {
    let mut taken: Vec<[bool; COLUMNS as usize]> = Vec::new();
    sizes
        .iter()
        .map(|size| {
            let (width, height) = size.span();
            let free = |taken: &[[bool; COLUMNS as usize]], column: u32, row: u32| {
                (row..row + height).all(|row| {
                    (column..column + width).all(|column| {
                        !taken
                            .get(row as usize)
                            .is_some_and(|line| line[column as usize])
                    })
                })
            };
            // Under every row taken, there is room.
            let below = u32::try_from(taken.len()).unwrap_or(u32::MAX);
            let (column, row) = (0..=below)
                .flat_map(|row| (0..=COLUMNS - width).map(move |column| (column, row)))
                .find(|&(column, row)| free(&taken, column, row))
                .unwrap_or((0, below));
            for line in row..row + height {
                if taken.len() <= line as usize {
                    taken.resize(line as usize + 1, [false; COLUMNS as usize]);
                }
                for column in column..column + width {
                    taken[line as usize][column as usize] = true;
                }
            }
            Cell {
                column,
                row,
                width,
                height,
            }
        })
        .collect()
}

/// Where a control is drawn on the grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Frame {
    fn middle(self) -> (f64, f64) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

/// Where the controls put in `cells` are drawn on a grid `width` across:
/// each row as tall as the tallest control of one row in it would be, of
/// `heights`, and rows under one of two rows taller if it needs them to be.
pub fn frames(cells: &[Cell], heights: &[f64], width: f64) -> Vec<Frame> {
    let rows = cells
        .iter()
        .map(|cell| cell.row + cell.height)
        .max()
        .unwrap_or(0);
    let mut tall = vec![0.0_f64; rows as usize];
    for (cell, &height) in cells.iter().zip(heights) {
        if cell.height == 1 {
            tall[cell.row as usize] = tall[cell.row as usize].max(height);
        }
    }
    for (cell, &height) in cells.iter().zip(heights) {
        let lines = cell.row as usize..(cell.row + cell.height) as usize;
        let short = height
            - (tall[lines.clone()].iter().sum::<f64>()
                + f64::from(SPACING) * f64::from(cell.height - 1));
        if cell.height > 1 && short > 0.0 {
            for line in &mut tall[lines] {
                *line += short / f64::from(cell.height);
            }
        }
    }
    let top =
        |row: u32| tall[..row as usize].iter().sum::<f64>() + f64::from(SPACING) * f64::from(row);
    let column = column_width(width);
    cells
        .iter()
        .map(|cell| Frame {
            x: f64::from(cell.column) * (column + f64::from(SPACING)),
            y: top(cell.row),
            width: spanned(cell.width, column),
            height: top(cell.row + cell.height) - top(cell.row) - f64::from(SPACING),
        })
        .collect()
}

/// Where among the controls of `sizes` the one at `from` goes for its
/// middle to come nearest `to`, on a grid `width` across where each would be
/// as tall as `heights` has it: the place it takes in their order. Each
/// place is tried with the others packed around it, so that one it cannot
/// take, as beside a control across the card, is never chosen; one no
/// nearer than where it is leaves it there.
pub fn nearest_place(
    sizes: &[Size],
    heights: &[f64],
    from: usize,
    to: (f64, f64),
    width: f64,
) -> usize {
    let away = |at: usize| {
        let mut order: Vec<usize> = (0..sizes.len()).filter(|&kept| kept != from).collect();
        order.insert(at, from);
        let cells = pack(&order.iter().map(|&kept| sizes[kept]).collect::<Vec<_>>());
        let heights: Vec<f64> = order.iter().map(|&kept| heights[kept]).collect();
        let (x, y) = frames(&cells, &heights, width)[at].middle();
        (x - to.0).hypot(y - to.1)
    };
    let mut nearest = (from, away(from));
    for at in 0..sizes.len() {
        let distance = away(at);
        // Nearer by more than a pixel, for two places as near not to
        // take turns.
        if distance < nearest.1 - 1.0 {
            nearest = (at, distance);
        }
    }
    nearest.0
}

/// The layout as kept, each control once, with a size there is.
pub fn read(kept: Vec<(String, String)>) -> Vec<(String, Size)> {
    let mut layout: Vec<(String, Size)> = Vec::new();
    for (id, size) in kept {
        if let Some(size) = Size::named(&size)
            && !layout.iter().any(|(placed, _)| *placed == id)
        {
            layout.push((id, size));
        }
    }
    layout
}

/// The layout as it is kept.
pub fn written(layout: &[(String, Size)]) -> Vec<(String, String)> {
    layout
        .iter()
        .map(|(id, size)| (id.clone(), size.name().to_owned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Cell, Frame, Size, frames, nearest_place, pack, read};

    fn cell(column: u32, row: u32, width: u32, height: u32) -> Cell {
        Cell {
            column,
            row,
            width,
            height,
        }
    }

    #[test]
    fn the_connections_go_down_beside_the_media_and_the_toggles_under_them() {
        use Size::{Large, Medium, Small, Wide};
        assert_eq!(
            pack(&[
                Medium, Large, Medium, Small, Small, Small, Small, Wide, Wide
            ]),
            [
                cell(0, 0, 2, 1),
                cell(2, 0, 2, 2),
                cell(0, 1, 2, 1),
                cell(0, 2, 1, 1),
                cell(1, 2, 1, 1),
                cell(2, 2, 1, 1),
                cell(3, 2, 1, 1),
                cell(0, 3, 4, 1),
                cell(0, 4, 4, 1),
            ]
        );
    }

    #[test]
    fn a_hole_is_taken_by_the_next_that_fits() {
        use Size::{Large, Medium, Small};
        // Without the second connection, small tiles fill in beside the
        // media.
        assert_eq!(
            pack(&[Medium, Large, Small, Small, Medium]),
            [
                cell(0, 0, 2, 1),
                cell(2, 0, 2, 2),
                cell(0, 1, 1, 1),
                cell(1, 1, 1, 1),
                cell(0, 2, 2, 1),
            ]
        );
    }

    #[test]
    fn a_control_too_wide_for_the_rest_of_a_row_goes_under_it() {
        use Size::{Small, Wide};
        assert_eq!(
            pack(&[Small, Wide, Small]),
            [cell(0, 0, 1, 1), cell(0, 1, 4, 1), cell(1, 0, 1, 1)]
        );
    }

    #[test]
    fn rows_are_as_tall_as_their_tallest_and_a_large_control_grows_its_own() {
        use Size::{Large, Medium, Small};
        let cells = pack(&[Medium, Large, Small]);
        let frames = frames(&cells, &[60.0, 200.0, 70.0], 300.0);
        // Columns 66 across, 12 apart.
        assert_eq!((frames[0].x, frames[0].width), (0.0, 144.0));
        assert_eq!((frames[1].x, frames[1].width), (156.0, 144.0));
        // The large one wants 200: its two rows of 60 and 70 grow by 29.
        assert!((frames[0].height - 89.0).abs() < 1e-9, "{frames:?}");
        assert!((frames[1].height - 200.0).abs() < 1e-9, "{frames:?}");
        assert!((frames[2].y - 101.0).abs() < 1e-9, "{frames:?}");
    }

    fn dragged(sizes: &[Size], heights: &[f64], from: usize, to: (f64, f64)) -> (usize, Frame) {
        let at = nearest_place(sizes, heights, from, to, 300.0);
        let mut order: Vec<usize> = (0..sizes.len()).filter(|&kept| kept != from).collect();
        order.insert(at, from);
        let sizes: Vec<Size> = order.iter().map(|&kept| sizes[kept]).collect();
        let heights: Vec<f64> = order.iter().map(|&kept| heights[kept]).collect();
        (at, frames(&pack(&sizes), &heights, 300.0)[at])
    }

    #[test]
    fn a_control_dragged_over_one_across_the_card_stays_where_it_can_go() {
        use Size::{Medium, Small, Wide};
        let sizes = [Medium, Small, Small, Wide, Wide];
        let heights = [60.0, 60.0, 60.0, 80.0, 80.0];
        // Put after the first slider, it would only fill the hole it left
        // above it again: over the slider, it goes to the nearest place in
        // the first row.
        assert_eq!(dragged(&sizes, &heights, 0, (60.0, 112.0)).0, 0);
        assert_eq!(dragged(&sizes, &heights, 0, (250.0, 112.0)).0, 2);
        // Wherever it goes, asked again from there it stays.
        for x in [10.0, 100.0, 200.0, 290.0] {
            for y in [10.0, 90.0, 112.0, 150.0, 200.0, 260.0] {
                let (at, _) = dragged(&sizes, &heights, 0, (x, y));
                let mut order: Vec<usize> = (1..sizes.len()).collect();
                order.insert(at, 0);
                let sizes: Vec<Size> = order.iter().map(|&kept| sizes[kept]).collect();
                let heights: Vec<f64> = order.iter().map(|&kept| heights[kept]).collect();
                assert_eq!(dragged(&sizes, &heights, at, (x, y)).0, at, "at {x}, {y}");
            }
        }
    }

    #[test]
    fn with_its_hole_filled_by_others_a_control_goes_under_one_across_the_card() {
        use Size::{Medium, Small, Wide};
        let sizes = [Medium, Medium, Wide, Small, Small];
        let heights = [60.0, 60.0, 80.0, 60.0, 60.0];
        // Under the slider, from 164 down; the small ones go up into the
        // first row.
        let (_, frame) = dragged(&sizes, &heights, 0, (72.0, 194.0));
        assert_eq!((frame.x, frame.y), (0.0, 164.0));
    }

    #[test]
    fn a_layout_read_keeps_each_control_once_and_known_sizes_only() {
        let kept = [("media", "large"), ("network", "huge"), ("media", "wide")]
            .map(|(id, size)| (id.to_owned(), size.to_owned()));
        assert_eq!(read(kept.to_vec()), [("media".to_owned(), Size::Large)]);
    }
}
