//! Rows of items in columns under a header, sorted by a column chosen
//! there, made only as they come into sight.

use meridian_text::Font;
use std::{hash::Hash, panic::Location, rc::Rc};

use crate::{
    WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial,
    access::Role,
    i18n::tr,
    view::{
        Align, Axis, Band, Insets, IntoView, Modifiers, Paint, View, Widget, icon, label,
        lazy_grid, scroll,
    },
    widgets::LazyGrid,
};

pub(crate) const ROW: f32 = 36.0;
pub(crate) const CELL_SIDES: f32 = 8.0;
const ARROW: f32 = 12.0;

/// A column of a table: its title, its width, or none for one that takes
/// what the others leave, and where across it its cells go: at the start
/// for text, at the end for numbers.
#[derive(Debug, Clone, PartialEq)]
pub struct TableColumn {
    pub title: String,
    pub width: Option<f32>,
    pub align: Align,
}

/// The column a table is sorted by, and which way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sorted {
    pub column: usize,
    pub ascending: bool,
}

/// Rows under the titles of columns, from [`table()`].
#[must_use]
pub struct Table<M> {
    site: &'static Location<'static>,
    header: Vec<View<M>>,
    rows: usize,
    cells: Rc<[(Option<f32>, Align)]>,
    pressed: Rc<dyn Fn(usize, Modifiers) -> M>,
    chosen: Rc<dyn Fn(usize) -> bool>,
    cell: Rc<dyn Fn(usize, usize) -> View<M>>,
    each_row: Option<EachRow<M>>,
    body: Vec<BodyChange<M>>,
    row: f32,
    washed: bool,
    fill_min_width: Option<f32>,
}

type EachRow<M> = Rc<dyn Fn(usize, View<M>) -> View<M>>;
type BodyChange<M> = Box<dyn FnOnce(LazyGrid<M>) -> LazyGrid<M>>;

/// `rows` rows under the titles of `columns`, the cell of each row and
/// column made by `cell` only as it comes into sight, in a view that
/// scrolls them. A press on a column's title tells what `sort` makes of
/// sorting by it: ascending, or the other way when it is `sorted` by it
/// already. A press on a row tells what `pressed` makes of its index and
/// the modifiers held, and a row `chosen` says of its index is shown
/// chosen, in the accent.
#[track_caller]
pub fn table<M: 'static>(
    columns: &[TableColumn],
    rows: usize,
    sorted: Option<Sorted>,
    sort: impl Fn(Sorted) -> M,
    pressed: impl Fn(usize, Modifiers) -> M + 'static,
    chosen: impl Fn(usize) -> bool + 'static,
    cell: impl Fn(usize, usize) -> View<M> + 'static,
) -> Table<M> {
    let header = columns.iter().enumerate().map(|(at, column)| {
        let by_it = sorted.filter(|sorted| sorted.column == at);
        let next = Sorted {
            column: at,
            ascending: by_it.is_none_or(|sorted| !sorted.ascending),
        };
        let arrow = by_it.map(|sorted| {
            let name = if sorted.ascending {
                "pan-up-symbolic"
            } else {
                "pan-down-symbolic"
            };
            icon(name, ARROW).align(Align::Center, Align::Center)
        });
        let title = crate::row![
            label(column.title.clone())
                .font(Font::HEADING)
                .ellipsize()
                .align(Align::Start, Align::Center),
            ..arrow,
        ]
        .spacing(4.0)
        .min_size(0.0, ROW);
        sized(title.into(), column.width)
            .radius(6.0)
            .hover_background(Paint::Foreground(0.06))
            .pressed_background(Paint::Foreground(0.12))
            .on_press(sort(next))
            .accessible_name(column.title.clone())
            .accessible_description(tr!("sort"))
            .key(at)
    });
    Table {
        site: Location::caller(),
        header: header.collect(),
        rows,
        cells: columns
            .iter()
            .map(|column| (column.width, column.align))
            .collect(),
        pressed: Rc::new(pressed),
        chosen: Rc::new(chosen),
        cell: Rc::new(cell),
        each_row: None,
        body: Vec::new(),
        row: ROW,
        washed: false,
        fill_min_width: None,
    }
}

impl<M: 'static> Table<M> {
    /// Each row as `row` makes it of its index and the row the table made,
    /// for what a row is told beyond a press, or how it looks.
    pub fn each_row(self, row: impl Fn(usize, View<M>) -> View<M> + 'static) -> Self {
        Self {
            each_row: Some(Rc::new(row)),
            ..self
        }
    }

    /// Rows `height` tall, for cells holding a larger icon or more than a
    /// line; never shorter than a table's rows are.
    pub fn row_height(self, height: f32) -> Self {
        Self {
            row: height.max(ROW),
            ..self
        }
    }

    /// `spacing` between its rows.
    pub fn row_spacing(self, spacing: f32) -> Self {
        self.body(move |rows| rows.spacing(spacing))
    }

    /// Its rows chosen washed in the accent's soft tint, as
    /// [`WidgetMaterial::washed_item`] has them, for files and other items
    /// many are chosen of at once.
    pub fn washed(self) -> Self {
        Self {
            washed: true,
            ..self
        }
    }

    /// Its columns of a set width leave from its end, in its header and
    /// every row, while the column taking what they leave would be less
    /// than `least` wide, and come back as the table widens.
    pub fn fill_min_width(self, least: f32) -> Self {
        Self {
            fill_min_width: Some(least),
            ..self
        }
    }

    /// Has the component told of the rows a band covers, as
    /// [`LazyGrid::on_band`] does of cells.
    pub fn on_band(self, banded: impl Fn(Band) -> M + 'static) -> Self {
        self.body(move |rows| rows.on_band(banded))
    }

    /// Has the keys move from row `at`, as [`LazyGrid::on_step`] has them
    /// move from cell to cell.
    pub fn on_step(
        self,
        at: Option<usize>,
        stepped: impl Fn(usize, Modifiers) -> M + 'static,
    ) -> Self {
        self.body(move |rows| rows.on_step(at, stepped))
    }

    /// Scrolls as little as shows its rows from `first` to `last`, each
    /// time `generation` is another.
    pub fn scroll_into_view(
        self,
        first: usize,
        last: usize,
        generation: impl Hash + 'static,
    ) -> Self {
        self.body(move |rows| rows.scroll_into_view(first, last, generation))
    }

    /// Takes the keyboard's focus as it is first shown.
    pub fn autofocus(self) -> Self {
        self.body(WidgetInput::autofocus)
    }

    fn body(mut self, change: impl FnOnce(LazyGrid<M>) -> LazyGrid<M> + 'static) -> Self {
        self.body.push(Box::new(change));
        self
    }
}

impl<M: 'static> From<Table<M>> for View<M> {
    fn from(table: Table<M>) -> Self {
        let Table {
            site,
            header,
            rows,
            cells,
            pressed,
            chosen,
            cell,
            each_row,
            body,
            row: height,
            washed,
            fill_min_width,
        } = table;
        let widths: Rc<[Option<f32>]> = cells.iter().map(|&(width, _)| width).collect();
        let header = crate::row(
            header
                .into_iter()
                .enumerate()
                .map(|(at, title)| giving_way(title, at, &widths, fill_min_width)),
        )
        .role(Role::Group);
        let header = if fill_min_width.is_some() {
            header.leave_out_overflow()
        } else {
            header
        };
        let rows = lazy_grid(1, rows, (0.0, height), move |at| {
            let cells = cells.iter().enumerate().map(|(column, &(width, align))| {
                let cell = sized(cell(at, column).align(align, Align::Center), width);
                giving_way(cell, column, &widths, fill_min_width)
            });
            let cells = crate::row(cells);
            let cells = if fill_min_width.is_some() {
                cells.leave_out_overflow()
            } else {
                cells
            };
            let pressed = Rc::clone(&pressed);
            let chosen = chosen(at);
            let row: View<M> = crate::overlay![cells]
                .radius(6.0)
                .hover_background(Paint::Foreground(0.06))
                .pressed_background(Paint::Foreground(0.12))
                .on_press_with(move |keys| pressed(at, keys))
                .role(Role::ListItem)
                .selected(chosen);
            let row = if washed {
                row.washed_item(chosen)
            } else {
                row.list_item(chosen)
            };
            match &each_row {
                Some(each_row) => each_row(at, row),
                None => row,
            }
        })
        .fit_columns(1, 1);
        let rows = body.into_iter().fold(rows, |rows, change| change(rows));
        let mut table: View<M> = crate::column![header, scroll(Axis::Down, rows).expand()]
            .spacing(2.0)
            .role(Role::List)
            .into();
        table.site = site;
        table
    }
}

impl<M: 'static> IntoView<M> for Table<M> {}

fn giving_way<M>(
    view: View<M>,
    at: usize,
    widths: &[Option<f32>],
    fill_min_width: Option<f32>,
) -> View<M> {
    match (fill_min_width, widths[at]) {
        (None, _) => view,
        (Some(least), None) => view.min_width(least),
        (Some(_), Some(_)) => {
            view.overflow_priority(u32::try_from(widths.len() - at).unwrap_or(u32::MAX))
        }
    }
}

#[track_caller]
fn sized<M>(view: View<M>, width: Option<f32>) -> View<M> {
    let cell = crate::overlay![view.margin(Insets {
        left: CELL_SIDES,
        right: CELL_SIDES,
        ..Insets::default()
    })];
    match width {
        Some(width) => cell.min_size(width, 0.0).max_width(width),
        None => cell.expand_width(),
    }
}

#[cfg(test)]
mod tests {
    use super::{TableColumn, table};
    use crate::{
        draw::drawn,
        tree::Node,
        view::{Align, empty},
    };

    fn shown(node: &Node<()>) -> (Vec<bool>, Vec<bool>) {
        let showing = |row: &Node<()>| row.children.iter().map(|cell| !cell.left_out).collect();
        let header = &node.children[0];
        let first_row = &node.children[1].children[0].children[0].children[0];
        (showing(header), showing(first_row))
    }

    #[test]
    fn columns_leave_from_the_end_while_the_one_taking_what_is_left_is_short() {
        let column = |title: &str, width| TableColumn {
            title: title.to_owned(),
            width,
            align: Align::Start,
        };
        let columns = [
            column("Name", None),
            column("Size", Some(80.0)),
            column("Type", Some(100.0)),
        ];
        let laid = |width| {
            let view = table(
                &columns,
                3,
                None,
                |_| (),
                |_, _| (),
                |_| false,
                |_, _| empty(),
            )
            .fill_min_width(220.0);
            shown(&drawn(view, width, 300.0))
        };
        let all = vec![true, true, true];
        assert_eq!(laid(400.0), (all.clone(), all));
        let two = vec![true, true, false];
        assert_eq!(laid(399.0), (two.clone(), two), "the last first");
        let one = vec![true, false, false];
        assert_eq!(laid(299.0), (one.clone(), one));
    }
}
