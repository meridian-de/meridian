//! Rows of items in columns under a header, sorted by a column chosen
//! there, made only as they come into sight.

use std::rc::Rc;

use crate::{
    WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial,
    access::Role,
    i18n::gettext,
    view::{
        Align, Axis, HEADING_FONT, Insets, Paint, View, Widget, icon, label, lazy_grid, scroll,
    },
};

pub(crate) const ROW: f32 = 36.0;
pub(crate) const CELL_SIDES: f32 = 8.0;
const ARROW: f32 = 12.0;

/// A column of a table: its title, and its width, or none for one that
/// takes what the others leave.
#[derive(Debug, Clone, PartialEq)]
pub struct TableColumn {
    pub title: String,
    pub width: Option<f32>,
}

/// The column a table is sorted by, and which way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sorted {
    pub column: usize,
    pub ascending: bool,
}

/// `rows` rows under the titles of `columns`, the cell of each row and
/// column made by `cell` only as it comes into sight, in a view that
/// scrolls them. A press on a column's title tells what `sort` makes of
/// sorting by it: ascending, or the other way when it is `sorted` by it
/// already. A press on a row tells what `pressed` makes of its index, and
/// a row `chosen` says of its index is shown chosen, in the accent.
#[track_caller]
pub fn table<M: Clone + 'static>(
    columns: &[TableColumn],
    rows: usize,
    sorted: Option<Sorted>,
    sort: impl Fn(Sorted) -> M,
    pressed: impl Fn(usize) -> M + 'static,
    chosen: impl Fn(usize) -> bool + 'static,
    cell: impl Fn(usize, usize) -> View<M> + 'static,
) -> View<M> {
    let widths: Rc<[Option<f32>]> = columns.iter().map(|column| column.width).collect();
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
                .font(HEADING_FONT)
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
            .accessible_description(gettext("Sort"))
            .key(at)
    });
    let body = lazy_grid(1, rows, (0.0, ROW), move |at| {
        let cells = widths.iter().enumerate().map(|(column, &width)| {
            sized(cell(at, column).align(Align::Start, Align::Center), width)
        });
        let row = crate::overlay![crate::row(cells)]
            .radius(6.0)
            .hover_background(Paint::Foreground(0.06))
            .pressed_background(Paint::Foreground(0.12))
            .on_press(pressed(at))
            .role(Role::ListItem);
        let chosen = chosen(at);
        row.selected(chosen).list_item(chosen)
    })
    .fit_columns(1, 1);
    crate::column![
        crate::row(header).role(Role::Group),
        scroll(Axis::Down, body).expand(),
    ]
    .spacing(2.0)
    .role(Role::List)
    .into()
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
