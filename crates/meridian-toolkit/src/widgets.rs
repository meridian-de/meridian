//! The widgets with something of their own to be told, each a type with
//! its own methods beside the [`Widget`] ones. Each turns into the
//! [`View`] that containers take.

use std::{hash::Hash, ops::Range};

use meridian_motion::Spring;
use meridian_text::Font;

use crate::{
    entry::Secret,
    view::{Axis, Band, Insets, IntoView, Length, Modifiers, Paint, View, Widget},
};

macro_rules! widget {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[must_use]
        pub struct $name<M>(pub(crate) View<M>);

        impl<M> From<$name<M>> for View<M> {
            fn from(widget: $name<M>) -> Self {
                widget.0
            }
        }

        impl<M> IntoView<M> for $name<M> {}

        impl<M> Widget for $name<M> {
            type Message = M;

            fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
                Self(change(self.0))
            }
        }
    };
}

widget!(
    /// Views side by side, from [`crate::row()`] or [`crate::row!`].
    Row
);
widget!(
    /// Views one under the other, from [`crate::column()`] or
    /// [`crate::column!`].
    Column
);
widget!(
    /// Views in cells of columns and rows, from [`crate::grid()`].
    Grid
);
widget!(
    /// Views in columns all as wide, each in turn under the shortest, from
    /// [`crate::columns()`].
    Columns
);
widget!(
    /// Views flowed across wrapping lines or responsive columns, from
    /// [`crate::wrap_box()`] or [`crate::wrap_box!`].
    WrapBox
);
widget!(
    /// A grid of cells made only while they are in sight, from
    /// [`crate::lazy_grid()`].
    LazyGrid
);
widget!(
    /// A vertical list of variable-height rows built only while in sight, from
    /// [`crate::lazy_list()`].
    LazyList
);
widget!(
    /// A view moved along an axis by the fingers, the wheel or a fling,
    /// from [`crate::scroll()`].
    Scroll
);
widget!(
    /// Pages side by side, one showing at a time, from [`crate::carousel()`].
    Carousel
);
widget!(
    /// Views one over the other, the last on top, from [`crate::overlay()`] or
    /// [`crate::overlay!`].
    Overlay
);
widget!(
    /// The one of its views keyed as shown, from [`crate::stack()`].
    Stack
);
widget!(
    /// Text, from [`crate::label()`].
    Label
);
widget!(
    /// An icon, from [`crate::icon()`] or [`crate::themed_icon()`].
    Icon
);
widget!(
    /// A vector path, from [`crate::path()`] or [`crate::pixel_path()`].
    Path
);

/// A text field, from [`crate::entry()`] or [`crate::password_entry()`].
#[must_use]
pub struct Entry<M> {
    view: View<M>,
    revealable: bool,
}

impl<M> Entry<M> {
    pub(crate) fn new(view: View<M>) -> Self {
        Self {
            view,
            revealable: false,
        }
    }
}

impl<M> From<Entry<M>> for View<M> {
    fn from(entry: Entry<M>) -> Self {
        use crate::WidgetLayout;
        if !entry.revealable {
            return entry.view;
        }
        let mut inner = entry.view;
        if let crate::view::Kind::Entry(field) = &mut inner.kind {
            field.owned_reveal = true;
        }
        let margin = std::mem::take(&mut inner.layout.margin);
        let key = inner.key.take();
        let eye = |icon_name: &str, name: String, shown: bool| {
            let mut button = inline_icon_button(icon_name, name).key(shown);
            button.handlers_mut().toggle_reveal = true;
            button
        };
        let toggle = crate::view::owned_stack(
            false,
            [
                eye(
                    "view-reveal-symbolic",
                    crate::i18n::tr!("show-password"),
                    false,
                ),
                eye(
                    "view-conceal-symbolic",
                    crate::i18n::tr!("hide-password"),
                    true,
                ),
            ],
        )
        .crossfade(Spring::QUICK)
        .align(crate::view::Align::Center, crate::view::Align::Center)
        .key("reveal");
        let mut row: View<M> = crate::row![
            inner
                .expand_width()
                .align(crate::view::Align::Fill, crate::view::Align::Center)
                .key("entry"),
            toggle,
        ]
        .spacing(4.0)
        .align(crate::view::Align::Fill, crate::view::Align::Center)
        .expand_width()
        .margin(margin)
        .into();
        row.key = key;
        row
    }
}

impl<M> IntoView<M> for Entry<M> {}

impl<M> Widget for Entry<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            view: change(self.view),
            revealable: self.revealable,
        }
    }
}

/// Concentric 28 px flat icon button sized to sit inside a 34 px field pill
/// with a 3 px inset.
#[track_caller]
pub(crate) fn inline_icon_button<M>(icon_name: &str, name: impl Into<String>) -> View<M> {
    use crate::{WidgetAccess, WidgetLayout, WidgetLook, WidgetMotion, access::Role, view::Align};
    crate::overlay![
        crate::icon(icon_name, 16.0)
            .opacity(meridian_style::DIM)
            .align(Align::Center, Align::Center)
    ]
    .min_size(28.0, 28.0)
    .radius_within(
        crate::rows::SPIN_BUTTON_RADIUS,
        crate::navigation::CAPSULE_ROOM,
    )
    .hover_background(Paint::Foreground(0.07))
    .pressed_background(Paint::Foreground(0.16))
    .color_transition(Spring::QUICK)
    .press_scale()
    .align(Align::Center, Align::Center)
    .role(Role::Button)
    .accessible_name(name)
    .into()
}

impl<M> Row<M> {
    /// Room between its edges and its views: `padding(12)` on every side,
    /// `padding(Insets::y(8))` above and below.
    pub fn padding(self, padding: impl Into<Insets>) -> Self {
        let mut view = self.0;
        view.layout.padding = padding.into();
        Self(view)
    }

    /// Room between its views.
    #[doc(alias = "gap")]
    pub fn spacing(self, spacing: impl Into<Length>) -> Self {
        Self(self.0.spacing(spacing.into().0))
    }

    /// Its views each as wide as the widest.
    pub fn homogeneous(self) -> Self {
        Self(self.0.homogeneous())
    }
}

impl<M> Column<M> {
    /// Room between its edges and its views: `padding(12)` on every side,
    /// `padding(Insets::y(8))` above and below.
    pub fn padding(self, padding: impl Into<Insets>) -> Self {
        let mut view = self.0;
        view.layout.padding = padding.into();
        Self(view)
    }

    /// Room between its views.
    #[doc(alias = "gap")]
    pub fn spacing(self, spacing: impl Into<Length>) -> Self {
        Self(self.0.spacing(spacing.into().0))
    }

    /// Its views each as tall as the tallest.
    pub fn homogeneous(self) -> Self {
        Self(self.0.homogeneous())
    }
}

impl<M> Grid<M> {
    /// Room between its edges and its views: `padding(12)` on every side,
    /// `padding(Insets::y(8))` above and below.
    pub fn padding(self, padding: impl Into<Insets>) -> Self {
        let mut view = self.0;
        view.layout.padding = padding.into();
        Self(view)
    }

    /// Room between its columns and between its rows.
    #[doc(alias = "gap")]
    pub fn spacing(self, spacing: impl Into<Length>) -> Self {
        Self(self.0.spacing(spacing.into().0))
    }

    /// Room between its columns, and between its rows.
    pub fn grid_spacing(self, columns: impl Into<Length>, rows: impl Into<Length>) -> Self {
        Self(self.0.grid_spacing(columns.into().0, rows.into().0))
    }

    /// Its columns each as wide as the widest, and its rows as tall as the
    /// tallest.
    pub fn homogeneous(self) -> Self {
        Self(self.0.homogeneous())
    }

    /// Its columns each as wide as the widest, or its rows each as tall as
    /// the tallest.
    pub fn grid_homogeneous(self, columns: bool, rows: bool) -> Self {
        Self(self.0.grid_homogeneous(columns, rows))
    }
}

impl<M> Columns<M> {
    /// Room between its edges and its views: `padding(12)` on every side,
    /// `padding(Insets::y(8))` above and below.
    pub fn padding(self, padding: impl Into<Insets>) -> Self {
        let mut view = self.0;
        view.layout.padding = padding.into();
        Self(view)
    }

    /// Room between its columns and between the views in each.
    pub fn spacing(self, spacing: impl Into<Length>) -> Self {
        Self(self.0.spacing(spacing.into().0))
    }

    /// Room between its columns, and between the views in each.
    pub fn grid_spacing(self, columns: impl Into<Length>, views: impl Into<Length>) -> Self {
        Self(self.0.grid_spacing(columns.into().0, views.into().0))
    }
}

impl<M> WrapBox<M> {
    /// Room between its edges and its views: `padding(12)` on every side,
    /// `padding(Insets::y(8))` above and below.
    pub fn padding(self, padding: impl Into<Insets>) -> Self {
        let mut view = self.0;
        view.layout.padding = padding.into();
        Self(view)
    }

    /// Room between items on a line and between wrapped lines.
    pub fn spacing(self, spacing: impl Into<Length>) -> Self {
        Self(self.0.spacing(spacing.into().0))
    }

    /// Room between items across, and between lines down.
    pub fn grid_spacing(self, across: impl Into<Length>, down: impl Into<Length>) -> Self {
        Self(self.0.grid_spacing(across.into().0, down.into().0))
    }

    /// Fits as many uniform columns as have at least `min` pixels each,
    /// stretching items evenly up to `max` pixels wide.
    pub fn item_width(self, min: impl Into<Length>, max: impl Into<Length>) -> Self {
        Self(self.0.item_width(min.into().0, max.into().0))
    }
}

impl<M> LazyGrid<M> {
    /// Room between its columns and between its rows.
    #[doc(alias = "gap")]
    pub fn spacing(self, spacing: impl Into<Length>) -> Self {
        Self(self.0.spacing(spacing.into().0))
    }

    /// Room between its columns, and between its rows.
    pub fn grid_spacing(self, columns: impl Into<Length>, rows: impl Into<Length>) -> Self {
        Self(self.0.grid_spacing(columns.into().0, rows.into().0))
    }

    /// Its columns as many as fit, between `least` and `most`, its cells
    /// widened to fill the room it is given.
    pub fn fit_columns(self, least: usize, most: usize) -> Self {
        Self(self.0.fit_columns(least, most))
    }

    /// Fitting its columns, its cells keep the width they say while more
    /// than one fits, the room left over beside them; a lone column fills
    /// the room.
    pub fn keep_cell_width(self) -> Self {
        Self(self.0.keep_cell_width())
    }

    /// Has the component told what `banded` makes of the cells a band
    /// covers as the pointer draws it, from a press on none of them in it
    /// or in the scroll view it is in, and as it is let go of; a press let
    /// go of there without drawing one tells it with none.
    pub fn on_band(self, banded: impl Fn(Band) -> M + 'static) -> Self {
        Self(self.0.on_band(banded))
    }

    /// Has the arrow keys, Home, End, Page Up and Page Down move from cell
    /// `at`, the one they or a press last came to, telling what `stepped`
    /// makes of the cell they come to and the modifiers held, while the
    /// keyboard's focus is in it. It is one stop for Tab, in place of its
    /// cells, and shows the focus by what its cells show of being chosen.
    pub fn on_step(
        self,
        at: Option<usize>,
        stepped: impl Fn(usize, Modifiers) -> M + 'static,
    ) -> Self {
        Self(self.0.on_step(at, stepped))
    }

    /// Draws its cell `at` over the cells beside it, and has it take the
    /// presses where they meet: a cell showing more than its room, as a
    /// chosen one showing its whole name.
    pub fn raise(self, at: Option<usize>) -> Self {
        Self(self.0.raised(at))
    }

    /// Moves the scroll view it is in to show its cell `index` first, each
    /// time `generation` is another.
    pub fn scroll_to(self, index: usize, generation: impl Hash) -> Self {
        Self(self.0.scrolled_to(index, generation))
    }

    /// Moves the scroll view it is in as little as shows its cells from
    /// `first` to `last`, each time `generation` is another.
    pub fn scroll_into_view(self, first: usize, last: usize, generation: impl Hash) -> Self {
        Self(self.0.brought_into_sight(first, last, generation))
    }
}

impl<M> LazyList<M> {
    /// Room between rows.
    pub fn spacing(self, spacing: impl Into<Length>) -> Self {
        Self(self.0.spacing(spacing.into().0))
    }

    /// Has the arrow keys, Home, End, Page Up and Page Down move from row `at`.
    pub fn on_step(
        self,
        at: Option<usize>,
        stepped: impl Fn(usize, Modifiers) -> M + 'static,
    ) -> Self {
        Self(self.0.on_step(at, stepped))
    }

    /// Moves the scroll view it is in to show row `index` first, each time
    /// `generation` is another.
    pub fn scroll_to(self, index: usize, generation: impl Hash) -> Self {
        Self(self.0.scrolled_to(index, generation))
    }

    /// Moves the scroll view it is in as little as shows rows `first..=last`,
    /// each time `generation` is another.
    pub fn scroll_into_view(self, first: usize, last: usize, generation: impl Hash) -> Self {
        Self(self.0.brought_into_sight(first, last, generation))
    }
}

impl<M> Scroll<M> {
    /// As long along its axis as its content asks, up to `most`, scrolling
    /// only past that.
    pub fn max_content_size(self, most: impl Into<Length>) -> Self {
        Self(self.0.grows_to(most.into().0))
    }

    /// Has the component told what `scrolled` makes of how far its content
    /// is moved back, as it shows and each time that changes; while it
    /// glides, where it glides to.
    pub fn on_scrolled(self, scrolled: impl Fn(f32) -> M + 'static) -> Self {
        Self(self.0.on_scrolled(scrolled))
    }

    /// Tells the component the scroll offset, viewport length, content length,
    /// maximum offset, and whether it rests at the end whenever any of them
    /// change.
    pub fn on_scrolled_bounds(
        self,
        scrolled: impl Fn(crate::view::ScrollBounds) -> M + 'static,
    ) -> Self {
        Self(self.0.on_scrolled_bounds(scrolled))
    }

    /// Moves the scroll view to `offset` (clamped to `0.0..=max_offset`),
    /// gliding smoothly once already laid out, each time `generation` changes.
    /// Pass `f32::INFINITY` to scroll to the end.
    pub fn scroll_to(self, offset: f32, generation: impl Hash) -> Self {
        Self(self.0.scroll_offset(offset, generation, true))
    }

    /// Jumps immediately to `offset` (clamped to `0.0..=max_offset`), canceling
    /// any active glide, each time `generation` changes. Pass `f32::INFINITY` to
    /// jump to the end.
    pub fn jump_to(self, offset: f32, generation: impl Hash) -> Self {
        Self(self.0.scroll_offset(offset, generation, false))
    }

    /// Preserves the viewport pixel offset of the first visible outermost keyed
    /// descendant when items are prepended, removed, or resized above the
    /// viewport. Applies to materialized keyed children (not virtualized
    /// `LazyList` or `LazyGrid` windows).
    pub fn preserve_anchor(self) -> Self {
        Self(self.0.preserve_anchor())
    }

    /// Hides the overlay scrollbar while keeping scrolling and edge fades active.
    pub fn hide_scrollbar(self) -> Self {
        Self(self.0.hide_scrollbar())
    }

    pub(crate) fn cross_bleed(self, start: f32, end: f32) -> Self {
        Self(self.0.scroll_cross_bleed(start, end))
    }

    /// Has the component told `pulled` as a finger drags its content on
    /// past its start by `at`, once a drag: a list pulled down past its
    /// top.
    pub fn on_pulled(self, at: f32, pulled: M) -> Self {
        Self(self.0.on_pulled(at, pulled))
    }

    pub(crate) fn bar_ends_with_corners(
        self,
        start: (f32, crate::view::CornerClearance),
        end: (f32, crate::view::CornerClearance),
    ) -> Self {
        Self(self.0.bar_ends_with_corners(start, end))
    }

    /// Keeps scrolled content clear of `top` (such as a floating toolbar)
    /// and `bottom` (such as an action pill or floating composer), matching
    /// the scrollbar ends and top/bottom fades to those insets.
    pub fn scroll_insets(self, top: impl Into<Length>, bottom: impl Into<Length>) -> Self {
        let top = top.into().0;
        let bottom = bottom.into().0;
        let mut view = self
            .0
            .bar_ends_with_corners(
                (top, crate::view::CornerClearance::None),
                (
                    bottom,
                    crate::view::CornerClearance::Scaled(meridian_style::WINDOW_RADIUS),
                ),
            )
            .covered(top)
            .covered_bottom(bottom);
        if let crate::view::Kind::Scroll(scroll) = &mut view.kind {
            scroll.content.layout.margin.top += top;
            scroll.content.layout.margin.bottom += bottom;
        }
        Self(view)
    }

    /// Pins `header` directly below the top scroll inset so scrolled content
    /// starts and fades below it while the header stays fixed in view.
    pub fn pinned_header(self, header: impl IntoView<M>) -> Self {
        let mut header = header.into();
        header.layout.align[1] = crate::Align::Start;
        if let Some(alt) = &mut header.alternate {
            alt.layout.align[1] = crate::Align::Start;
        }
        Self(self.0.pinned_header(header))
    }
}

impl<M> Carousel<M> {
    /// Turned to the page at `index`, on the compositor's spring, each time
    /// it is another than described before; at once as they first show.
    pub fn page(self, index: usize) -> Self {
        Self(self.0.showing(index))
    }

    /// Has the component told what `turned` makes of the page they come to
    /// rest on, each time it is another.
    pub fn on_page_changed(self, turned: impl Fn(usize) -> M + 'static) -> Self {
        Self(self.0.on_turned(turned))
    }
}

impl<M> Overlay<M> {
    /// Room between its edges and its views: `padding(12)` on every side,
    /// `padding(Insets::y(8))` above and below.
    pub fn padding(self, padding: impl Into<Insets>) -> Self {
        let mut view = self.0;
        view.layout.padding = padding.into();
        Self(view)
    }
}

impl<M> Stack<M> {
    /// Room between its edges and its views: `padding(12)` on every side,
    /// `padding(Insets::y(8))` above and below.
    pub fn padding(self, padding: impl Into<Insets>) -> Self {
        let mut view = self.0;
        view.layout.padding = padding.into();
        Self(view)
    }

    /// The view shown fading in on `spring` as the one it replaces fades
    /// out, whether that is hidden or taken off it.
    pub fn crossfade(self, spring: Spring) -> Self {
        Self(self.0.crossfade(spring))
    }

    /// The view shown sliding and fading in along `axis` on `spring` in the
    /// direction of the child order change as the previous child slides out.
    pub fn slide(self, spring: Spring, axis: Axis) -> Self {
        Self(self.0.slide(spring, axis))
    }
}

impl<M> Label<M> {
    /// Its font, [`Font::BODY`] unless given.
    pub fn font(self, font: Font) -> Self {
        Self(self.0.font(font))
    }

    /// Its color, in place of the foreground it is in.
    pub fn color(self, paint: impl Into<Paint>) -> Self {
        Self(self.0.color(paint))
    }

    /// The bytes of its text in `ranges` drawn as links, a press on one
    /// telling what `pressed` makes of its place among them, in place of
    /// what a press on the view under it tells.
    pub fn links(
        self,
        ranges: impl IntoIterator<Item = Range<usize>>,
        pressed: impl Fn(usize) -> M + 'static,
    ) -> Self {
        Self(self.0.links(ranges.into_iter().collect(), pressed))
    }

    /// Applies inline [`crate::TextSpan`] style overrides (color, weight,
    /// italic, underline, monospace) to byte ranges of the label's text.
    pub fn spans(self, spans: impl IntoIterator<Item = crate::view::TextSpan>) -> Self {
        Self(self.0.spans(spans.into_iter().collect()))
    }

    /// Cut short with an ellipsis when it has less room than it needs, so
    /// that it can be given less.
    pub fn ellipsize(self) -> Self {
        Self(self.0.ellipsize())
    }

    /// Cut short as [`Label::ellipsize`] cuts it, but in its middle, as a
    /// file's name keeps its extension; wrapped in at most
    /// [`Label::max_lines`], its last line takes the rest of the text, cut
    /// so.
    pub fn ellipsize_in_middle(self) -> Self {
        Self(self.0.ellipsize_in_middle())
    }

    /// Wrapped to the width it is given, between words, and inside a word
    /// wider than that, taking as many lines as it needs.
    pub fn wrap(self) -> Self {
        Self(self.0.wrap())
    }

    /// Wrapped as [`Label::wrap`] wraps it, each line centered along the
    /// widest.
    pub fn centered(self) -> Self {
        Self(self.0.centred())
    }

    /// As large as `largest` pixels, or smaller by as much as its line is
    /// wider than it is high: a word or two fill a square so.
    pub fn shrink_to_fit(self, largest: impl Into<Length>) -> Self {
        Self(self.0.fitting(largest.into().0))
    }

    /// Taking no more than `width` when it is given what it asks for, cut
    /// short or wrapped there as it is to be, else as wide as it cannot be
    /// narrower than.
    pub fn max_text_width(self, width: impl Into<Length>) -> Self {
        Self(self.0.at_most(width.into().0))
    }

    /// Wrapped, and broken only between words, a word wider than its line
    /// cut short there with an ellipsis, as a title is.
    pub fn wrap_words(self) -> Self {
        Self(self.0.whole_words())
    }

    /// Wrapped in at most `most` lines, the last cut short with an
    /// ellipsis when text is left over.
    pub fn max_lines(self, most: usize) -> Self {
        Self(self.0.lines(most))
    }

    /// Lets the user select and copy the label's text with the pointer or
    /// keyboard (Shift+Arrow, Ctrl+A, Ctrl+C) while keeping it read-only and
    /// preserving links, spans, ellipsization, and line limits.
    pub fn selectable(self) -> Self {
        let mut view = self.0;
        if let crate::view::Kind::Label(lbl) = &mut view.kind {
            lbl.selectable = true;
            view.handlers_mut().cursor = Some(crate::view::Cursor::Text);
        }
        Self(view)
    }
}

impl<M> Icon<M> {
    /// The color of a symbolic icon, in place of the foreground it is in.
    pub fn color(self, paint: impl Into<Paint>) -> Self {
        Self(self.0.color(paint))
    }
}

impl<M> Path<M> {
    /// Sets the winding rule used when filling the path.
    pub fn fill_rule(mut self, rule: meridian_canvas::FillRule) -> Self {
        if let crate::view::Kind::Path(path) = &mut self.0.kind {
            path.fill_rule = rule;
        }
        self
    }

    /// Sets the stroke line-cap style (`Butt`, `Round`, or `Square`).
    pub fn cap(mut self, cap: meridian_canvas::Cap) -> Self {
        if let crate::view::Kind::Path(path) = &mut self.0.kind {
            path.cap = cap;
        }
        self
    }

    /// Sets the stroke corner-join style (`Miter`, `Round`, or `Bevel`).
    pub fn join(mut self, join: meridian_canvas::Join) -> Self {
        if let crate::view::Kind::Path(path) = &mut self.0.kind {
            path.join = join;
        }
        self
    }

    /// Sets the miter limit used with [`meridian_canvas::Join::Miter`].
    pub fn miter_limit(mut self, limit: f32) -> Self {
        if let crate::view::Kind::Path(path) = &mut self.0.kind {
            path.miter_limit = limit;
        }
        self
    }

    /// Sets a stroke dash pattern and starting `offset` in logical pixels.
    pub fn dashes(mut self, dashes: impl IntoIterator<Item = f32>, offset: f32) -> Self {
        if let crate::view::Kind::Path(path) = &mut self.0.kind {
            path.dashes = dashes.into_iter().collect();
            path.dash_offset = offset;
        }
        self
    }
}

impl<M> Entry<M> {
    /// The font of its text, [`Font::BODY`] unless given.
    pub fn font(mut self, font: Font) -> Self {
        self.view = self.view.font(font);
        self
    }

    /// The color of its text, in place of the foreground it is in.
    pub fn color(mut self, paint: impl Into<Paint>) -> Self {
        self.view = self.view.color(paint);
        self
    }

    /// Its text in the middle of its place while it fits there.
    pub fn centered(mut self) -> Self {
        self.view = self.view.centred();
        self
    }

    /// What it shows, dimmed, while it is empty.
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        self.view = self.view.placeholder(text);
        self
    }

    /// Shows `suffix` after its text, selected, while that text is the one
    /// given with the caret at its end, as after typing there: typing goes
    /// on in its place, and Tab, Enter or moving the caret takes it into
    /// the text, which is then told as edited. Given for the text it
    /// completes only.
    pub fn completion(mut self, suffix: impl Into<String>) -> Self {
        self.view = self.view.completion(suffix);
        self
    }

    /// Selects `range` of its text, in bytes, as the focus comes to it
    /// other than by a press, in place of all of it: a file's name without
    /// its extension, to be renamed.
    pub fn select_on_focus(mut self, range: Range<usize>) -> Self {
        self.view = self.view.focus_selects(range);
        self
    }

    /// Lines of text, broken where they reach its width and where Enter
    /// types a newline, as tall as they are; Ctrl+Enter submits it. Given
    /// less room than its lines take, it scrolls to show its caret.
    pub fn multiline(mut self) -> Self {
        self.view = self.view.multiline();
        self
    }

    /// On a multiline field, submits on plain Enter and inserts a newline on
    /// Shift+Enter.
    pub fn submit_on_enter(mut self) -> Self {
        self.view = self.view.submit_on_enter();
        self
    }

    /// Blocks edits, paste, cut, and input methods while allowing text
    /// selection and Ctrl+C copy.
    pub fn read_only(mut self) -> Self {
        self.view = self.view.read_only();
        self
    }

    /// Shows a left gutter with logical line numbers on a multiline field.
    pub fn line_numbers(mut self) -> Self {
        self.view = self.view.line_numbers();
        self
    }

    /// Highlights byte `ranges` behind the text, drawing `active` (index into
    /// `ranges`) with stronger emphasis.
    pub fn highlights(
        mut self,
        ranges: impl IntoIterator<Item = Range<usize>>,
        active: Option<usize>,
    ) -> Self {
        self.view = self.view.highlights(ranges.into_iter().collect(), active);
        self
    }

    /// Highlights every case-insensitive occurrence of `query` in the field's
    /// text, emphasizing match `active`.
    pub fn find(mut self, query: &str, active: Option<usize>) -> Self {
        let ranges = if let crate::view::Kind::Entry(entry) = &self.view.kind {
            find_case_insensitive(entry.text.as_str(), query)
        } else {
            Vec::new()
        };
        self.view = self.view.highlights(ranges, active);
        self
    }

    /// Styles byte ranges of the entry text with colors, weights, italics,
    /// monospace, or underlines.
    pub fn spans(mut self, spans: impl IntoIterator<Item = crate::view::TextSpan>) -> Self {
        self.view = self.view.spans(spans.into_iter().collect());
        self
    }

    /// Asking for digits, which input methods are told, so that on-screen
    /// keys show a number pad.
    pub fn numeric(mut self) -> Self {
        self.view = self.view.digits();
        self
    }

    /// Has the component told what `edited` makes of its text each time it
    /// is edited.
    pub fn on_input(mut self, edited: impl Fn(String) -> M + 'static) -> Self {
        self.view = self.view.on_input(edited);
        self
    }

    /// Has the component told what `edited` makes of a secret field's text
    /// each time it is edited, kept secret.
    pub fn on_password_input(mut self, edited: impl Fn(Secret) -> M + 'static) -> Self {
        self.view = self.view.on_secret_input(edited);
        self
    }

    /// Has the component told `message` when Enter is pressed in it.
    pub fn on_submit(mut self, message: M) -> Self {
        self.view = self.view.on_submit(message);
        self
    }

    /// Shows what a secret field holds as it is, in place of dots, while
    /// `revealed`: it is still never copied out or told to input methods.
    pub fn show_password(mut self, revealed: bool) -> Self {
        self.view = self.view.revealed(revealed);
        self
    }

    /// Adds a trailing eye toggle button inside the field that reveals or
    /// conceals the secret without component state.
    pub fn revealable(mut self) -> Self {
        self.revealable = true;
        self
    }
}

/// Gathers the views of [`crate::row!`], [`crate::col!`], [`crate::column!`],
/// [`crate::overlay!`], [`crate::wrap_box!`], or [`crate::views!`] into `views`.
#[doc(hidden)]
#[macro_export]
macro_rules! __views {
    ($views:ident;) => {};
    ($views:ident; .. $many:expr $(, $($rest:tt)*)?) => {
        $crate::__extend_views(&mut $views, $many);
        $crate::__views!($views; $($($rest)*)?);
    };
    ($views:ident; $one:expr $(, $($rest:tt)*)?) => {
        $views.push($crate::__into_view($one));
        $crate::__views!($views; $($($rest)*)?);
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __views_count {
    () => {
        0usize
    };
    (.. $many:expr $(, $($rest:tt)*)?) => {
        $crate::__views_count!($($($rest)*)?)
    };
    ($one:expr $(, $($rest:tt)*)?) => {
        1usize + $crate::__views_count!($($($rest)*)?)
    };
}

/// Collects heterogeneous widgets (and `..option`/`..iter` spreads) into a
/// `Vec<View<M>>`, for builders like [`crate::stack`], [`crate::grid`],
/// [`crate::card_list`], [`crate::Page::over`], and [`crate::Body::over`].
#[macro_export]
macro_rules! views {
    () => {
        ::std::vec::Vec::<$crate::View<_>>::new()
    };
    ($($children:tt)+) => {{
        let mut views = $crate::__views_vec($crate::__views_count!($($children)+));
        $crate::__views!(views; $($children)+);
        views
    }};
}

/// A [`Row`] of widgets of any kinds; one written after `..` stands for
/// each widget of an iterator or an `Option`, as in
/// `row![..icon, label(name), ..suffixes]`.
#[doc(alias = "horizontal")]
#[macro_export]
macro_rules! row {
    ($($children:tt)*) => {
        $crate::row($crate::views![$($children)*])
    };
}

/// A [`Column`] of widgets of any kinds, as [`crate::row!`] takes them.
///
/// Exported in [`crate::prelude`] because it does not collide with
/// [`std::column!`].
#[doc(alias = "vertical")]
#[macro_export]
macro_rules! col {
    ($($children:tt)*) => {
        $crate::column($crate::views![$($children)*])
    };
}

/// A [`Column`] of widgets of any kinds, as [`crate::row!`] takes them.
///
/// Omitted from [`crate::prelude`] to avoid colliding with [`std::column!`];
/// use [`crate::col!`] from the prelude or import `meridian_toolkit::column`
/// explicitly.
#[doc(alias = "vertical")]
#[macro_export]
macro_rules! column {
    ($($children:tt)*) => {
        $crate::column($crate::views![$($children)*])
    };
}

/// An overlay of widgets of any kinds, the last on top, as
/// [`crate::row!`] takes them.
#[doc(alias = "layers")]
#[macro_export]
macro_rules! overlay {
    ($($children:tt)*) => {
        $crate::overlay($crate::views![$($children)*])
    };
}

/// A [`WrapBox`] of widgets of any kinds, as [`crate::row!`] takes them.
#[doc(alias = "flow")]
#[doc(alias = "flex_wrap")]
#[macro_export]
macro_rules! wrap_box {
    ($($children:tt)*) => {
        $crate::wrap_box($crate::views![$($children)*])
    };
}

fn find_case_insensitive(text: &str, query: &str) -> Vec<Range<usize>> {
    let needle = query.to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut folded = String::with_capacity(text.len());
    let mut byte_map: Vec<(usize, usize, usize)> = Vec::with_capacity(text.len());
    for (orig_start, ch) in text.char_indices() {
        let orig_end = orig_start + ch.len_utf8();
        for lower in ch.to_lowercase() {
            folded.push(lower);
        }
        let fold_end = folded.len();
        byte_map.resize(fold_end, (orig_start, orig_end, fold_end));
    }
    let mut ranges = Vec::new();
    let mut from = 0;
    while let Some(pos) = folded[from..].find(&needle) {
        let start = from + pos;
        let end = start + needle.len();
        let orig_start = byte_map[start].0;
        let orig_end = byte_map[end - 1].1;
        ranges.push(orig_start..orig_end);
        from = byte_map[end - 1].2;
    }
    ranges
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use crate::{
        draw::drawn,
        tree::{Node, Shown},
    };

    fn entry_highlights<M>(node: &Node<M>) -> Option<Vec<Range<usize>>> {
        if let Shown::Entry(field) = &node.shown {
            return Some(field.highlights.clone());
        }
        node.children.iter().find_map(entry_highlights)
    }

    fn matched_slices<'a>(text: &'a str, ranges: &[Range<usize>]) -> Vec<&'a str> {
        let mut slices = Vec::with_capacity(ranges.len());
        let mut prev_end = 0;
        for range in ranges {
            assert!(
                text.is_char_boundary(range.start) && text.is_char_boundary(range.end),
                "highlight range {range:?} must sit on UTF-8 char boundaries in {text:?}"
            );
            assert!(
                range.start >= prev_end && range.start < range.end,
                "highlight range {range:?} must be non-empty and non-overlapping (prev_end={prev_end})"
            );
            prev_end = range.end;
            slices.push(&text[range.clone()]);
        }
        slices
    }

    #[test]
    #[expect(
        clippy::unicode_not_nfc,
        reason = "tests U+212A Kelvin sign case folding"
    )]
    fn entry_find_maps_unicode_case_folding_byte_lengths_accurately() {
        let cases: &[(&str, &str, &[&str])] = &[
            ("İstanbul", "bul", &["bul"]),
            ("İstanbul", "İstan", &["İstan"]),
            ("İstanbul", "i", &["İ"]),
            ("İi", "i", &["İ", "i"]),
            ("100K and Kelvin", "k", &["K", "K"]),
            ("Kelvin", "kelvin", &["Kelvin"]),
            ("Kelvin", "vin", &["vin"]),
            ("GROẞE", "ße", &["ẞE"]),
            ("İfooẞbar", "foo", &["foo"]),
            ("İfooẞbar", "bar", &["bar"]),
            ("İfooẞbar", "", &[]),
        ];

        for &(text, query, expected) in cases {
            let root = drawn(crate::entry::<()>(text).find(query, Some(0)), 300.0, 60.0);
            let ranges = entry_highlights(&root).expect("entry node");
            let slices = matched_slices(text, &ranges);
            assert_eq!(
                slices, expected,
                "Entry::find({text:?}, {query:?}) produced ranges {ranges:?}"
            );
        }

        let area_text = "İfooẞbar";
        let area_root = drawn(
            crate::text_area::<()>(area_text).find("foo", Some(0)),
            300.0,
            120.0,
        );
        let area_ranges = entry_highlights(&area_root).expect("text area entry node");
        assert_eq!(matched_slices(area_text, &area_ranges), ["foo"]);
    }
}
