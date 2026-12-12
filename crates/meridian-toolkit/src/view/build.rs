//! The views and widgets a component is described with.

use std::{hash::Hash, panic::Location, path::PathBuf, rc::Rc};

use meridian_style::Style;
use meridian_text::Font;

use super::{
    Axis, Boxed, Columns, Entry, FormPart, Grid, HandlerBox, Icon, IntoView, Kept, Key, Kind,
    Label, Layout, LazyGrid, LazyList, Length, LookBox, Path, Pictured, Segment, Stack, Trace,
    View, Widget, WidgetLayout, Wrap,
};
use crate::{
    entry::Secret,
    image::{FrameSink, Image},
    widgets,
};

#[track_caller]
pub(crate) fn view<M>(kind: Kind<M>) -> View<M> {
    View {
        key: None,
        site: Location::caller(),
        styling: Vec::new(),
        kind,
        layout: Layout::default(),
        look: LookBox::default(),
        handlers: HandlerBox::default(),
        popover: None,
        popover_options: None,
        alternate: None,
    }
}

#[track_caller]
fn boxed<M>(axis: Axis, children: impl IntoIterator<Item = impl IntoView<M>>) -> View<M> {
    view(Kind::Boxed(Boxed {
        axis,
        spacing: 0.0,
        homogeneous: false,
        children: children.into_iter().map(Into::into).collect(),
    }))
}

/// `children` side by side. [`crate::row!`] takes widgets of any kinds.
#[doc(alias = "horizontal")]
#[track_caller]
pub fn row<M>(children: impl IntoIterator<Item = impl IntoView<M>>) -> widgets::Row<M> {
    widgets::Row(boxed(Axis::Across, children))
}

/// `children` one under the other. [`crate::col!`] and [`crate::column!`] take
/// widgets of any kinds.
#[doc(alias = "vertical")]
#[track_caller]
pub fn column<M>(children: impl IntoIterator<Item = impl IntoView<M>>) -> widgets::Column<M> {
    widgets::Column(boxed(Axis::Down, children))
}

/// `start` and `end` at either end and `middle` between them, in the
/// middle while that leaves them their room, moved aside where it would
/// not; short of room for all three, the ends give it up first, down to
/// the least they take, then the middle, past its own least.
#[track_caller]
pub fn centered_row<M>(
    start: impl IntoView<M>,
    middle: impl IntoView<M>,
    end: impl IntoView<M>,
) -> View<M> {
    view(Kind::Centred(vec![start.into(), middle.into(), end.into()]))
}

#[track_caller]
pub(crate) fn form<M>(most: f32, content: impl IntoView<M>) -> View<M> {
    view(Kind::Form(FormPart::Form { most }, vec![content.into()]))
}

#[track_caller]
pub(crate) fn form_row<M>(
    title: impl IntoView<M>,
    control: impl IntoView<M>,
    subtitle: Option<View<M>>,
) -> View<M> {
    let parts = [title.into(), control.into()].into_iter().chain(subtitle);
    view(Kind::Form(FormPart::Row, parts.collect()))
}

/// `children` over each other, the last on top. [`crate::overlay!`] takes
/// widgets of any kinds.
#[doc(alias = "layers")]
#[track_caller]
pub fn overlay<M>(children: impl IntoIterator<Item = impl IntoView<M>>) -> widgets::Overlay<M> {
    widgets::Overlay(view(Kind::Overlay(
        children.into_iter().map(Into::into).collect(),
    )))
}

/// A line of `text` in the default font.
#[track_caller]
pub fn label<M>(text: impl Into<String>) -> widgets::Label<M> {
    widgets::Label(view(Kind::Label(Box::new(Label {
        text: text.into(),
        font: Font::BODY,
        color: None,
        ellipsize: false,
        in_middle: false,
        wrap: false,
        centred: false,
        lines: None,
        whole_words: false,
        fitting: None,
        widest: None,
        links: Vec::new(),
        spans: Vec::new(),
        selectable: false,
    }))))
}

/// A text field holding `text`, edited by keys and the pointer.
///
/// Borrows `text` as `&str` because callers usually pass a string field from
/// component state on every rebuild.
#[doc(alias = "text_field")]
#[doc(alias = "input")]
#[doc(alias = "textbox")]
#[track_caller]
pub fn entry<M>(text: &str) -> widgets::Entry<M> {
    widgets::Entry::new(view(Kind::Entry(Box::new(Entry {
        text: Secret::from(text),
        secret: false,
        revealed: false,
        owned_reveal: false,
        read_only: false,
        natural_width: false,
        placeholder: String::new(),
        digits: false,
        font: Font::BODY,
        color: None,
        centred: false,
        lines: false,
        submit_on_enter: false,
        kept: false,
        completion: String::new(),
        focus_selects: None,
        line_numbers: false,
        highlights: Vec::new(),
        active_highlight: None,
        spans: Vec::new(),
    }))))
}

/// A text field holding the secret `text`, a password: it shows a dot for
/// each character, and what it holds is wiped as it goes.
#[doc(alias = "secret_input")]
#[track_caller]
pub fn password_entry<M>(text: &Secret) -> widgets::Entry<M> {
    widgets::Entry::new(view(Kind::Entry(Box::new(Entry {
        text: text.clone(),
        secret: true,
        revealed: false,
        owned_reveal: false,
        read_only: false,
        natural_width: false,
        placeholder: String::new(),
        digits: false,
        font: Font::BODY,
        color: None,
        centred: false,
        lines: false,
        submit_on_enter: false,
        kept: false,
        completion: String::new(),
        focus_selects: None,
        line_numbers: false,
        highlights: Vec::new(),
        active_highlight: None,
        spans: Vec::new(),
    }))))
}

/// `children` in a grid, each in the cell it is put in.
#[track_caller]
pub fn grid<M>(children: impl IntoIterator<Item = impl IntoView<M>>) -> widgets::Grid<M> {
    widgets::Grid(view(Kind::Grid(Box::new(Grid {
        spacing: [0.0; 2],
        homogeneous: [false; 2],
        children: children.into_iter().map(Into::into).collect(),
    }))))
}

/// `children` in `count` columns all as wide, each in turn under the
/// shortest, so that the columns end about as low.
#[track_caller]
pub fn columns<M>(
    count: usize,
    children: impl IntoIterator<Item = impl IntoView<M>>,
) -> widgets::Columns<M> {
    widgets::Columns(view(Kind::Columns(Box::new(Columns {
        count: count.max(1),
        spacing: [0.0; 2],
        children: children.into_iter().map(Into::into).collect(),
    }))))
}

/// `children` flowed across lines, wrapping to the next line when out of
/// width, or fitted into responsive columns when [`widgets::WrapBox::item_width`]
/// is set. [`crate::wrap_box!`] takes widgets of any kinds.
#[doc(alias = "flow")]
#[doc(alias = "flex_wrap")]
#[track_caller]
pub fn wrap_box<M>(children: impl IntoIterator<Item = impl IntoView<M>>) -> widgets::WrapBox<M> {
    widgets::WrapBox(view(Kind::Wrap(Box::new(Wrap {
        spacing: [0.0; 2],
        item_width: None,
        children: children.into_iter().map(Into::into).collect(),
    }))))
}

/// The view `build` makes of `of`, made again only when `of` is no
/// longer equal to what it was last made of; else what is shown of it is
/// kept as it was. `build` is a function pointer instead of a closure so
/// nothing but `of` can change what it makes.
#[track_caller]
pub fn memo<M: 'static, D: PartialEq + 'static>(of: D, build: fn(&D) -> View<M>) -> View<M> {
    view(Kind::Kept(Box::new(Kept { of, build })))
}

/// The view `make` makes in the style of the surface it shows on, for
/// what a paint cannot follow: a symbol or a shape that differ between
/// light and dark, or with glass and without. It shows as an overlay of
/// that view.
#[track_caller]
pub fn with_style<M, W: IntoView<M>>(make: impl FnOnce(&Style) -> W + 'static) -> View<M> {
    view(Kind::Styled(Box::new(move |style| make(style).into())))
}

/// The one of `children` keyed `shown`.
#[track_caller]
pub fn stack<M>(
    shown: impl Hash,
    children: impl IntoIterator<Item = impl IntoView<M>>,
) -> widgets::Stack<M> {
    widgets::Stack(view(Kind::Stack(Box::new(Stack {
        shown: Key::of(shown),
        narrow: None,
        fits: false,
        owned: false,
        size_to_active: false,
        crossfade: None,
        slide: None,
        children: children.into_iter().map(Into::into).collect(),
    }))))
}

#[track_caller]
pub(crate) fn owned_stack<M>(
    shown: impl Hash,
    children: impl IntoIterator<Item = impl IntoView<M>>,
) -> widgets::Stack<M> {
    widgets::Stack(view(Kind::Stack(Box::new(Stack {
        shown: Key::of(shown),
        narrow: None,
        fits: false,
        owned: true,
        size_to_active: true,
        crossfade: None,
        slide: None,
        children: children.into_iter().map(Into::into).collect(),
    }))))
}

#[track_caller]
pub(crate) fn owned_tabs_stack<M>(
    shown: impl Hash,
    children: impl IntoIterator<Item = impl IntoView<M>>,
) -> widgets::Stack<M> {
    widgets::Stack(view(Kind::Stack(Box::new(Stack {
        shown: Key::of(shown),
        narrow: None,
        fits: false,
        owned: true,
        size_to_active: false,
        crossfade: None,
        slide: None,
        children: children.into_iter().map(Into::into).collect(),
    }))))
}

/// The first of `children` that fits across the room it is given, else
/// the last: the same content told more briefly as the room runs short.
#[track_caller]
pub fn first_fitting<M>(children: impl IntoIterator<Item = impl IntoView<M>>) -> View<M> {
    view(Kind::Stack(Box::new(Stack {
        shown: Key::of(0_usize),
        narrow: None,
        fits: true,
        owned: false,
        size_to_active: false,
        crossfade: None,
        slide: None,
        children: children
            .into_iter()
            .enumerate()
            .map(|(at, child)| child.into().key(at))
            .collect(),
    })))
}

/// `narrow` while the surface it shows on is narrower than `below`, else
/// `wide`: a part that takes another shape in a narrow window.
#[track_caller]
pub fn responsive<M>(
    below: impl Into<Length>,
    narrow: impl IntoView<M>,
    wide: impl IntoView<M>,
) -> View<M> {
    let below = below.into().0;
    view(Kind::Stack(Box::new(Stack {
        shown: Key::of(WIDE),
        narrow: Some(below),
        fits: false,
        owned: false,
        size_to_active: false,
        crossfade: None,
        slide: None,
        children: vec![narrow.into().key(NARROW), wide.into().key(WIDE)],
    })))
}

pub(crate) const NARROW: &str = "narrow";
pub(crate) const WIDE: &str = "wide";

/// `content` scrolled along `axis`, cut to the room it is given.
///
/// A scroll view has `0 x 0` natural size along its scroll axis unless given
/// room by `.expand()`, `.min_size(...)`, or [`widgets::Scroll::max_content_size`].
#[doc(alias = "scroll_view")]
#[doc(alias = "scrollable")]
#[track_caller]
pub fn scroll<M>(axis: Axis, content: impl IntoView<M>) -> widgets::Scroll<M> {
    widgets::Scroll(view(Kind::Scroll(Box::new(super::Scroll {
        axis,
        content: Box::new(content.into()),
        pinned: None,
        grows: None,
        paged: None,
        bar_ends: super::BarEnds::corners(
            super::CornerClearance::Scaled(crate::tree::BAR_ENDS),
            super::CornerClearance::Scaled(crate::tree::BAR_ENDS),
        ),
        covered: 0.0,
        covered_bottom: 0.0,
        scroll_to: None,
        preserve_anchor: false,
        hide_scrollbar: false,
        cross_bleed: (0.0, 0.0),
    }))))
}

/// `children` as pages side by side along `axis`, each as large as the
/// view, one showing at a time: turned by a finger or the pointer dragging
/// them, by the wheel or a touchpad, and coming to rest on one, which it
/// tells; the first showing until said otherwise.
///
/// Has `0 x 0` natural size along its paged axis unless given room with
/// `.expand()` or `.min_size(...)`.
#[track_caller]
pub fn carousel<M>(
    axis: Axis,
    children: impl IntoIterator<Item = impl IntoView<M>>,
) -> widgets::Carousel<M> {
    let pages = boxed(axis, children).homogeneous();
    widgets::Carousel(view(Kind::Scroll(Box::new(super::Scroll {
        axis,
        content: Box::new(pages),
        pinned: None,
        grows: None,
        paged: Some(0),
        bar_ends: super::BarEnds::fixed(0.0, 0.0),
        covered: 0.0,
        covered_bottom: 0.0,
        scroll_to: None,
        preserve_anchor: false,
        hide_scrollbar: false,
        cross_bleed: (0.0, 0.0),
    }))))
}

/// `count` cells `cell` large, `columns` to a row, each made by `build`
/// from its index only once it comes into the window of the scroll view
/// it is in, and let go of as it leaves.
#[doc(alias = "virtual_grid")]
#[track_caller]
pub fn lazy_grid<M, W: IntoView<M>>(
    columns: usize,
    count: usize,
    cell: (f32, f32),
    build: impl Fn(usize) -> W + 'static,
) -> widgets::LazyGrid<M> {
    let cell_w = if cell.0.is_finite() {
        cell.0.max(1.0)
    } else {
        1.0
    };
    let cell_h = if cell.1.is_finite() {
        cell.1.max(1.0)
    } else {
        1.0
    };
    widgets::LazyGrid(view(Kind::LazyGrid(Box::new(LazyGrid {
        columns: columns.max(1),
        fit: None,
        kept_width: false,
        scroll_to: None,
        count,
        cell: [cell_w, cell_h],
        spacing: [0.0; 2],
        build: Rc::new(move |at| build(at).into()),
        raised: None,
    }))))
}

/// `count` variable-height rows built lazily by `build` only while in sight of
/// an enclosing [`scroll`] view, using `estimated_height` for unmeasured rows.
#[doc(alias = "virtual_list")]
#[track_caller]
pub fn lazy_list<M, W: IntoView<M>>(
    count: usize,
    estimated_height: impl Into<Length>,
    build: impl Fn(usize) -> W + 'static,
) -> widgets::LazyList<M> {
    let estimated = estimated_height.into().0;
    let estimated = if estimated.is_finite() {
        estimated.max(1.0)
    } else {
        1.0
    };
    widgets::LazyList(view(Kind::LazyList(Box::new(LazyList {
        count,
        estimated,
        spacing: 0.0,
        scroll_to: None,
        build: Rc::new(move |at| build(at).into()),
    }))))
}

/// The icon theme's icon `name`, `size` logical pixels square.
#[track_caller]
pub fn icon<M>(name: impl Into<String>, size: impl Into<Length>) -> widgets::Icon<M> {
    let size = size.into().0;
    themed_icon([name.into()], size)
}

/// The first of the icons `names` that the icon theme has, as a file's
/// type names its own icon and then more generic ones, `size` logical
/// pixels square.
#[track_caller]
pub fn themed_icon<M>(
    names: impl IntoIterator<Item = impl Into<String>>,
    size: impl Into<Length>,
) -> widgets::Icon<M> {
    let size = size.into().0;
    let mut kept = Vec::new();
    for raw in names {
        let name = raw.into();
        if meridian_canvas::limits::icon_name(&name) {
            if kept.len() < meridian_canvas::limits::ICON_NAMES {
                kept.push(name);
            }
        } else {
            #[cfg(debug_assertions)]
            if !name.is_empty() {
                tracing::warn!("rejected invalid icon name {name:?}");
            }
        }
    }
    widgets::Icon(view(Kind::Icon(Box::new(Icon {
        // A name no icon theme has would be refused with the client.
        names: kept,
        size,
        color: None,
    }))))
}

/// `icon`, as a desktop entry names an app's, as a view `size` pixels
/// square: the icon theme's, or the picture in its file.
#[track_caller]
pub fn desktop_icon<M>(icon: &meridian_desktop::Icon, size: impl Into<Length>) -> View<M> {
    let size = size.into().0;
    match icon {
        meridian_desktop::Icon::Named(name) => self::icon(name.clone(), size).into(),
        meridian_desktop::Icon::File(path) => picture(path.clone()).min_size(size, size),
    }
}

/// The picture in the file at `path`, covering the room it is given,
/// what is left over cut off evenly; nothing until it is read.
///
/// Has `0 x 0` natural size before load; give it explicit dimensions with
/// `.min_size(...)` or `.expand()` so it does not collapse.
#[track_caller]
pub fn picture<M>(path: impl Into<PathBuf>) -> View<M> {
    view(Kind::Picture(Pictured::File(path.into())))
}

/// The picture in the file at `path` whole, in its proportions, as large
/// as fits the room it is given and in its middle, its corners rounded as
/// the view's are; nothing until it is read.
#[track_caller]
pub fn fitted_picture<M>(path: impl Into<PathBuf>) -> View<M> {
    view(Kind::Picture(Pictured::Whole(path.into())))
}

/// An async off-thread thumbnail of the image at `path`, decoded within
/// `max_side` pixels on its longest edge with bounded concurrency and an LRU
/// cache, suited to [`lazy_grid`] galleries.
#[track_caller]
pub fn thumbnail<M>(path: impl Into<PathBuf>, max_side: u32) -> View<M> {
    view(Kind::Picture(Pictured::Thumbnail {
        path: path.into(),
        max_side: max_side.max(1),
    }))
}

/// Live video or camera surface backed by `sink`, updated in place without
/// rebuilding the component's view tree.
///
/// Has `0 x 0` natural size before a frame arrives; give it explicit bounds
/// with `.min_size(...)` or `.expand()` so it does not collapse.
#[track_caller]
pub fn frame_sink<M>(sink: &FrameSink) -> View<M> {
    frame_sink_with(
        sink,
        crate::view::FrameFit::Cover,
        meridian_canvas::Transform::Normal,
    )
}

/// Live video or camera surface backed by `sink`, aspect-fitted whole and
/// centered inside its bounds without cropping.
#[track_caller]
pub fn frame_sink_contain<M>(sink: &FrameSink) -> View<M> {
    frame_sink_with(
        sink,
        crate::view::FrameFit::Contain,
        meridian_canvas::Transform::Normal,
    )
}

/// Live surface backed by `sink`, mapped 1:1 in physical device pixels
/// without stretching.
#[track_caller]
pub fn frame_sink_exact<M>(sink: &FrameSink) -> View<M> {
    frame_sink_with(
        sink,
        crate::view::FrameFit::Exact,
        meridian_canvas::Transform::Normal,
    )
}

/// Live surface backed by `sink` with explicit [`FrameFit`](crate::view::FrameFit)
/// and orthogonal GPU [`Transform`](meridian_canvas::Transform).
#[track_caller]
pub fn frame_sink_with<M>(
    sink: &FrameSink,
    fit: crate::view::FrameFit,
    transform: meridian_canvas::Transform,
) -> View<M> {
    view(Kind::Picture(Pictured::Live {
        sink: sink.clone(),
        fit,
        transform,
        measured: None,
    }))
}

/// `image`, covering the room it is given as a picture does.
#[track_caller]
pub fn image<M>(image: &Image) -> View<M> {
    view(Kind::Picture(Pictured::Held {
        image: image.clone(),
        part: None,
        blocks: 0,
        fitted: false,
    }))
}

/// `image` drawn whole, keeping its proportions, centered inside the room
/// it is given and clipped to its rounded corners.
#[track_caller]
pub fn fitted_image<M>(image: &Image) -> View<M> {
    view(Kind::Picture(Pictured::Held {
        image: image.clone(),
        part: None,
        blocks: 0,
        fitted: true,
    }))
}

/// Encoded image bytes (`PNG`, `JPEG`, `WebP`, `SVG`, …) decoded off-thread
/// through the sandboxed loader without writing a temporary file, covering
/// the room given.
#[track_caller]
pub fn picture_bytes<M>(bytes: impl Into<std::sync::Arc<[u8]>>) -> View<M> {
    let bytes = bytes.into();
    let intrinsic = meridian_picture::dimensions(&bytes);
    view(Kind::Picture(Pictured::Bytes {
        bytes,
        fitted: false,
        intrinsic,
    }))
}

/// Encoded image bytes decoded off-thread without writing to disk, drawn
/// whole in their proportions centered inside the room given.
#[track_caller]
pub fn fitted_picture_bytes<M>(bytes: impl Into<std::sync::Arc<[u8]>>) -> View<M> {
    let bytes = bytes.into();
    let intrinsic = meridian_picture::dimensions(&bytes);
    view(Kind::Picture(Pictured::Bytes {
        bytes,
        fitted: true,
        intrinsic,
    }))
}

/// The part of `image` at x, y, as wide and tall as `part` says in its
/// pixels, stretched over the room it is given: in blocks `blocks` of its
/// pixels across, each the mean of the pixels in it, or as it is for 0.
#[track_caller]
pub fn image_part<M>(image: &Image, part: (f32, f32, f32, f32), blocks: u8) -> View<M> {
    view(Kind::Picture(Pictured::Held {
        image: image.clone(),
        part: Some(part),
        blocks: blocks.min(meridian_canvas::limits::BLOCKS),
        fitted: false,
    }))
}

/// Something going on: a faint ring with an arc going round it in its
/// foreground, 16 pixels across or as large as its room up to 64.
#[doc(alias = "loading")]
#[track_caller]
pub fn spinner<M>() -> View<M> {
    view(Kind::Spinner)
}

/// `segments` drawn across the room it is given as `trace` says, taking
/// no room of its own, with coordinates as normalized `0.0..=1.0` shares of
/// the view's width and height.
#[track_caller]
pub fn path<M>(segments: impl IntoIterator<Item = Segment>, trace: Trace) -> widgets::Path<M> {
    widgets::Path(view(Kind::Path(Box::new(Path {
        segments: segments.into_iter().collect(),
        trace,
        pixels: false,
        fill_rule: meridian_canvas::FillRule::NonZero,
        cap: meridian_canvas::Cap::Round,
        join: meridian_canvas::Join::Round,
        miter_limit: 4.0,
        dashes: Vec::new(),
        dash_offset: 0.0,
    }))))
}

/// `segments` drawn in logical pixel coordinates from the view's top-left
/// corner as `trace` says.
#[track_caller]
pub fn pixel_path<M>(
    segments: impl IntoIterator<Item = Segment>,
    trace: Trace,
) -> widgets::Path<M> {
    widgets::Path(view(Kind::Path(Box::new(Path {
        segments: segments.into_iter().collect(),
        trace,
        pixels: true,
        fill_rule: meridian_canvas::FillRule::NonZero,
        cap: meridian_canvas::Cap::Round,
        join: meridian_canvas::Join::Round,
        miter_limit: 4.0,
        dashes: Vec::new(),
        dash_offset: 0.0,
    }))))
}

/// `content` in a line at most `widest` across: when it is wider, cut to
/// that, faded at the ends it runs past, and sliding to its end and back,
/// waiting a while at each, as a line too long for its room does.
#[track_caller]
pub fn marquee<M>(content: impl IntoView<M>, widest: impl Into<Length>) -> View<M> {
    let widest = widest.into().0;
    view(Kind::Marquee(Box::new(content.into()), widest))
}

/// Nothing, taking only the room it is given at least.
#[doc(alias = "spacer")]
#[track_caller]
pub fn empty<M>() -> View<M> {
    view(Kind::Empty)
}
