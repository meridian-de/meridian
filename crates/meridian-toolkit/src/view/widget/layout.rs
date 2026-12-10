//! How a widget is sized and placed.

use std::rc::Rc;

use crate::view::{
    Align, Cell, Corner, Insets, IntoView, Length, Placed, Popover, Side, When, Widget,
    with_alternate,
};

/// How a widget is sized and placed, and where its popover goes.
///
/// See also [`Widget`], [`WidgetLook`](crate::WidgetLook),
/// [`WidgetInput`](crate::WidgetInput), [`WidgetAccess`](crate::WidgetAccess),
/// and [`WidgetMotion`](crate::WidgetMotion).
pub trait WidgetLayout: Widget {
    /// Puts it in a grid at `column` and `row`, spanning `columns` and
    /// `rows`.
    #[must_use]
    fn cell(self, column: usize, row: usize, columns: usize, rows: usize) -> Self {
        self.with_view(move |mut view| {
            view.layout.cell = Cell {
                at: [column, row],
                span: [columns.max(1), rows.max(1)],
            };
            view
        })
    }

    /// Outer spacing around the widget, inside its parent container:
    /// `margin(12)` on every side, or `margin(Insets::x(12).bottom(6))`.
    /// For inner spacing inside a container, use `.padding(...)` on
    /// [`Row`](crate::Row), [`Column`](crate::Column), [`Grid`](crate::Grid),
    /// [`Overlay`](crate::Overlay), or [`WrapBox`](crate::WrapBox).
    #[doc(alias = "insets")]
    #[doc(alias = "outer_spacing")]
    #[must_use]
    fn margin(self, margin: impl Into<Insets>) -> Self {
        let margin = margin.into();
        self.with_view(move |mut view| {
            view.layout.margin = margin;
            view
        })
    }

    /// Places the widget horizontally (`across`) and vertically (`down`)
    /// within the space allocated by its parent.
    #[must_use]
    fn align(self, across: Align, down: Align) -> Self {
        self.with_view(move |mut view| {
            view.layout.align = [across, down];
            view
        })
    }

    /// In the middle of the room it is given, both ways, at its natural
    /// size.
    #[must_use]
    fn center(self) -> Self {
        self.align(Align::Center, Align::Center)
    }

    /// Takes the room its siblings leave over, both ways, whatever its
    /// children take.
    #[doc(alias = "fill")]
    #[doc(alias = "flex")]
    #[doc(alias = "grow")]
    #[must_use]
    fn expand(self) -> Self {
        self.with_view(move |mut view| {
            view.layout.expand = [Some(true), Some(true)];
            view
        })
    }

    /// Expands horizontally to take leftover width from siblings.
    ///
    /// Cross-axis rule: this explicitly clears vertical expansion unless
    /// [`WidgetLayout::expand_height`] is also called (or [`WidgetLayout::expand`]
    /// is used for both axes).
    #[must_use]
    fn expand_width(self) -> Self {
        self.with_view(move |mut view| {
            view.layout.expand = [Some(true), view.layout.expand[1].or(Some(false))];
            view
        })
    }

    /// Expands vertically to take leftover height from siblings.
    ///
    /// Cross-axis rule: this explicitly clears horizontal expansion unless
    /// [`WidgetLayout::expand_width`] is also called (or [`WidgetLayout::expand`]
    /// is used for both axes).
    #[must_use]
    fn expand_height(self) -> Self {
        self.with_view(move |mut view| {
            view.layout.expand = [view.layout.expand[0].or(Some(false)), Some(true)];
            view
        })
    }

    /// Takes none of the room its siblings leave over, whatever its
    /// children take.
    #[must_use]
    fn no_expand(self) -> Self {
        self.with_view(move |mut view| {
            view.layout.expand = [Some(false), Some(false)];
            view
        })
    }

    /// Takes at least this much room, its margins aside.
    #[must_use]
    fn min_size(self, width: impl Into<Length>, height: impl Into<Length>) -> Self {
        let (width, height) = (width.into().0, height.into().0);
        self.with_view(move |mut view| {
            view.layout.least = [width, height];
            view
        })
    }

    /// Takes at least `width` across, its margins aside.
    #[must_use]
    fn min_width(self, width: impl Into<Length>) -> Self {
        let width = width.into().0;
        self.with_view(move |mut view| {
            view.layout.least[0] = width;
            view
        })
    }

    /// As the start, middle or end of a centered row short of room, it
    /// keeps its natural width, or `width` where that is less, until the
    /// views that give way have left; only then is it given less.
    #[must_use]
    fn shrink_limit(self, width: impl Into<Length>) -> Self {
        let width = width.into().0;
        self.with_view(move |mut view| {
            view.layout.shrink_limit = Some(width);
            view
        })
    }

    /// Takes at least `height` down, its margins aside.
    #[must_use]
    fn min_height(self, height: impl Into<Length>) -> Self {
        let height = height.into().0;
        self.with_view(move |mut view| {
            view.layout.least[1] = height;
            view
        })
    }

    /// Takes no more than `width` across, its margins aside, unless what
    /// is in it cannot take less: what is in it is laid out in that, as
    /// text wrapping there.
    #[must_use]
    fn max_width(self, width: impl Into<Length>) -> Self {
        let width = width.into().0;
        self.with_view(move |mut view| {
            view.layout.most[0] = Some(width);
            view
        })
    }

    /// Takes `width` across, its margins aside, whatever is in it: what is
    /// in it is laid out in that, and what cannot take so little runs past
    /// its edge, where a view that clips cuts it off.
    #[must_use]
    fn fixed_width(self, width: impl Into<Length>) -> Self {
        let width = width.into().0;
        self.with_view(move |mut view| {
            view.layout.least[0] = width;
            view.layout.most[0] = Some(width);
            view.layout.fixed_width = true;
            view
        })
    }

    /// Takes no more than `height` down, its margins aside, unless what is
    /// in it cannot take less: what is in it is laid out in that, a scroll
    /// view in it scrolling instead of growing past it.
    #[must_use]
    fn max_height(self, height: impl Into<Length>) -> Self {
        let height = height.into().0;
        self.with_view(move |mut view| {
            view.layout.most[1] = Some(height);
            view
        })
    }

    /// Measures a picture view (`picture_bytes`, `fitted_picture_bytes`,
    /// `image`, `fitted_image`, or `frame_sink`) to its intrinsic upright
    /// aspect ratio scaled down to fit within `max_width` by `max_height`
    /// without upscaling past its pixel size.
    #[must_use]
    fn aspect_fit(self, max_width: impl Into<Length>, max_height: impl Into<Length>) -> Self {
        let max_width = max_width.into().0.max(0.0);
        let max_height = max_height.into().0.max(0.0);
        self.with_view(move |mut view| {
            view.layout.aspect_fit = Some((max_width, max_height));
            view.layout.most[0] = Some(view.layout.most[0].map_or(max_width, |w| w.min(max_width)));
            view.layout.most[1] =
                Some(view.layout.most[1].map_or(max_height, |h| h.min(max_height)));
            view
        })
    }

    /// Takes no more than `height` down in what it is in, its margins
    /// aside, whatever is in it: that is laid out as though it took all it
    /// would, past its end, where a view it is in that clips cuts it off;
    /// a list folding away under the card it is on.
    #[must_use]
    fn visible_height(self, height: impl Into<Length>) -> Self {
        let height = height.into().0;
        self.with_view(move |mut view| {
            view.layout.cut = Some(height.max(0.0));
            view
        })
    }

    /// Takes all the room across it is given up to `tightening`, then less
    /// and less of what is past that, up to `most`, centered unless aligned
    /// to its start: a page's content, which a wide window does not
    /// stretch out.
    #[doc(alias = "max_width_centered")]
    #[must_use]
    fn clamp(self, most: impl Into<Length>, tightening: impl Into<Length>) -> Self {
        let most = most.into().0;
        let tightening = tightening.into().0;
        self.with_view(move |mut view| {
            view.layout.clamp = Some((most, tightening));
            view
        })
    }

    /// In a row that is the start, middle or end of a centered row, or is
    /// in one of them, it is left out while the centered row is short of
    /// the least room its views take: those of the lowest `rank` first,
    /// across all three, until what is left fits. In a row that leaves out
    /// its overflow ([`Self::leave_out_overflow`]), the same within it.
    #[must_use]
    fn overflow_priority(self, rank: u32) -> Self {
        self.with_view(move |mut view| {
            view.layout.gives_way = Some(rank);
            view
        })
    }

    /// A row that, given less room than its views take at least, leaves
    /// out those with an [`overflow_priority`](Self::overflow_priority),
    /// the lowest rank and then the last first, until what is left fits,
    /// and brings them back as it is given more: the columns of a table on
    /// a narrow window.
    #[must_use]
    fn leave_out_overflow(self) -> Self {
        self.with_view(move |mut view| {
            view.layout.leaves_out = true;
            view
        })
    }

    /// In a row, it shows in place of the views of the row left out as
    /// they give way, and only while any are, there or in the other rows
    /// of its start, middle or end; the row takes no room for it otherwise.
    #[must_use]
    fn overflow_indicator(self) -> Self {
        self.with_view(move |mut view| {
            view.layout.for_left_out = true;
            view
        })
    }

    /// In a row in one of a centered row's start, middle and end, it takes
    /// no room and shows nothing while all in the rows it holds that give
    /// way is left out, and nothing in them stays: an island of a bar
    /// whose applets all left it.
    #[must_use]
    fn collapse_when_empty(self) -> Self {
        self.with_view(move |mut view| {
            view.layout.collapses = true;
            view
        })
    }

    /// Takes `share` of the room across it is given, from none to all of
    /// it, whatever it would take otherwise: the filled part of a level.
    #[must_use]
    fn width_fraction(self, share: f32) -> Self {
        self.with_view(move |mut view| {
            view.layout.share = Some(share.clamp(0.0, 1.0));
            view
        })
    }

    /// Shows `content` beside it on `side`, or the other side when there
    /// is no room there, on a surface of its own over what is around.
    #[must_use]
    fn popover(self, side: Side, content: impl IntoView<Self::Message>) -> Self {
        let content = content.into();
        self.with_view(move |mut view| {
            view.popover = Some(Popover {
                side,
                root: Box::new(content),
            });
            view
        })
    }

    /// Shows `content` beside it on `side` once it is pressed, until a press
    /// in it picks something, a press elsewhere or Escape closes it, telling
    /// `closed` as it closes when it is given.
    #[must_use]
    fn popover_on_press(
        self,
        side: Side,
        content: impl IntoView<Self::Message>,
        closed: Option<Self::Message>,
    ) -> Self {
        let content = content.into();
        self.with_view(move |mut view| {
            view.handlers_mut().opens_popover = true;
            view.owned_popover(side, content, closed)
        })
    }

    /// Like [`Self::popover_on_press`], but builds the popover content lazily
    /// when pressed and drops it when closed, avoiding per-row view allocation
    /// in long lists.
    #[must_use]
    fn popover_on_press_lazy<W: IntoView<Self::Message>>(
        self,
        side: Side,
        build: impl Fn() -> W + 'static,
        closed: Option<Self::Message>,
    ) -> Self
    where
        Self::Message: 'static,
    {
        let build: std::rc::Rc<dyn Fn() -> crate::View<Self::Message>> =
            std::rc::Rc::new(move || build().into());
        self.with_view(move |mut view| {
            let handlers = view.handlers_mut();
            handlers.opens_popover = true;
            handlers.lazy_popover = Some(crate::view::LazyPopover {
                side,
                build,
                dismissed: closed,
            });
            view
        })
    }

    /// Moves its popover by `x` and `y` from where its side puts it.
    #[must_use]
    fn popover_offset(self, x: impl Into<Length>, y: impl Into<Length>) -> Self {
        let x = x.into().0;
        let y = y.into().0;
        self.with_view(move |mut view| {
            view.popover_options_mut().offset = (x, y);
            view
        })
    }

    /// Lays it out with a corner at (`x`, `y`) of the room it is given,
    /// margins and all: its top left, or on a side where it would not all
    /// be in the room, the corner on the other, for it to open away from
    /// that side. Where neither fits it goes as near as it is all in the
    /// room, `edge` clear of its sides.
    #[must_use]
    fn anchor(self, x: impl Into<Length>, y: impl Into<Length>, edge: impl Into<Length>) -> Self {
        let x = x.into().0;
        let y = y.into().0;
        let edge = edge.into().0;
        self.with_view(move |mut view| {
            view.layout.corner = Some(Corner { at: (x, y), edge });
            view
        })
    }

    /// Lines its popover up with the start or the end of its side, going
    /// on past it, in place of the middle.
    #[must_use]
    fn popover_align(self, align: Align) -> Self {
        self.with_view(move |mut view| {
            view.popover_options_mut().align = align;
            view
        })
    }

    /// Lets the pointer and fingers through its popover, to what is under
    /// it, as for something shown only to be seen.
    #[must_use]
    fn passive_popover(self) -> Self {
        self.with_view(move |mut view| {
            view.popover_options_mut().passive = true;
            view
        })
    }

    /// Has the component told where its popover went, as it shows and each
    /// time it moves.
    #[must_use]
    fn on_popover_placed(self, placed: impl Fn(Placed) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.popover_options_mut().placed = Some(Rc::new(placed));
            view
        })
    }

    /// Has its popover take the pointer and fingers while it shows, as a
    /// menu does: pressed outside it, it is dismissed and the component is
    /// told `dismissed`, to stop showing it.
    #[must_use]
    fn on_popover_dismissed(self, dismissed: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.popover_options_mut().dismissed = Some(dismissed);
            view
        })
    }

    /// Has it laid out and painted as `shape` is while the surface it shows
    /// on is narrower than `below`, what `shape` shows and does aside: a
    /// part that takes another shape in a narrow window, keeping what is in
    /// it.
    #[must_use]
    fn below_width(self, below: impl Into<Length>, shape: impl IntoView<Self::Message>) -> Self {
        with_alternate(self, When::Below(below.into().0), shape.into())
    }

    /// Has it, the whole of a window made for it, take the shape it has in
    /// a window wide enough for it, as do the views in it shaped by the
    /// width of their surface: a dialog shown as a window of its own fills
    /// it, and does not lie along its bottom.
    #[must_use]
    fn whole_window(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().whole_window = true;
            view
        })
    }

    /// Has the component told what `sized` makes of how wide and tall it
    /// is laid out, as it shows and each time that changes.
    #[must_use]
    fn on_sized(self, sized: impl Fn(f32, f32) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().sized = Some(Rc::new(sized));
            view
        })
    }

    /// Has the component told what `placed` makes of where it is laid out
    /// on its surface, as it shows and each time that changes: where what
    /// opened something is, for it to come out of there. Where it is laid
    /// out, not where it is drawn moved or scaled.
    #[must_use]
    fn on_placed(self, placed: impl Fn(Placed) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().placed = Some(Rc::new(placed));
            view
        })
    }

    /// Has the component told what `left_out` makes of which of its
    /// children, by their place among them, give way for want of room, as
    /// it shows and each time that changes.
    #[must_use]
    fn on_overflow(self, left_out: impl Fn(Vec<usize>) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().left_out = Some(Rc::new(left_out));
            view
        })
    }

    /// Keeps it in sight at the top of the scroll view it is in, clear of
    /// the toolbar, while the view it is in shows, as a section's heading
    /// in a long list stays over its section's rows until the next
    /// section pushes it out. It is drawn over the rest of what scrolls.
    #[must_use]
    fn sticky(self) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().sticky = true;
            view
        })
    }
}

impl<W: Widget> WidgetLayout for W {}
