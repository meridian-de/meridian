//! Rows of items in columns under a header, sorted by a column chosen
//! there, made only as they come into sight.

use meridian_text::Font;
use std::{hash::Hash, panic::Location, rc::Rc};

use crate::{
    WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial,
    access::Role,
    i18n::tr,
    view::{
        Align, Axis, Band, Cursor, DragPhase, Insets, IntoView, Modifiers, Paint, View, Widget,
        empty, icon, label, lazy_grid, scroll,
    },
    widgets::LazyGrid,
};

pub(crate) const ROW: f32 = 36.0;
pub(crate) const CELL_SIDES: f32 = 8.0;
const ARROW: f32 = 12.0;
const EDGE: f32 = 8.0;

/// A column of a table: its title, its width, or none for one that takes
/// what the others leave, and where across it its cells go: at the start
/// for text, at the end for numbers.
#[derive(Debug, Clone, PartialEq)]
pub struct TableColumn {
    pub title: String,
    pub width: Option<f32>,
    pub align: Align,
    /// Whether a table told of its columns being resized has the edge at
    /// the end of this one's title dragged, one of a set width.
    pub resizable: bool,
}

/// A column of a table resized by the edge of its title: how much wider
/// than as the drag began it is to be, and whether it was let go of.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnResize {
    pub column: usize,
    pub wider: f32,
    pub ended: bool,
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
    resizable: Vec<bool>,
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
    resized: Option<Resized<M>>,
    scroll_insets: (f32, f32),
}

type Resized<M> = Rc<dyn Fn(ColumnResize) -> M>;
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
        resizable: columns
            .iter()
            .map(|column| column.resizable && column.width.is_some())
            .collect(),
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
        resized: None,
        scroll_insets: (0.0, 0.0),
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

    /// Has an edge of the title of each resizable column of a set width
    /// dragged, telling what `resized` makes of it: the edge toward the
    /// column taking what is left, which then gives way. How much wider
    /// runs from where the drag began, so the component keeps the width the
    /// column had then.
    pub fn on_resize(self, resized: impl Fn(ColumnResize) -> M + 'static) -> Self {
        Self {
            resized: Some(Rc::new(resized)),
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

    /// Keeps table rows clear of `top` and `bottom` floating chrome, aligning
    /// the scrollbar ends and top fade to those insets.
    pub fn scroll_insets(mut self, top: f32, bottom: f32) -> Self {
        self.scroll_insets = (top, bottom);
        self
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
            resizable,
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
            resized,
            scroll_insets,
        } = table;
        let widths: Rc<[Option<f32>]> = cells.iter().map(|&(width, _)| width).collect();
        let fill = widths.iter().position(Option::is_none);
        let header = crate::row(header.into_iter().enumerate().map(|(at, title)| {
            let title = match &resized {
                Some(resized) if resizable[at] => {
                    let after_fill = fill.is_some_and(|fill| at > fill);
                    edged(title, at, after_fill, Rc::clone(resized))
                }
                _ => title,
            };
            giving_way(title, at, &widths, fill_min_width)
        }))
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
                .selected(chosen)
                .into();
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
        let scroller = if scroll_insets == (0.0, 0.0) {
            scroll(Axis::Down, rows)
        } else {
            scroll(Axis::Down, rows).scroll_insets(scroll_insets.0, scroll_insets.1)
        };
        let mut table: View<M> = crate::column![header, scroller.expand()]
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

/// The title of the column at `column` with an edge telling what
/// `resized` makes of it being dragged: at its start when it comes after
/// the column taking what is left, so that the edge stays under the
/// pointer as that one gives way, and at its end otherwise.
fn edged<M: 'static>(
    title: View<M>,
    column: usize,
    at_start: bool,
    resized: Resized<M>,
) -> View<M> {
    let (side, wider) = if at_start {
        (Align::Start, -1.0)
    } else {
        (Align::End, 1.0)
    };
    let edge = empty()
        .min_size(EDGE, 0.0)
        .align(side, Align::Fill)
        .cursor(Cursor::ColumnResize)
        .on_drag(move |drag| {
            resized(ColumnResize {
                column,
                wider: wider * drag.dx,
                ended: matches!(drag.phase, DragPhase::Ended | DragPhase::Refused),
            })
        });
    crate::overlay![title, edge].into()
}

#[track_caller]
fn sized<M>(view: View<M>, width: Option<f32>) -> View<M> {
    let cell = crate::overlay![view.margin(Insets {
        left: CELL_SIDES,
        right: CELL_SIDES,
        ..Insets::default()
    })];
    match width {
        Some(width) => cell.min_size(width, 0.0).max_width(width).into(),
        None => cell.expand_width().into(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::{ColumnResize, TableColumn, table};
    use crate::{
        draw::drawn,
        input::Fingers,
        seat::Input,
        tree::Node,
        view::{Align, Finger, Modifiers, empty},
    };

    fn shown(node: &Node<()>) -> (Vec<bool>, Vec<bool>) {
        let showing = |row: &Node<()>| row.children.iter().map(|cell| !cell.left_out).collect();
        let header = &node.children[0];
        let first_row = &node.children[1].children[0].children[0].children[0];
        (showing(header), showing(first_row))
    }

    #[test]
    fn an_edge_of_a_column_s_title_is_dragged_to_resize_it() {
        let columns = [
            TableColumn {
                title: "Name".to_owned(),
                width: None,
                align: Align::Start,
                resizable: false,
            },
            TableColumn {
                title: "Size".to_owned(),
                width: Some(80.0),
                align: Align::End,
                resizable: true,
            },
        ];
        let view = table(
            &columns,
            3,
            None,
            |_| None,
            |_, _| None,
            |_| false,
            |_, _| empty(),
        )
        .on_resize(Some);
        let mut root = drawn(view, 300.0, 200.0);
        let mut fingers = Fingers::default();
        let now = Instant::now();
        let mut drag = |from: f32, to: f32| {
            let mut told = Vec::new();
            let by = Finger::Pointer;
            let (x, y) = (from, 18.0);
            let keys = Modifiers::default();
            for input in [
                Input::Down { by, x, y, keys },
                Input::Moved { by, x: to, y },
                Input::Up { by },
            ] {
                fingers.take(&mut root, &input, now, now, &mut told, &mut Vec::new());
            }
            told.into_iter().flatten().collect::<Vec<_>>()
        };
        let resize = |wider, ended| ColumnResize {
            column: 1,
            wider,
            ended,
        };
        assert_eq!(
            drag(224.0, 194.0),
            [resize(30.0, false), resize(30.0, true)],
            "by its start, after the column taking what is left"
        );
        assert_eq!(drag(250.0, 220.0), [], "only by the edge");
        assert_eq!(drag(216.0, 186.0), [], "only of a resizable column");
    }

    #[test]
    fn columns_leave_from_the_end_while_the_one_taking_what_is_left_is_short() {
        let column = |title: &str, width| TableColumn {
            title: title.to_owned(),
            width,
            align: Align::Start,
            resizable: false,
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
