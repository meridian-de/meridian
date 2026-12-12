//! Rows of items in columns under a header, sorted by a column chosen
//! there, made only as they come into sight.

use meridian_motion::Spring;
use meridian_text::Font;
use std::{hash::Hash, panic::Location, rc::Rc};

use crate::{
    Selection, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMotion,
    access::Role,
    i18n::tr,
    view::{
        Align, Axis, Band, Cursor, DragPhase, Insets, IntoView, Keysym, Kind, Length, Modifiers,
        Paint, ScrollBounds, View, Widget, empty, icon, label, lazy_grid, scroll,
    },
    widgets::{LazyGrid, Scroll},
};

pub(crate) const ROW: f32 = 36.0;
const ROW_TOUCH: f32 = 48.0;
pub(crate) const CELL_SIDES: f32 = 8.0;
const ARROW: f32 = 12.0;
const EDGE: f32 = 8.0;
const EDGE_TOUCH: f32 = 16.0;
const TREE_INDENT: f32 = 16.0;
const TREE_CHEVRON: f32 = 20.0;
const TREE_CHEVRON_TOUCH: f32 = 36.0;

fn row_height() -> f32 {
    crate::density::density_sized(ROW, ROW_TOUCH)
}

/// A column of a table: its title, width (fixed or filling remaining room),
/// alignment for both header and cells, sort behavior, and optional custom
/// header or cell padding.
#[must_use]
#[non_exhaustive]
pub struct TableColumn<M = ()> {
    pub title: String,
    pub width: Option<f32>,
    pub align: Align,
    /// Whether a table told of its columns being resized has the edge at
    /// the end of this one's title dragged, one of a set width.
    pub resizable: bool,
    /// When first clicked to sort, sort descending instead of ascending.
    pub sort_desc_first: bool,
    /// Whether clicking this column's header triggers sorting when the table
    /// is sortable.
    pub sortable: bool,
    /// Cell insets around the cell view; defaults to horizontal `CELL_SIDES`.
    pub cell_padding: Option<Insets>,
    /// Stretches each cell to fill the entire column width and row height
    /// with no margin, for tinted cells or sparklines.
    pub full_bleed: bool,
    header: Option<View<M>>,
}

impl<M> TableColumn<M> {
    /// A column titled `title`, filling remaining width and aligned at the start.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            width: None,
            align: Align::Start,
            resizable: false,
            sort_desc_first: false,
            sortable: true,
            cell_padding: None,
            full_bleed: false,
            header: None,
        }
    }

    /// Fixes the column to `width` logical pixels.
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = Some(width.into().0);
        self
    }

    /// Has the column take whatever width fixed columns leave.
    pub fn fill(mut self) -> Self {
        self.width = None;
        self
    }

    /// Aligns both the column's header and its cells across its width.
    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    /// Lets the user drag the column's edge when it has a fixed width and the
    /// table handles [`Table::on_resize`].
    pub fn resizable(mut self) -> Self {
        self.resizable = true;
        self
    }

    /// Sorts descending on the first click of this column's header, suited to
    /// numeric metrics such as CPU, memory, or size.
    pub fn sort_desc_first(mut self) -> Self {
        self.sort_desc_first = true;
        self
    }

    /// Sets whether this column's header can be clicked to sort.
    pub fn sortable(mut self, sortable: bool) -> Self {
        self.sortable = sortable;
        self
    }

    /// Replaces the default title label in the header with `view`, keeping the
    /// sort indicator and press handler when sortable.
    pub fn header(mut self, view: impl IntoView<M>) -> Self {
        self.header = Some(view.into());
        self
    }

    /// Sets the insets around each cell's view in this column.
    pub fn cell_padding(mut self, padding: impl Into<Insets>) -> Self {
        self.cell_padding = Some(padding.into());
        self
    }

    /// Fills the entire cell rectangle (`Align::Fill` on both axes with zero
    /// margin), suited to heat-tinted cells and inline bars.
    pub fn full_bleed(mut self) -> Self {
        self.full_bleed = true;
        self.cell_padding = Some(Insets::all(0.0));
        self
    }
}

/// Tree hierarchy metadata for a row in column 0 of a [`Table`].
#[must_use]
#[non_exhaustive]
pub struct TreeRow<M> {
    /// Nesting level (`0` for top-level rows).
    pub depth: usize,
    /// `None` for leaf rows (reserves chevron space so sibling text aligns);
    /// `Some(true)` expanded, `Some(false)` collapsed.
    pub expanded: Option<bool>,
    /// Message dispatched when the disclosure chevron is pressed or Left/Right
    /// collapses/expands the focused row.
    pub on_toggle: Option<M>,
}

impl<M> TreeRow<M> {
    /// A leaf row at `depth` with no disclosure chevron.
    pub const fn leaf(depth: usize) -> Self {
        Self {
            depth,
            expanded: None,
            on_toggle: None,
        }
    }

    /// A branch row at `depth` that can be expanded or collapsed.
    pub const fn branch(depth: usize, expanded: bool, on_toggle: M) -> Self {
        Self {
            depth,
            expanded: Some(expanded),
            on_toggle: Some(on_toggle),
        }
    }
}

/// A column of a table resized by the edge of its title: how much wider
/// than as the drag began it is to be, and whether it was let go of.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ColumnResize {
    pub column: usize,
    pub wider: f32,
    pub ended: bool,
}

impl ColumnResize {
    #[must_use]
    pub fn new(column: usize, wider: f32) -> Self {
        Self {
            column,
            wider,
            ended: false,
        }
    }

    #[must_use]
    pub fn column(mut self, column: usize) -> Self {
        self.column = column;
        self
    }

    #[must_use]
    pub fn wider(mut self, wider: f32) -> Self {
        self.wider = wider;
        self
    }

    #[must_use]
    pub fn ended(mut self, ended: bool) -> Self {
        self.ended = ended;
        self
    }
}

/// The column a table is sorted by, and which way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sorted {
    pub column: usize,
    pub ascending: bool,
}

#[derive(Clone, Copy)]
struct CellSpec {
    width: Option<f32>,
    align: Align,
    padding: Insets,
    full_bleed: bool,
}

/// Rows under the titles of columns, from [`table()`].
#[must_use]
pub struct Table<M> {
    shell: View<M>,
    columns: Vec<TableColumn<M>>,
    rows: usize,
    sorted: Option<(Option<Sorted>, SortHandler<M>)>,
    pressed: Option<RowPress<M>>,
    chosen: Option<RowChosen>,
    tree: Option<RowTree<M>>,
    cell: Rc<dyn Fn(usize, usize) -> View<M>>,
    each_row: Option<EachRow<M>>,
    body: Vec<BodyChange<M>>,
    scroller: Vec<ScrollChange<M>>,
    step_at: Option<usize>,
    row: f32,
    washed: bool,
    fill_min_width: Option<f32>,
    resized: Option<Resized<M>>,
    scroll_insets: (f32, f32),
}

type SortHandler<M> = Box<dyn Fn(Sorted) -> M>;
type RowPress<M> = Rc<dyn Fn(usize, Modifiers) -> M>;
type RowChosen = Rc<dyn Fn(usize) -> bool>;
type RowTree<M> = Rc<dyn Fn(usize) -> TreeRow<M>>;
type Resized<M> = Rc<dyn Fn(ColumnResize) -> M>;
type EachRow<M> = Rc<dyn Fn(usize, View<M>) -> View<M>>;
type BodyChange<M> = Box<dyn FnOnce(LazyGrid<M>) -> LazyGrid<M>>;
type ScrollChange<M> = Box<dyn FnOnce(Scroll<M>) -> Scroll<M>>;

/// `rows` rows under the titles of `columns`, the cell of each row and
/// column made by `cell` only as it comes into sight, in a view that
/// scrolls them. Configure sorting, selection, row presses, resizing, and
/// tree hierarchy with the builder methods on [`Table`].
#[track_caller]
pub fn table<M: 'static, W: IntoView<M>>(
    columns: impl IntoIterator<Item = TableColumn<M>>,
    rows: usize,
    cell: impl Fn(usize, usize) -> W + 'static,
) -> Table<M> {
    let mut shell: View<M> = crate::column(Vec::<View<M>>::new())
        .spacing(2.0)
        .role(Role::List)
        .into();
    shell.site = Location::caller();
    Table {
        shell,
        columns: columns.into_iter().collect(),
        rows,
        sorted: None,
        pressed: None,
        chosen: None,
        tree: None,
        cell: Rc::new(move |r, c| cell(r, c).into()),
        each_row: None,
        body: Vec::new(),
        scroller: Vec::new(),
        step_at: None,
        row: row_height(),
        washed: false,
        fill_min_width: None,
        resized: None,
        scroll_insets: (0.0, 0.0),
    }
}

impl<M: 'static> Table<M> {
    /// Makes sortable column headers clickable, showing the active sort arrow
    /// for `sorted` and telling what `on_sort` makes of the next sort state.
    pub fn sorted(self, sorted: Option<Sorted>, on_sort: impl Fn(Sorted) -> M + 'static) -> Self {
        Self {
            sorted: Some((sorted, Box::new(on_sort))),
            ..self
        }
    }

    /// Tells what `pressed` makes of a pressed row's index and the modifiers
    /// held.
    pub fn on_press(self, pressed: impl Fn(usize, Modifiers) -> M + 'static) -> Self {
        Self {
            pressed: Some(Rc::new(pressed)),
            ..self
        }
    }

    /// Highlights rows where `chosen` returns true.
    pub fn row_selected(self, chosen: impl Fn(usize) -> bool + 'static) -> Self {
        Self {
            chosen: Some(Rc::new(chosen)),
            ..self
        }
    }

    /// Highlights every row marked chosen in `selection`.
    pub fn selection(self, selection: &Selection) -> Self {
        let selection = selection.clone();
        self.row_selected(move |at| selection.is_chosen(at))
    }

    /// Renders column 0 as a tree hierarchy with depth indentation, disclosure
    /// chevrons, and Left/Right keyboard collapse/expand when [`Table::on_step`]
    /// is active.
    pub fn tree(self, row: impl Fn(usize) -> TreeRow<M> + 'static) -> Self {
        Self {
            tree: Some(Rc::new(row)),
            ..self
        }
    }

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
    pub fn row_height(self, height: impl Into<Length>) -> Self {
        Self {
            row: height.into().0.max(row_height()),
            ..self
        }
    }

    /// `spacing` between its rows.
    pub fn row_spacing(self, spacing: impl Into<Length>) -> Self {
        let spacing = spacing.into().0;
        self.body(move |rows| rows.spacing(spacing))
    }

    /// Its rows chosen washed in the accent's soft tint, as
    /// [`WidgetLook::washed_item`] has them, for files and other items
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
    pub fn fill_min_width(self, least: impl Into<Length>) -> Self {
        Self {
            fill_min_width: Some(least.into().0),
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
        mut self,
        at: Option<usize>,
        stepped: impl Fn(usize, Modifiers) -> M + 'static,
    ) -> Self {
        self.step_at = at;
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

    /// Tells what `scrolled` makes of the table scroll position and bounds
    /// whenever scrolling settles or moves.
    pub fn on_scrolled_bounds(self, scrolled: impl Fn(ScrollBounds) -> M + 'static) -> Self {
        self.scroll_body(move |s| s.on_scrolled_bounds(scrolled))
    }

    /// Tells `pulled` when the table is pulled past its top edge by at least `at`.
    pub fn on_pulled(self, at: f32, pulled: M) -> Self {
        self.scroll_body(move |s| s.on_pulled(at, pulled))
    }

    /// Scrolls smoothly to `offset` each time `generation` changes.
    pub fn scroll_to(self, offset: f32, generation: impl Hash + 'static) -> Self {
        self.scroll_body(move |s| s.scroll_to(offset, generation))
    }

    /// Takes the keyboard's focus as it is first shown.
    pub fn autofocus(self) -> Self {
        self.body(WidgetInput::autofocus)
    }

    /// Keeps table rows clear of `top` and `bottom` floating chrome, aligning
    /// the scrollbar ends and top fade to those insets.
    pub fn scroll_insets(mut self, top: impl Into<Length>, bottom: impl Into<Length>) -> Self {
        self.scroll_insets = (top.into().0, bottom.into().0);
        self
    }

    fn body(mut self, change: impl FnOnce(LazyGrid<M>) -> LazyGrid<M> + 'static) -> Self {
        self.body.push(Box::new(change));
        self
    }

    fn scroll_body(mut self, change: impl FnOnce(Scroll<M>) -> Scroll<M> + 'static) -> Self {
        self.scroller.push(Box::new(change));
        self
    }
}

fn header_cell<M: 'static>(
    at: usize,
    column: TableColumn<M>,
    sorted: Option<&(Option<Sorted>, SortHandler<M>)>,
) -> View<M> {
    let by_it = sorted
        .and_then(|(current, _)| *current)
        .filter(|current| current.column == at);
    let arrow = by_it.map(|current| {
        icon("pan-down-symbolic", ARROW)
            .align(Align::Center, Align::Center)
            .turn(if current.ascending { 180.0 } else { 0.0 })
            .animate(Spring::QUICK)
            .key("sort-arrow")
    });
    let face = column.header.unwrap_or_else(|| {
        label(column.title.clone())
            .font(Font::HEADING)
            .ellipsize()
            .align(column.align, Align::Center)
            .into()
    });
    let content = if column.align == Align::End {
        crate::row![..arrow, face]
    } else {
        crate::row![face, ..arrow]
    }
    .spacing(4.0)
    .min_size(0.0, row_height())
    .align(column.align, Align::Center);
    let cell = sized(content.into(), column.width, Insets::x(CELL_SIDES))
        .accessible_name(column.title)
        .key(at);
    if column.sortable
        && let Some((_, on_sort)) = sorted
    {
        let next = Sorted {
            column: at,
            ascending: by_it.map_or(!column.sort_desc_first, |current| !current.ascending),
        };
        cell.radius(crate::preferences::SIDEBAR_ITEM_RADIUS)
            .hover_background(Paint::Foreground(0.06))
            .pressed_background(Paint::Foreground(0.12))
            .color_transition(Spring::QUICK)
            .on_press(on_sort(next))
            .accessible_description(tr!("sort"))
    } else {
        cell
    }
}

fn tree_cell<M: 'static>(content: View<M>, info: TreeRow<M>) -> View<M> {
    let indent = (info.depth > 0).then(|| empty().min_size(info.depth as f32 * TREE_INDENT, 0.0));
    let chevron_size = crate::density::density_sized(TREE_CHEVRON, TREE_CHEVRON_TOUCH);
    let chevron: View<M> = match info.expanded {
        Some(open) => {
            let button = crate::overlay![
                icon("go-next-symbolic", 12.0)
                    .align(Align::Center, Align::Center)
                    .turn(if open { 90.0 } else { 0.0 })
                    .animate(Spring::QUICK)
                    .key("chevron")
            ]
            .min_size(chevron_size, chevron_size)
            .radius(6.0)
            .hover_background(Paint::Foreground(0.08))
            .pressed_background(Paint::Foreground(0.16))
            .color_transition(Spring::QUICK)
            .press_scale()
            .align(Align::Center, Align::Center)
            .role(Role::Button)
            .accessible_name(if open { tr!("collapse") } else { tr!("expand") })
            .expanded(open);
            match info.on_toggle {
                Some(message) => button.on_press(message).into(),
                None => button.into(),
            }
        }
        None => empty().min_size(chevron_size, chevron_size),
    };
    crate::row![..indent, chevron, content.expand_width()]
        .spacing(4.0)
        .align(Align::Fill, Align::Center)
        .into()
}

impl<M: 'static> From<Table<M>> for View<M> {
    fn from(table: Table<M>) -> Self {
        let Table {
            mut shell,
            columns,
            rows: row_count,
            sorted,
            pressed,
            chosen,
            tree,
            cell,
            each_row,
            body,
            scroller: scroll_changes,
            step_at,
            row: height,
            washed,
            fill_min_width,
            resized,
            scroll_insets,
        } = table;
        let cells: Rc<[CellSpec]> = columns
            .iter()
            .map(|column| CellSpec {
                width: column.width,
                align: column.align,
                padding: column.cell_padding.unwrap_or(Insets::x(CELL_SIDES)),
                full_bleed: column.full_bleed,
            })
            .collect();
        let widths: Rc<[Option<f32>]> = cells.iter().map(|spec| spec.width).collect();
        let header = table_header(
            columns,
            sorted.as_ref(),
            resized.as_ref(),
            &widths,
            fill_min_width,
        );
        let tree_for_keys = tree.clone();
        let rows = lazy_grid(1, row_count, (0.0, height), move |at| {
            let row_cells = table_row_cells(
                at,
                &cells,
                &widths,
                fill_min_width,
                cell.as_ref(),
                tree.as_deref(),
            );
            let is_chosen = chosen.as_ref().is_some_and(|chosen| chosen(at));
            let mut row = crate::overlay![row_cells]
                .radius(crate::preferences::SIDEBAR_ITEM_RADIUS)
                .color_transition(Spring::QUICK)
                .role(Role::ListItem)
                .selected(is_chosen);
            if let Some(pressed) = &pressed {
                let pressed = Rc::clone(pressed);
                row = row
                    .hover_background(Paint::Foreground(0.06))
                    .pressed_background(Paint::Foreground(0.12))
                    .on_press_with(move |keys| pressed(at, keys));
            }
            let row: View<M> = row.into();
            let row = if washed {
                row.washed_item(is_chosen)
            } else {
                row.list_item(is_chosen)
            };
            match &each_row {
                Some(each_row) => each_row(at, row),
                None => row,
            }
        })
        .fit_columns(1, 1);
        let mut rows = body.into_iter().fold(rows, |rows, change| change(rows));
        if let (Some(at), Some(tree)) = (step_at.filter(|&at| at < row_count), tree_for_keys) {
            rows = attach_tree_step_keys(rows, at, tree);
        }
        let rows = rows.margin(Insets::x(crate::preferences::SIDEBAR_SIDES));
        let scroller = if scroll_insets == (0.0, 0.0) {
            scroll(Axis::Down, rows)
        } else {
            scroll(Axis::Down, rows).scroll_insets(scroll_insets.0, scroll_insets.1)
        };
        let scroller = scroll_changes
            .into_iter()
            .fold(scroller, |scroller, change| change(scroller));
        if let Kind::Boxed(boxed) = &mut shell.kind {
            boxed.children = vec![header, scroller.expand().into()];
        }
        shell
    }
}

fn table_header<M: 'static>(
    columns: Vec<TableColumn<M>>,
    sorted: Option<&(Option<Sorted>, SortHandler<M>)>,
    resized: Option<&Resized<M>>,
    widths: &[Option<f32>],
    fill_min_width: Option<f32>,
) -> View<M> {
    let resizable: Vec<bool> = columns
        .iter()
        .map(|column| column.resizable && column.width.is_some())
        .collect();
    let fill = widths.iter().position(Option::is_none);
    let header = crate::row(columns.into_iter().enumerate().map(|(at, column)| {
        let title = header_cell(at, column, sorted);
        let title = match resized {
            Some(resized) if resizable[at] => {
                let after_fill = fill.is_some_and(|fill| at > fill);
                edged(title, at, after_fill, Rc::clone(resized))
            }
            _ => title,
        };
        giving_way(title, at, widths, fill_min_width)
    }))
    .role(Role::Group);
    let header = if fill_min_width.is_some() {
        header.leave_out_overflow()
    } else {
        header
    };
    header
        .margin(Insets::x(crate::preferences::SIDEBAR_SIDES))
        .into()
}

fn table_row_cells<M: 'static>(
    at: usize,
    cells: &[CellSpec],
    widths: &[Option<f32>],
    fill_min_width: Option<f32>,
    cell: &dyn Fn(usize, usize) -> View<M>,
    tree: Option<&dyn Fn(usize) -> TreeRow<M>>,
) -> View<M> {
    let row_cells = cells.iter().enumerate().map(|(column, spec)| {
        let (align_x, align_y) = if spec.full_bleed {
            (Align::Fill, Align::Fill)
        } else {
            (spec.align, Align::Center)
        };
        let mut content = cell(at, column).align(align_x, align_y);
        if column == 0
            && let Some(tree) = tree
        {
            content = tree_cell(content, tree(at));
        }
        let cell = sized(content, spec.width, spec.padding);
        giving_way(cell, column, widths, fill_min_width)
    });
    let row_cells = crate::row(row_cells);
    if fill_min_width.is_some() {
        row_cells.leave_out_overflow().into()
    } else {
        row_cells.into()
    }
}

fn attach_tree_step_keys<M: 'static>(
    rows: LazyGrid<M>,
    at: usize,
    tree: RowTree<M>,
) -> LazyGrid<M> {
    rows.on_key(move |keystroke| {
        if !keystroke.pressed
            || keystroke.modifiers.control
            || keystroke.modifiers.alt
            || keystroke.modifiers.logo
        {
            return None;
        }
        let want_open = match keystroke.keysym {
            Keysym::Right | Keysym::KP_Right => Some(true),
            Keysym::Left | Keysym::KP_Left => Some(false),
            _ => None,
        }?;
        let info = tree(at);
        if info.expanded == Some(!want_open) {
            info.on_toggle
        } else {
            None
        }
    })
}

impl<M: 'static> IntoView<M> for Table<M> {}

impl<M: 'static> Widget for Table<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            shell: change(self.shell),
            ..self
        }
    }
}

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
        .min_size(crate::density::density_sized(EDGE, EDGE_TOUCH), 0.0)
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

/// `view` with `padding` around it, in a cell as wide as `width`, or taking
/// what is left when none.
#[track_caller]
fn sized<M>(view: View<M>, width: Option<f32>, padding: Insets) -> View<M> {
    let inner = if padding == Insets::default() {
        view
    } else {
        view.margin(padding)
    };
    let cell = crate::overlay![inner];
    match width {
        Some(width) => cell.min_size(width, 0.0).max_width(width).into(),
        None => cell.expand_width().into(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::{ColumnResize, Sorted, TableColumn, TreeRow, table};
    use crate::{
        Selection, WidgetLook,
        draw::drawn,
        focus::Focus,
        input::Fingers,
        seat::Input,
        tree::Node,
        view::{Align, Finger, Keystroke, Keysym, Modifiers, empty, label},
    };
    use meridian_text::Typesetter;

    fn shown(node: &Node<()>) -> (Vec<bool>, Vec<bool>) {
        let showing = |row: &Node<()>| row.children.iter().map(|cell| !cell.left_out).collect();
        let header = &node.children[0];
        let first_row = &node.children[1].children[0].children[0].children[0];
        (showing(header), showing(first_row))
    }

    #[test]
    fn an_edge_of_a_column_s_title_is_dragged_to_resize_it() {
        let columns = [
            TableColumn::new("Name"),
            TableColumn::new("Size")
                .width(80.0)
                .align(Align::End)
                .resizable(),
        ];
        let view = table(columns, 3, |_, _| empty()).on_resize(Some);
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
            drag(218.0, 188.0),
            [resize(30.0, false), resize(30.0, true)],
            "by its start, after the column taking what is left"
        );
        assert_eq!(drag(250.0, 220.0), [], "only by the edge");
        assert_eq!(drag(210.0, 180.0), [], "only of a resizable column");
    }

    #[test]
    fn columns_leave_from_the_end_while_the_one_taking_what_is_left_is_short() {
        let laid = |width| {
            let columns = [
                TableColumn::new("Name"),
                TableColumn::new("Size").width(80.0),
                TableColumn::new("Type").width(100.0),
            ];
            let view = table(columns, 3, |_, _| empty()).fill_min_width(220.0);
            shown(&drawn(view, width, 300.0))
        };
        let all = vec![true, true, true];
        assert_eq!(laid(412.0), (all.clone(), all));
        let two = vec![true, true, false];
        assert_eq!(laid(411.0), (two.clone(), two), "the last first");
        let one = vec![true, false, false];
        assert_eq!(laid(311.0), (one.clone(), one));
    }

    #[test]
    fn sort_desc_first_end_header_and_full_bleed_cells() {
        let columns = [
            TableColumn::new("Name"),
            TableColumn::new("CPU")
                .width(100.0)
                .align(Align::End)
                .sort_desc_first()
                .full_bleed(),
        ];
        let mut selection = Selection::default();
        selection.press(1, Modifiers::default());
        let view = table(columns, 2, |row, col| {
            if col == 1 {
                empty().background([1.0, 0.0, 0.0, 0.2])
            } else {
                label(format!("proc-{row}")).into()
            }
        })
        .sorted(None, Some)
        .selection(&selection);
        let mut root = drawn(view, 300.0, 200.0);

        // Full-bleed cell fills the entire 100x36 cell with zero horizontal margin.
        let first_row = &root.children[1].children[0].children[0].children[0];
        let cpu_cell = &first_row.children[1];
        let heat = &cpu_cell.children[0];
        assert!(heat.place.x.abs() < 0.01);
        assert!(heat.place.y.abs() < 0.01);
        assert!((heat.place.width - 100.0).abs() < 0.01);
        assert!((heat.place.height - 36.0).abs() < 0.01);

        // Clicking CPU header first sorts descending.
        let mut fingers = Fingers::default();
        let now = Instant::now();
        let mut told = Vec::new();
        for input in [
            Input::Down {
                by: Finger::Pointer,
                x: 250.0,
                y: 18.0,
                keys: Modifiers::default(),
            },
            Input::Up {
                by: Finger::Pointer,
            },
        ] {
            fingers.take(&mut root, &input, now, now, &mut told, &mut Vec::new());
        }
        assert_eq!(
            told.into_iter().flatten().collect::<Vec<_>>(),
            [Sorted {
                column: 1,
                ascending: false,
            }]
        );
    }

    #[test]
    fn tree_rows_indent_toggle_via_chevron_and_arrow_keys() {
        #[derive(Debug, Clone, PartialEq, Eq)]
        enum Msg {
            Step(usize),
            Press(usize),
            Toggle(usize),
        }
        let make = |expanded: bool| {
            table([TableColumn::new("Process")], 2, |row, _| {
                label(if row == 0 { "systemd" } else { "child" })
            })
            .on_press(|row, _| Msg::Press(row))
            .on_step(Some(0), |row, _| Msg::Step(row))
            .tree(move |row| {
                if row == 0 {
                    TreeRow::branch(0, expanded, Msg::Toggle(0))
                } else {
                    TreeRow::leaf(1)
                }
            })
            .autofocus()
        };

        // Clicking the chevron toggles the branch without firing row Press.
        let mut root = drawn(make(false), 300.0, 200.0);
        let mut fingers = Fingers::default();
        let now = Instant::now();
        let mut told = Vec::new();
        for input in [
            Input::Down {
                by: Finger::Pointer,
                x: 16.0,
                y: 56.0,
                keys: Modifiers::default(),
            },
            Input::Up {
                by: Finger::Pointer,
            },
        ] {
            fingers.take(&mut root, &input, now, now, &mut told, &mut Vec::new());
        }
        assert_eq!(told, [Msg::Toggle(0)]);

        // Right expands a collapsed focused row; Left does nothing while collapsed.
        let mut typesetter = Typesetter::default();
        let mut focus = Focus::default();
        root.arrived();
        let mut press_key = |focus: &mut Focus, root: &mut Node<Msg>, keysym| {
            let mut out = Vec::new();
            focus.key(
                root,
                &Keystroke {
                    keysym,
                    plain: keysym,
                    text: String::new(),
                    modifiers: Modifiers::default(),
                    pressed: true,
                    repeat: false,
                    keycode: 0,
                    latin_keysym: None,
                },
                &mut typesetter,
                &mut out,
            );
            out
        };
        assert_eq!(press_key(&mut focus, &mut root, Keysym::Left), []);
        assert_eq!(
            press_key(&mut focus, &mut root, Keysym::Right),
            [Msg::Toggle(0)]
        );
        assert_eq!(
            press_key(&mut focus, &mut root, Keysym::Down),
            [Msg::Step(1)]
        );

        // When expanded, Left collapses and Right does nothing.
        let mut open_root = drawn(make(true), 300.0, 200.0);
        let mut open_focus = Focus::default();
        open_root.arrived();
        assert_eq!(
            press_key(&mut open_focus, &mut open_root, Keysym::Right),
            []
        );
        assert_eq!(
            press_key(&mut open_focus, &mut open_root, Keysym::Left),
            [Msg::Toggle(0)]
        );
    }

    fn send_key<M: Clone>(focus: &mut Focus, root: &mut Node<M>, keysym: Keysym) -> Vec<M> {
        let mut typesetter = Typesetter::default();
        let mut out = Vec::new();
        focus.key(
            root,
            &Keystroke {
                keysym,
                plain: keysym,
                text: String::new(),
                modifiers: Modifiers::default(),
                pressed: true,
                repeat: false,
                keycode: 0,
                latin_keysym: None,
            },
            &mut typesetter,
            &mut out,
        );
        out
    }

    #[test]
    fn stale_step_index_does_not_call_tree_callback_on_arrow_keys() {
        #[derive(Debug, Clone, PartialEq, Eq)]
        enum Msg {
            Step(usize),
            Toggle(usize),
        }
        let check = |count: usize, step_at: usize| {
            let items: Vec<&str> = vec!["row"; count];
            let items_for_tree = items.clone();
            let view = table([TableColumn::new("Process")], count, move |row, _| {
                label(items[row])
            })
            .on_step(Some(step_at), |row, _| Msg::Step(row))
            .tree(move |row| {
                let len = items_for_tree[row].len();
                TreeRow::branch(0, false, Msg::Toggle(len))
            })
            .autofocus();
            let mut root = drawn(view, 300.0, 200.0);
            let mut focus = Focus::default();
            root.arrived();
            for keysym in [
                Keysym::Right,
                Keysym::Left,
                Keysym::KP_Right,
                Keysym::KP_Left,
            ] {
                assert_eq!(send_key(&mut focus, &mut root, keysym), []);
            }
        };

        check(1, 3);
        check(0, 0);
    }

    #[test]
    fn touch_density_enlarges_rows_resize_edges_and_tree_chevrons() {
        let pointer_view = table([TableColumn::<()>::new("Name")], 1, |_, _| empty());
        let pointer_root = drawn(pointer_view, 320.0, 200.0);
        let pointer_row = &pointer_root.children[1].children[0].children[0].children[0];
        assert!((pointer_row.place.height - super::ROW).abs() < 0.01);

        crate::density::with_touch(true, || {
            let columns = [
                TableColumn::new("Name"),
                TableColumn::new("Size").width(100.0).resizable(),
            ];
            let view = table(columns, 1, |_, _| empty().background([1.0, 0.0, 0.0, 1.0]))
                .tree(|_| TreeRow::branch(0, false, Some(0)))
                .on_resize(|r| Some(r.column));
            let mut root = drawn(view, 320.0, 200.0);

            let first_row = &root.children[1].children[0].children[0].children[0];
            assert!((first_row.place.height - super::ROW_TOUCH).abs() < 0.01);

            let chevron = &first_row.children[0].children[0].children[0];
            assert!((chevron.layout.least[0] - super::TREE_CHEVRON_TOUCH).abs() < 0.01);
            assert!((chevron.layout.least[1] - super::TREE_CHEVRON_TOUCH).abs() < 0.01);

            // Touch resize edge is 16 px wide from x = 214.0 (start of column 1).
            let mut fingers = Fingers::default();
            let now = Instant::now();
            let mut told = Vec::new();
            let by = Finger::Touch(0);
            let keys = Modifiers::default();
            for input in [
                Input::Down {
                    by,
                    x: 226.0,
                    y: 20.0,
                    keys,
                },
                Input::Moved {
                    by,
                    x: 200.0,
                    y: 20.0,
                },
                Input::Up { by },
            ] {
                fingers.take(&mut root, &input, now, now, &mut told, &mut Vec::new());
            }
            assert!(
                told.into_iter().flatten().any(|col| col == 1),
                "touch drag inside the 16 px resize edge should resize column 1"
            );
        });
    }

    #[test]
    fn table_rows_and_header_keep_horizontal_clearance_and_stay_aligned() {
        let columns = [
            TableColumn::new("Name"),
            TableColumn::new("Size").width(80.0).align(Align::End),
            TableColumn::new("Kind").width(100.0),
        ];
        let view = table(columns, 2, |_, _| empty::<()>());
        let width = 360.0;
        let root = drawn(view, width, 200.0);
        let inset = crate::preferences::SIDEBAR_SIDES;

        let header = &root.children[0];
        let scroller = &root.children[1];
        let rows = &scroller.children[0];
        let first_row = &rows.children[0];
        let row_cells = &first_row.children[0];

        assert!((scroller.place.x).abs() < 0.01);
        assert!((scroller.place.width - width).abs() < 0.01);

        let row_x = scroller.place.x + rows.place.x + first_row.place.x;
        assert!(
            (row_x - inset).abs() < 0.01,
            "row must start at horizontal inset {inset}, got {row_x}"
        );
        assert!(
            (first_row.place.width - (width - 2.0 * inset)).abs() < 0.01,
            "row width must leave {inset} px clearance on both sides, got {}",
            first_row.place.width
        );
        assert!((header.place.x - row_x).abs() < 0.01);
        assert!((header.place.width - first_row.place.width).abs() < 0.01);

        for col in 0..3 {
            let header_col = &header.children[col];
            let cell_col = &row_cells.children[col];
            let header_x = header.place.x + header_col.place.x;
            let cell_x = row_x + row_cells.place.x + cell_col.place.x;
            assert!((header_x - cell_x).abs() < 0.01);
            assert!((header_col.place.width - cell_col.place.width).abs() < 0.01);
        }
    }

    #[test]
    fn tree_table_chevrons_expose_accessible_name_and_expanded_state() {
        use crate::access::{self, Role};

        let view = table([TableColumn::new("Name")], 2, |row, _| {
            crate::view::label(format!("Row {row}"))
        })
        .tree(|row| TreeRow {
            depth: 0,
            expanded: Some(row == 1),
            on_toggle: Some(row),
        });
        let root = drawn(view, 320.0, 200.0);
        let tree = access::tree(&root, (Role::Window, ""), None, &[]);
        let chevrons: Vec<_> = tree
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == accesskit::Role::Button)
            .map(|(_, node)| node)
            .collect();
        assert_eq!(chevrons.len(), 2, "two tree disclosure chevrons");
        assert!(
            chevrons[0].label().is_some_and(|s| !s.is_empty()),
            "collapsed chevron must expose an accessible name"
        );
        assert!(
            chevrons[1].label().is_some_and(|s| !s.is_empty()),
            "expanded chevron must expose an accessible name"
        );
        assert_ne!(
            chevrons[0].label(),
            chevrons[1].label(),
            "collapsed and expanded chevrons should use distinct names"
        );
        assert_eq!(chevrons[0].is_expanded(), Some(false));
        assert_eq!(chevrons[1].is_expanded(), Some(true));
    }
}
