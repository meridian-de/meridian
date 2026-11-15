//! Buttons: words or a symbol on a control, in the sizes and kinds every
//! app and part of the desktop shares.

use meridian_style::Style;
use meridian_text::Font;

use crate::{
    IntoView, WidgetAccess, WidgetLayout, WidgetLook, controls,
    view::{Align, Insets, Look, View, Widget, icon, label},
};

pub(crate) const REGULAR: f32 = 34.0;
pub(crate) const REGULAR_RADIUS: f32 = 9.0;
pub(crate) const LARGE: f32 = 44.0;
pub(crate) const LARGE_RADIUS: f32 = 12.0;
pub(crate) const SMALL: f32 = 28.0;
pub(crate) const SMALL_RADIUS: f32 = 7.0;
pub(crate) const SIDES: f32 = 10.0;
pub(crate) const SYMBOL: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Plain,
    Flat,
    Suggested,
    Destructive,
}

/// A button, from [`button`] or [`icon_button`]: plain, at the regular
/// size and with round ends until told otherwise.
#[must_use]
pub struct Button<M> {
    view: View<M>,
    kind: Kind,
    on_glass: bool,
    large: bool,
    small: bool,
    rounded: bool,
    square: bool,
}

/// A button showing `text`.
#[track_caller]
pub fn button<M>(text: impl Into<String>) -> Button<M> {
    let words = label(text)
        .font(Font::HEADING)
        .ellipsize()
        .align(Align::Center, Align::Center)
        .margin(Insets {
            right: SIDES,
            left: SIDES,
            ..Insets::default()
        });
    Button::made(crate::overlay![words], false)
}

/// A button showing the symbolic icon `name`, called `called` by
/// assistive technologies and in its tooltip.
#[track_caller]
pub fn icon_button<M>(name: &str, called: impl Into<String>) -> Button<M> {
    let called = called.into();
    let symbol = icon(name, SYMBOL).align(Align::Center, Align::Center);
    Button::made(crate::overlay![symbol], true)
        .accessible_name(called.clone())
        .tooltip(called)
}

impl<M> Button<M> {
    fn made(view: View<M>, square: bool) -> Self {
        Self {
            // Its material first, for every look said of it later to win.
            view: view.styled(|_, _| {}),
            kind: Kind::Plain,
            on_glass: false,
            large: false,
            small: false,
            rounded: false,
            square,
        }
        .shaped()
        .restyled()
    }

    /// Filled only under the pointer and pressed, as one among others in a
    /// bar or beside a field.
    pub fn flat(self) -> Self {
        Self {
            kind: Kind::Flat,
            ..self
        }
        .restyled()
    }

    /// The one most asked for, in the accent.
    pub fn suggested(self) -> Self {
        Self {
            kind: Kind::Suggested,
            ..self
        }
        .restyled()
    }

    /// One that loses something, in the destructive red.
    pub fn destructive(self) -> Self {
        Self {
            kind: Kind::Destructive,
            ..self
        }
        .restyled()
    }

    /// Set into the glass of the part it is on.
    pub fn on_glass(self) -> Self {
        Self {
            on_glass: true,
            ..self
        }
        .restyled()
    }

    /// As large as a dialog's answers and a page's main action.
    pub fn large(self) -> Self {
        Self {
            large: true,
            ..self
        }
        .shaped()
    }

    /// As small as those on a window's toolbar, beside the window's own
    /// small buttons.
    pub fn small(self) -> Self {
        Self {
            small: true,
            ..self
        }
        .shaped()
    }

    /// Its corners rounded short of its ends, as a rounded rectangle or,
    /// showing a symbol, a rounded square.
    pub fn rounded(self) -> Self {
        Self {
            rounded: true,
            ..self
        }
        .shaped()
    }

    pub(crate) fn on_toolbar(self) -> Self {
        let button = if self.kind == Kind::Plain {
            self.flat()
        } else {
            self
        };
        button.small()
    }

    fn shaped(self) -> Self {
        let (height, radius) = if self.large {
            (LARGE, LARGE_RADIUS)
        } else if self.small {
            (SMALL, SMALL_RADIUS)
        } else {
            (REGULAR, REGULAR_RADIUS)
        };
        let radius = if self.rounded { radius } else { height / 2.0 };
        let square = self.square;
        let width = if square { height } else { 0.0 };
        let shaped = self.min_size(width, height).radius(radius);
        // A symbol's stays as wide as it is tall where it is given more room.
        if square {
            shaped.align(Align::Center, Align::Center)
        } else {
            shaped
        }
    }

    fn restyled(mut self) -> Self {
        let (kind, on_glass) = (self.kind, self.on_glass);
        self.view.styling[0] = Box::new(move |look: &mut Look, style: &Style| match kind {
            Kind::Plain => controls::control(look, style, on_glass),
            Kind::Flat => controls::flat(look, style),
            Kind::Suggested => controls::chosen(look, style, on_glass),
            Kind::Destructive => controls::destructive(look, style, on_glass),
        });
        self
    }
}

impl<M> IntoView<M> for Button<M> {}

impl<M> From<Button<M>> for View<M> {
    fn from(button: Button<M>) -> Self {
        button.view
    }
}

impl<M> Widget for Button<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        Self {
            view: change(self.view),
            ..self
        }
    }
}

#[cfg(test)]
#[expect(clippy::float_cmp, reason = "sizes are compared as they were given")]
mod tests {
    use meridian_style::{Choices, Style};

    use super::{Button, button, icon_button};
    use crate::view::{Fill, Paint, View, WidgetLook};

    fn style() -> Style {
        Style::new(Choices::default())
    }

    fn fill(button: Button<()>) -> Option<Fill> {
        View::from(button).styled_in(&style()).look.fill
    }

    #[test]
    fn each_kind_of_button_is_filled_as_the_style_says() {
        let style = style();
        assert_eq!(
            fill(button("Save").suggested()),
            Some(style.accent.background.into())
        );
        assert_eq!(
            fill(button("Delete").destructive()),
            Some(style.destructive.background.into())
        );
        assert_eq!(fill(button("Back").flat()), None);
        assert_eq!(
            fill(button("Cancel")),
            Some(Paint::Foreground(style.controls(false).fill).into())
        );
    }

    #[test]
    fn a_suggested_or_destructive_button_changes_under_the_pointer_and_pressed() {
        for made in [
            button::<()>("Save").suggested(),
            button("Delete").destructive(),
        ] {
            let look = View::from(made).styled_in(&style()).look;
            let (fill, hovered, pressed) = (look.fill, look.hovered, look.pressed);
            assert!(hovered.is_some() && hovered != fill, "{hovered:?}");
            assert!(pressed.is_some() && pressed != fill && pressed != hovered);
        }
    }

    #[test]
    fn a_toolbar_flattens_a_plain_button_and_keeps_a_suggested_one_filled() {
        let style = style();
        assert_eq!(fill(button("Cancel").on_toolbar()), None);
        let save = View::from(button::<()>("Save").suggested().on_toolbar());
        assert_eq!(save.layout.least[1], 28.0);
        assert_eq!(
            save.styled_in(&style).look.fill,
            Some(style.accent.background.into())
        );
    }

    #[test]
    fn a_fill_said_of_a_button_wins_over_its_kind_told_before_or_after() {
        let red = [1.0, 0.0, 0.0, 1.0];
        assert_eq!(
            fill(button("Go").background(red).suggested()),
            Some(red.into())
        );
        assert_eq!(
            fill(button("Go").suggested().background(red)),
            Some(red.into())
        );
    }

    #[test]
    fn a_button_has_round_ends_unless_rounded_short_of_them() {
        let large = View::from(button::<()>("Call").large());
        assert_eq!(large.layout.least[1], 44.0);
        assert_eq!(large.look.radii, [22.0; 4]);
        let symbol = View::from(icon_button::<()>("edit-symbolic", "Edit"));
        assert_eq!(symbol.layout.least, [34.0, 34.0]);
        assert_eq!(symbol.look.radii, [17.0; 4]);
        let rounded = View::from(icon_button::<()>("edit-symbolic", "Edit").rounded());
        assert_eq!(rounded.look.radii, [9.0; 4]);
    }
}
