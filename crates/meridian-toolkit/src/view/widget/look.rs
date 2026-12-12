//! How a widget is painted.

use meridian_canvas::{DropShadow, Filter, Point};

use crate::{
    controls,
    view::{BoxShadow, Cursor, CursorHandle, Fill, Glass, Length, Paint, Widget},
};

/// How a widget is painted: its colors, corners, border, shadows, and transforms.
///
/// See also [`Widget`], [`WidgetLayout`](crate::WidgetLayout),
/// [`WidgetInput`](crate::WidgetInput), [`WidgetAccess`](crate::WidgetAccess),
/// and [`WidgetMotion`](crate::WidgetMotion).
pub trait WidgetLook: Widget {
    /// What its labels and symbolic icons are drawn in, and what is in it
    /// that says none of its own.
    #[must_use]
    fn foreground(self, paint: impl Into<Paint>) -> Self {
        self.with_view(move |view| {
            let paint = paint.into();
            view.looks(move |look| look.foreground = Some(paint))
        })
    }

    /// Paints the widget's background rectangle with `fill`.
    #[must_use]
    fn background(self, fill: impl Into<Fill>) -> Self {
        self.with_view(move |view| {
            let fill = fill.into();
            view.looks(move |look| look.fill = Some(fill))
        })
    }

    /// Its fill while the pointer is over it.
    #[must_use]
    fn hover_background(self, fill: impl Into<Fill>) -> Self {
        self.with_view(move |view| {
            let fill = fill.into();
            view.looks(move |look| look.hovered = Some(fill))
        })
    }

    /// Its fill while it is pressed.
    #[must_use]
    fn pressed_background(self, fill: impl Into<Fill>) -> Self {
        self.with_view(move |view| {
            let fill = fill.into();
            view.looks(move |look| look.pressed = Some(fill))
        })
    }

    /// Its fill while an accepted drag hovers over it.
    #[must_use]
    fn drop_background(self, fill: impl Into<Fill>) -> Self {
        self.with_view(move |view| {
            let fill = fill.into();
            view.looks(move |look| look.drop_fill = Some(fill))
        })
    }

    /// What its labels and symbols are drawn in while the pointer is over
    /// it, and while it is pressed.
    #[must_use]
    fn hover_foreground(self, paint: impl Into<Paint>) -> Self {
        self.with_view(move |view| {
            let paint = paint.into();
            view.looks(move |look| look.hovered_foreground = Some(paint))
        })
    }

    /// Its fill while it shows the focus.
    #[must_use]
    fn focus_background(self, fill: impl Into<Fill>) -> Self {
        self.with_view(move |view| {
            let fill = fill.into();
            view.looks(move |look| look.focused = Some(fill))
        })
    }

    /// Shows the focus, its ring and its focused fill, while what has the
    /// focus is in it, which shows none of its own: a text field in a
    /// pill with a button beside it, the pill ringed as one.
    #[must_use]
    fn focus_within(self) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().focus_within = true;
            view
        })
    }

    /// Shows the focus by its focused fill alone, or not at all: a text
    /// field set in a box with nothing to show it, as a search field.
    #[must_use]
    fn no_focus_ring(self) -> Self {
        self.with_view(move |view| view.looks(|look| look.ringless = true))
    }

    /// Has the pointer look as `cursor` says over it, unless a view in it
    /// says otherwise.
    #[must_use]
    fn cursor(self, cursor: Cursor) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().cursor = Some(cursor);
            view
        })
    }

    /// Rounds all four corners to `radius` logical pixels.
    #[doc(alias = "border_radius")]
    #[doc(alias = "corner_radius")]
    #[doc(alias = "rounded")]
    #[must_use]
    fn radius(self, radius: impl Into<Length>) -> Self {
        let radius = radius.into().0;
        self.with_view(move |mut view| {
            view.look_mut().radii = [radius; 4];
            view
        })
    }

    /// Rounds all four corners to `radius` logical pixels without scaling by
    /// the session's corner scale, for shapes whose radius is already resolved
    /// (such as a compositor-reported window corner radius).
    #[must_use]
    fn exact_radius(self, radius: impl Into<Length>) -> Self {
        let radius = radius.into().0;
        self.with_view(move |view| {
            view.looks(move |look| {
                look.radii = [radius; 4];
                look.corner_scale = Some(crate::view::CornerScaling::Exact);
            })
        })
    }

    /// Its corners as round as `outer`, the radius of what it is in,
    /// less the `gap` between them, so the gap stays even all the way
    /// round: the corner size scales the outer radius alone. A continuous
    /// corner spans further than its radius, by as much as the gap is
    /// taken from.
    #[must_use]
    fn radius_within(self, outer: impl Into<Length>, gap: impl Into<Length>) -> Self {
        let (outer, gap) = (outer.into().0, gap.into().0);
        self.with_view(move |view| {
            view.styled(move |look, style| {
                let gap = if style.simple_corners {
                    gap
                } else {
                    gap / meridian_style::CONTINUOUS
                };
                look.radii = [(outer * style.corner_scale - gap).max(0.0); 4];
                look.corner_scale = Some(crate::view::CornerScaling::Concentric {
                    simple: style.simple_corners,
                });
            })
        })
    }

    /// Its corners rounded each by its own radius: top left, top right,
    /// bottom right, bottom left.
    #[must_use]
    fn radii(self, radii: [f32; 4]) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().radii = radii;
            view
        })
    }

    /// Drawn inside its edge, over its fill.
    #[must_use]
    fn border(self, width: impl Into<Length>, paint: impl Into<Paint>) -> Self {
        let width = width.into().0;
        self.with_view(move |view| {
            let paint = paint.into();
            view.looks(move |look| look.border = Some((width, paint)))
        })
    }

    /// Drawn inside its edge while an accepted drag hovers over it,
    /// overriding [`WidgetLook::border`].
    #[must_use]
    fn drop_border(self, width: impl Into<Length>, paint: impl Into<Paint>) -> Self {
        let width = width.into().0;
        self.with_view(move |view| {
            let paint = paint.into();
            view.looks(move |look| look.drop_border = Some((width, paint)))
        })
    }

    /// Multiplies the widget's opacity (`0.0` transparent to `1.0` opaque).
    #[doc(alias = "alpha")]
    #[doc(alias = "transparency")]
    #[must_use]
    fn opacity(self, opacity: f32) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().opacity = opacity;
            view
        })
    }

    /// Glass under its fill.
    #[must_use]
    fn glass(self, glass: Glass) -> Self {
        self.with_view(move |view| view.looks(move |look| look.glass = Some(glass)))
    }

    /// A shadow of its rounded rectangle, under all it draws.
    #[must_use]
    fn box_shadow(self, shadow: BoxShadow) -> Self {
        self.with_view(move |view| view.looks(move |look| look.box_shadow = Some(shadow)))
    }

    /// A shadow of the shape of all it draws, under it.
    #[must_use]
    fn drop_shadow(self, shadow: DropShadow) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().drop_shadows.push(shadow);
            view
        })
    }

    /// Clips children to the widget's rounded rectangle bounds.
    #[doc(alias = "overflow_hidden")]
    #[must_use]
    fn clip(self) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().clip = true;
            view
        })
    }

    /// Draws it `x` across and `y` down from where it is laid out, taking
    /// the room it took there.
    #[must_use]
    fn offset(self, x: impl Into<Length>, y: impl Into<Length>) -> Self {
        let x = x.into().0;
        let y = y.into().0;
        self.with_view(move |mut view| {
            view.look_mut().offset = Point { x, y };
            view
        })
    }

    /// Draws its corner `x` across and `y` down from the corner of what it
    /// is in, wherever it is laid out there, taking the room it took
    /// there: a view dragged about among others moving out of its way.
    #[must_use]
    fn position(self, x: impl Into<Length>, y: impl Into<Length>) -> Self {
        let x = x.into().0;
        let y = y.into().0;
        self.with_view(move |mut view| {
            view.look_mut().drawn_at = Some(Point { x, y });
            view
        })
    }

    /// Draws it `scale` times as large as it is laid out, about its center.
    #[must_use]
    fn scale(self, scale: f32) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().scale = scale;
            view
        })
    }

    /// Draws it turned clockwise by `degrees` about its center, as one
    /// picture. It takes presses where it is laid out.
    #[must_use]
    fn turn(self, degrees: f32) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().turn = degrees;
            view
        })
    }

    /// Blurs, darkens or grays what is in it, as one picture.
    #[must_use]
    fn filter(self, filter: Filter) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().filter = Some(filter);
            view
        })
    }

    /// Passes what is in it through `filter` while it is pressed, as an
    /// icon darkens under the finger.
    #[must_use]
    fn pressed_filter(self, filter: Filter) -> Self {
        self.with_view(move |mut view| {
            view.look_mut().pressed_filter = Some(filter);
            view
        })
    }

    /// Uses `handle` as the pointer cursor while hovered, updating the
    /// cursor shape without rebuilding views.
    #[must_use]
    fn dynamic_cursor(self, handle: CursorHandle) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().dynamic_cursor = Some(handle);
            view
        })
    }

    /// Applies an orthogonal GPU [`meridian_canvas::Transform`] when sampling a
    /// live [`crate::FrameSink`] view, without an offscreen pass.
    ///
    /// Only affects [`crate::frame_sink`] views; calling this on other widgets
    /// is a no-op.
    #[must_use]
    fn image_transform(self, transform: meridian_canvas::Transform) -> Self {
        self.with_view(move |mut view| {
            if let super::super::Kind::Picture(super::super::Pictured::Live {
                transform: slot,
                ..
            }) = &mut view.kind
            {
                *slot = transform;
            }
            view
        })
    }

    /// Sets how a live [`crate::FrameSink`] view maps its buffer into bounds.
    ///
    /// Only affects [`crate::frame_sink`] views; calling this on other widgets
    /// is a no-op.
    #[must_use]
    fn frame_fit(self, fit: super::super::FrameFit) -> Self {
        self.with_view(move |mut view| {
            if let super::super::Kind::Picture(super::super::Pictured::Live { fit: slot, .. }) =
                &mut view.kind
            {
                *slot = fit;
            }
            view
        })
    }
    /// A row of a list on a card: filled under the pointer, and in the
    /// accent while `chosen`, set into the card's glass then. Being chosen
    /// is how it shows the focus, so it has no ring.
    #[must_use]
    fn list_item(self, chosen: bool) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| {
                if chosen {
                    controls::chosen(look, style, true);
                    controls::inset(look, style);
                } else {
                    look.hovered = Some(Paint::Foreground(style.row_hover()).into());
                }
                look.ringless = true;
            })
        })
    }

    /// An item of a view of many, as a file is: washed in the accent's
    /// soft tint while `chosen`, and in a fainter one under the pointer,
    /// what is on it keeping its colors, so that many chosen together
    /// still read. Being chosen is how it shows the focus, so it has no
    /// ring.
    #[must_use]
    fn washed_item(self, chosen: bool) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| controls::washed(look, style, chosen))
        })
    }
}

impl<W: Widget> WidgetLook for W {}
