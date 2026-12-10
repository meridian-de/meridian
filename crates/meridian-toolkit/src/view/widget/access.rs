//! What assistive technologies are told of a widget.

use std::rc::Rc;

use crate::{
    access::{AccessHandle, AccessibleTerminal, Role, Value},
    view::Widget,
};

/// What assistive technologies are told of a widget, plus hover tooltips.
///
/// See also [`Widget`], [`WidgetLayout`](crate::WidgetLayout),
/// [`WidgetLook`](crate::WidgetLook), [`WidgetInput`](crate::WidgetInput),
/// and [`WidgetMotion`](crate::WidgetMotion).
pub trait WidgetAccess: Widget {
    /// Names what it does in `text`, on a card under it once the pointer
    /// has rested on it a moment, for as long as it stays there; pressed,
    /// it is put away until the pointer comes again.
    #[doc(alias = "hover_text")]
    #[doc(alias = "hint")]
    #[must_use]
    fn tooltip(self, text: impl Into<String>) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().tooltip = Some(text.into());
            view
        })
    }

    /// Says what it is to assistive technologies, where its kind and what
    /// it takes do not.
    #[must_use]
    fn role(self, role: Role) -> Self {
        self.with_view(move |mut view| {
            view.access().role = Some(role);
            view
        })
    }

    /// Names it to assistive technologies, in place of its tooltip or of
    /// the text in it.
    #[must_use]
    fn accessible_name(self, name: impl Into<String>) -> Self {
        self.with_view(move |mut view| {
            view.access().name = Some(name.into());
            view
        })
    }

    /// Tells assistive technologies more of it than its name.
    #[must_use]
    fn accessible_description(self, description: impl Into<String>) -> Self {
        self.with_view(move |mut view| {
            let description = description.into();
            if !description.is_empty() {
                view.access().description = Some(description);
            }
            view
        })
    }

    /// Leaves it, and what is in it, out of what assistive technologies
    /// are told, as what only dims what is under it.
    #[must_use]
    fn hidden_from_access(self) -> Self {
        self.with_view(move |mut view| {
            view.access().hidden = true;
            view
        })
    }

    /// Tells assistive technologies what it shows chosen, as a combo row
    /// does.
    #[must_use]
    fn accessible_value(self, shows: impl Into<String>) -> Self {
        self.with_view(move |mut view| {
            view.access().shows = Some(shows.into());
            view
        })
    }

    /// Tells assistive technologies it is on or off, as a switch or a
    /// check box is.
    #[must_use]
    fn toggled(self, on: bool) -> Self {
        self.with_view(move |mut view| {
            view.access().toggled = Some(on);
            view
        })
    }

    /// Tells assistive technologies whether what it opens is open.
    #[must_use]
    fn expanded(self, expanded: bool) -> Self {
        self.with_view(move |mut view| {
            view.access().expanded = Some(expanded);
            view
        })
    }

    /// Tells assistive technologies whether it is the one chosen.
    #[must_use]
    fn selected(self, selected: bool) -> Self {
        self.with_view(move |mut view| {
            view.access().selected = Some(selected);
            view
        })
    }

    /// Shows the number `now` between `lower` and `upper`, which assistive
    /// technologies are told and cannot set, as a progress bar's.
    #[must_use]
    fn accessible_progress(self, now: f64, (lower, upper): (f64, f64)) -> Self {
        self.with_view(move |mut view| {
            view.access().measured = Some((now, lower, upper));
            view
        })
    }

    /// Shows the number `now` between `lower` and `upper`, set in steps of
    /// `step`: assistive technologies set it, and Left, Right, Up, Down,
    /// Page Up, Page Down, Home and End move it while it has the focus,
    /// each telling what `set` makes of the number it goes to.
    #[must_use]
    fn adjustable(
        self,
        now: f64,
        (lower, upper): (f64, f64),
        step: f64,
        set: impl Fn(f64) -> Self::Message + 'static,
    ) -> Self {
        self.with_view(move |mut view| {
            view.access().value = Some(Value {
                now,
                lower,
                upper,
                step,
                set: Rc::new(set),
            });
            view
        })
    }

    /// Attaches a lazy terminal accessibility tree builder, evaluated only when
    /// an assistive technology is active.
    #[must_use]
    fn accessible_terminal(
        self,
        handle: AccessHandle,
        build: impl Fn() -> AccessibleTerminal + 'static,
    ) -> Self {
        self.with_view(move |mut view| {
            view.access().terminal = Some((handle, Rc::new(build)));
            view
        })
    }
}

impl<W: Widget> WidgetAccess for W {}
