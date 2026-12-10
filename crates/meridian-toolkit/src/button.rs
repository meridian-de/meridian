//! Buttons: words or a symbol on a control, in the sizes and kinds every
//! app and part of the desktop shares.

use meridian_motion::Spring;
use meridian_style::Style;
use meridian_text::Font;

use crate::{
    IntoView, WidgetAccess, WidgetLayout, WidgetLook, WidgetMotion, controls,
    view::{Align, Insets, Look, View, Widget, icon, label},
};

pub(crate) const REGULAR: f32 = 34.0;
pub(crate) const REGULAR_RADIUS: f32 = 9.0;
pub(crate) const LARGE: f32 = 44.0;
pub(crate) const LARGE_RADIUS: f32 = 12.0;
pub(crate) const SMALL: f32 = 28.0;
pub(crate) const SMALL_RADIUS: f32 = 7.0;
const REGULAR_TOUCH: f32 = LARGE;
const REGULAR_RADIUS_TOUCH: f32 = LARGE_RADIUS;
pub(crate) const SMALL_TOUCH: f32 = 36.0;
const SMALL_RADIUS_TOUCH: f32 = 9.0;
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
/// size and with continuous squircle corners until told otherwise.
#[must_use]
pub struct Button<M> {
    view: View<M>,
    kind: Kind,
    on_glass: bool,
    large: bool,
    small: bool,
    square: bool,
    text: Option<String>,
    icon_name: Option<String>,
    ellipsize: bool,
}

const ICON_GAP: f32 = 6.0;

/// A button showing `text`.
#[track_caller]
pub fn button<M>(text: impl Into<String>) -> Button<M> {
    let text = text.into();
    let content = labelled_content(&text, None, true);
    Button::made(crate::overlay![content].into(), false, Some(text), None)
}

/// A button showing the symbolic icon `name`, called `called` by
/// assistive technologies and in its tooltip.
#[track_caller]
pub fn icon_button<M>(name: impl Into<String>, called: impl Into<String>) -> Button<M> {
    let name = name.into();
    let called = called.into();
    let symbol = icon(&name, SYMBOL).align(Align::Center, Align::Center);
    Button::made(crate::overlay![symbol].into(), true, None, Some(name))
        .accessible_name(called.clone())
        .tooltip(called)
}

fn labelled_content<M>(text: &str, icon_name: Option<&str>, ellipsize: bool) -> View<M> {
    let words = label(text.to_owned())
        .font(Font::HEADING)
        .align(Align::Center, Align::Center);
    let words = if ellipsize { words.ellipsize() } else { words };
    let sides = Insets {
        right: SIDES,
        left: SIDES,
        ..Insets::default()
    };
    match icon_name {
        Some(name) => crate::row![
            icon(name, SYMBOL).align(Align::Center, Align::Center),
            words,
        ]
        .spacing(ICON_GAP)
        .align(Align::Center, Align::Center)
        .margin(sides)
        .into(),
        None => words.margin(sides).into(),
    }
}

impl<M> Button<M> {
    fn made(view: View<M>, square: bool, text: Option<String>, icon_name: Option<String>) -> Self {
        let view = view.styled(|_, _| {}).color_transition(Spring::QUICK);
        let view = if square { view.press_scale() } else { view };
        Self {
            // Its material first, for every look said of it later to win.
            view,
            kind: Kind::Plain,
            on_glass: false,
            large: false,
            small: false,
            square,
            text,
            icon_name,
            ellipsize: true,
        }
        .shaped()
        .restyled()
    }

    /// Shows the symbolic icon `name` before the button's label (or replaces
    /// the symbol on an [`icon_button`]).
    pub fn icon(mut self, name: impl Into<String>) -> Self {
        self.icon_name = Some(name.into());
        self.rebuild_content();
        self.shaped()
    }

    fn rebuild_content(&mut self) {
        let inner: View<M> = match (&self.text, &self.icon_name) {
            (Some(text), icon_name) => labelled_content(text, icon_name.as_deref(), self.ellipsize),
            (None, Some(name)) => icon(name, SYMBOL)
                .align(Align::Center, Align::Center)
                .into(),
            (None, None) => return,
        };
        if let crate::view::Kind::Overlay(children) = &mut self.view.kind {
            if let Some(first) = children.first_mut() {
                *first = inner;
            } else {
                children.push(inner);
            }
        }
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

    /// As one on a toolbar: small, flat unless it is suggested or
    /// destructive, concentric with its capsule, and keeping its full label
    /// width so overflow moves it into the window menu before its text clips.
    pub(crate) fn on_toolbar(mut self) -> Self {
        if self.text.is_some() {
            self.ellipsize = false;
            self.rebuild_content();
        }
        let button = if self.kind == Kind::Plain {
            self.flat()
        } else {
            self
        };
        button.small().radius_within(
            crate::navigation::capsule_radius(),
            crate::navigation::CAPSULE_ROOM,
        )
    }

    fn shaped(self) -> Self {
        let (height, radius) = if self.large {
            (LARGE, LARGE_RADIUS)
        } else if self.small {
            (
                crate::density::density_sized(SMALL, SMALL_TOUCH),
                crate::density::density_sized(SMALL_RADIUS, SMALL_RADIUS_TOUCH),
            )
        } else {
            (
                crate::density::density_sized(REGULAR, REGULAR_TOUCH),
                crate::density::density_sized(REGULAR_RADIUS, REGULAR_RADIUS_TOUCH),
            )
        };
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
        self.view.styling[0] = Box::new(move |_, look: &mut Look, style: &Style| match kind {
            Kind::Plain => controls::control(look, style, on_glass),
            Kind::Flat => controls::flat(look, style),
            Kind::Suggested => controls::suggested(look, style, on_glass),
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
#[expect(
    clippy::allow_attributes,
    reason = "float_cmp in tests differs across clippy versions"
)]
#[allow(clippy::float_cmp, reason = "sizes are compared as they were given")]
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
            Some(style.accent.button.into())
        );
        assert_eq!(
            fill(button("Delete").destructive()),
            Some(style.destructive.button.into())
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
            Some(style.accent.button.into())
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
    fn a_button_uses_squircle_corners_at_every_size() {
        let small = View::from(button::<()>("Find").small());
        assert_eq!(small.layout.least[1], 28.0);
        assert_eq!(small.look.radii, [7.0; 4]);
        let large = View::from(button::<()>("Call").large());
        assert_eq!(large.layout.least[1], 44.0);
        assert_eq!(large.look.radii, [12.0; 4]);
        let symbol = View::from(icon_button::<()>("edit-symbolic", "Edit"));
        assert_eq!(symbol.layout.least, [34.0, 34.0]);
        assert_eq!(symbol.look.radii, [9.0; 4]);
    }

    #[test]
    fn icon_adds_a_leading_symbol_and_toolbar_buttons_keep_full_label_width() {
        let mut typesetter = meridian_text::Typesetter::default();
        let plain = View::from(button::<()>("Save Changes"));
        let with_icon = View::from(button::<()>("Save Changes").icon("document-save-symbolic"));
        let on_bar = View::from(button::<()>("Save Changes").on_toolbar());

        let mut plain_node = crate::tree::Node::new(plain);
        let mut icon_node = crate::tree::Node::new(with_icon);
        let mut bar_node = crate::tree::Node::new(on_bar);

        let (plain_min, plain_nat) =
            plain_node.measure(crate::view::Axis::Across, None, &mut typesetter);
        let (_, icon_nat) = icon_node.measure(crate::view::Axis::Across, None, &mut typesetter);
        let (bar_min, bar_nat) = bar_node.measure(crate::view::Axis::Across, None, &mut typesetter);

        assert!(plain_min < plain_nat, "plain button may ellipsize");
        assert!(
            icon_nat > plain_nat + 16.0,
            "icon+label button widens for its symbol: {icon_nat} vs {plain_nat}"
        );
        assert_eq!(
            bar_min, bar_nat,
            "toolbar text button keeps full width so it overflows instead of clipping"
        );
    }

    #[test]
    fn touch_density_enlarges_regular_and_small_buttons_and_toolbar_capsule() {
        assert!(!crate::touch_density());
        assert_eq!(crate::density_sized(10.0, 20.0), 10.0);

        let style = meridian_style::Style::new(meridian_style::Choices::default());
        let pointer_toolbar = View::from(button::<()>("Save").on_toolbar()).styled_in(&style);

        crate::density::with_touch(true, || {
            assert!(crate::touch_density());
            assert_eq!(crate::density_sized(10.0, 20.0), 20.0);

            let regular = View::from(button::<()>("Save"));
            assert_eq!(regular.layout.least[1], super::REGULAR_TOUCH);
            assert_eq!(regular.look.radii, [12.0; 4]);

            let small = View::from(button::<()>("Find").small());
            assert_eq!(small.layout.least[1], super::SMALL_TOUCH);
            assert_eq!(small.look.radii, [9.0; 4]);

            let toolbar = View::from(button::<()>("Save").on_toolbar()).styled_in(&style);
            assert_eq!(toolbar.layout.least[1], super::SMALL_TOUCH);
            assert!(
                toolbar.look.radii[0] > pointer_toolbar.look.radii[0],
                "touch toolbar button radius should scale with touch capsule"
            );
            assert_eq!(crate::navigation::capsule_height(), 42.0);
        });
    }
}
