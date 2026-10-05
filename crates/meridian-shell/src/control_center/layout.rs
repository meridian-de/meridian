//! Where the controls go on the card: four columns, each control taking one
//! to all of them and one or two rows, in the order the user keeps them,
//! each in the first room it fits in.

/// Columns across the card.
pub const COLUMNS: u32 = 4;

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
    use super::{Cell, Size, pack, read};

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
    fn a_layout_read_keeps_each_control_once_and_known_sizes_only() {
        let kept = [("media", "large"), ("network", "huge"), ("media", "wide")]
            .map(|(id, size)| (id.to_owned(), size.to_owned()));
        assert_eq!(read(kept.to_vec()), [("media".to_owned(), Size::Large)]);
    }
}
