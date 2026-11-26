//! Widgets: what is made into a view, and the traits that tell one how it
//! is laid out, painted, takes input, is told to assistive technologies,
//! moves and looks.

mod access;
mod input;
mod layout;
mod look;
mod material;
mod motion;

use std::{hash::Hash, rc::Rc};

pub use access::WidgetAccess;
pub use input::WidgetInput;
pub use layout::WidgetLayout;
pub use look::WidgetLook;
pub use material::WidgetMaterial;
pub use motion::WidgetMotion;

use super::{Alternate, Key, Pulled, Swipe, View, When};

/// A widget made into a view telling `M`: every widget, and a view
/// itself. Containers, composites and the `row!`, `column!` and
/// `overlay!` macros take one.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a widget telling `{M}`",
    label = "not a widget of this component's messages",
    note = "an `Option` or an iterator of widgets goes into `row!`, `column!` and `overlay!` after `..`",
    note = "`on_press` and the like take the message itself, not a closure that makes one"
)]
pub trait IntoView<M>: Into<View<M>> {}

impl<M> IntoView<M> for View<M> {}

/// `widget` as a view, for the `row!`, `column!` and `overlay!` macros.
#[doc(hidden)]
pub fn into_view<M>(widget: impl IntoView<M>) -> View<M> {
    widget.into()
}

/// A widget: anything that is made into a view. What it can be told is
/// grouped by area in the traits every widget implements:
/// [`WidgetLayout`], [`WidgetLook`], [`WidgetInput`], [`WidgetAccess`],
/// [`WidgetMotion`] and [`WidgetMaterial`]. A widget of its own implements
/// [`Widget::with_view`] and has them all.
pub trait Widget: Sized + Into<View<Self::Message>> {
    /// What it tells its component.
    type Message;

    /// It with the view it is made into changed by `change`.
    #[must_use]
    fn with_view(self, change: impl FnOnce(View<Self::Message>) -> View<Self::Message>) -> Self;

    /// The view it is made into, telling what `told` makes of each message
    /// it would tell, so that a part written with messages of its own goes
    /// into its parent's view.
    #[must_use]
    fn map<N: 'static>(self, told: impl Fn(Self::Message) -> N + 'static) -> View<N>
    where
        Self::Message: 'static,
    {
        self.into()
            .mapped(&(Rc::new(told) as Rc<dyn Fn(Self::Message) -> N>))
    }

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
            look: shape.look,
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

impl<W: Widget> crate::meridian::Pulls for W {
    fn shut_by(self, swipe: Swipe) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().shut_by = Some(swipe);
            view
        })
    }

    fn opens_by(self, swipe: Swipe, pulled: Pulled) -> Self {
        self.with_view(move |mut view| {
            view.handlers_mut().opens.push((swipe, pulled));
            view
        })
    }
}
