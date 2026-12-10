//! Widgets: what is made into a view, and the traits that tell one how it
//! is laid out, painted, takes input, is told to assistive technologies,
//! moves and looks.

mod access;
mod input;
mod layout;
mod look;
mod material;
mod motion;

use std::hash::Hash;

pub use access::WidgetAccess;
pub use input::WidgetInput;
pub use layout::WidgetLayout;
pub use look::WidgetLook;
pub use material::WidgetMaterial;
pub use motion::WidgetMotion;

use super::{Alternate, Key, View, When};

/// A widget made into a view telling `M`: every widget, and a view
/// itself. Containers, composites and the `row!`, `col!`, `column!`,
/// `overlay!`, `wrap_box!` and `views!` macros take one.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a widget telling `{M}`",
    label = "not a widget of this component's messages",
    note = "an `Option` or an iterator of widgets goes into `row!`, `col!`, `column!`, `overlay!`, `wrap_box!` and `views!` after `..`",
    note = "`on_press` and the like take the message itself, not a closure that makes one"
)]
pub trait IntoView<M>: Into<View<M>> {}

impl<M> IntoView<M> for View<M> {}

/// `widget` as a view, for container macros.
#[doc(hidden)]
pub fn __into_view<M>(widget: impl IntoView<M>) -> View<M> {
    widget.into()
}

/// Appends an `Option` or iterator of widgets into `views`, for `..expr` in container macros.
#[doc(hidden)]
#[inline]
pub fn __views_vec<M>(capacity: usize) -> Vec<View<M>> {
    Vec::with_capacity(capacity)
}

#[doc(hidden)]
pub fn __extend_views<M, I>(views: &mut Vec<View<M>>, many: I)
where
    I: IntoIterator,
    I::Item: IntoView<M>,
{
    views.extend(many.into_iter().map(Into::into));
}

/// A widget: anything that is made into a view. Modifiers are grouped by
/// area across six app-facing traits implemented for every widget:
/// [`Widget`], [`WidgetLayout`], [`WidgetLook`], [`WidgetInput`],
/// [`WidgetAccess`], and [`WidgetMotion`] (plus
/// [`surface::WidgetMaterial`](crate::surface::WidgetMaterial) for shell
/// surfaces). Implement [`Widget::with_view`] on a custom widget to gain all
/// of them.
///
/// Views without an explicit [`Widget::key`] are matched across rebuilds by
/// their `#[track_caller]` construction site and sibling position. Give
/// dynamic list items, conditional branches, and declarative [`crate::toast`]
/// calls an explicit `.key(...)` so animations, focus, and scroll state stay
/// attached to the right node.
pub trait Widget: Sized + Into<View<Self::Message>> {
    /// What it tells its component.
    type Message;

    /// It with the view it is made into changed by `change`.
    #[must_use]
    fn with_view(self, change: impl FnOnce(View<Self::Message>) -> View<Self::Message>) -> Self;

    /// Converts this widget into a concrete [`View`] without turbofish or type annotations.
    fn into_view(self) -> View<Self::Message> {
        self.into()
    }

    /// Applies `apply` when `condition` is true, otherwise returns `self` unchanged.
    #[must_use]
    fn when(self, condition: bool, apply: impl FnOnce(Self) -> Self) -> Self {
        if condition { apply(self) } else { self }
    }

    /// Applies `apply` with the inner value when `value` is `Some`, otherwise
    /// returns `self` unchanged.
    #[must_use]
    fn when_some<T>(self, value: Option<T>, apply: impl FnOnce(Self, T) -> Self) -> Self {
        match value {
            Some(value) => apply(self, value),
            None => self,
        }
    }

    /// The view it is made into, telling what `told` makes of each message
    /// it would tell, so that a part written with messages of its own goes
    /// into its parent's view.
    fn map<N: 'static>(self, told: impl Fn(Self::Message) -> N + 'static) -> View<N>
    where
        Self::Message: 'static,
    {
        self.into().mapped_fn(told)
    }

    /// Assigns a stable sibling identity for retained-tree diffing, keeping
    /// animations, focus, and internal widget state attached across rebuilds.
    #[doc(alias = "id")]
    #[doc(alias = "identity")]
    #[must_use]
    fn key(self, key: impl Hash) -> Self {
        self.with_view(move |mut view| {
            view.key = Some(Key::of(key));
            view
        })
    }
}

pub(crate) fn with_alternate<W: Widget>(widget: W, when: When, shape: View<W::Message>) -> W {
    widget.with_view(move |mut view| {
        view.alternate = Some(Box::new(Alternate {
            when,
            layout: shape.layout,
            look: shape.look.into_look(),
            styling: shape.styling,
        }));
        view
    })
}

impl<M> Widget for View<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        change(self)
    }
}
