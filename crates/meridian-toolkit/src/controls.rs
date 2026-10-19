//! The desktop's parts and controls in the session's style: what every
//! component makes its cards and buttons of, so that none paints its own.

use meridian_canvas::{Contrast, Point};
use meridian_style::{Shadow, Style, Tier};

use crate::view::{Align, BoxShadow, Glass, Paint, View, empty, overlay};

const RADIO: f32 = 20.0;
const RADIO_DOT: f32 = 8.0;
const RADIO_RING: f32 = 0.15;

/// One choice among others: a faint ring, or, chosen, a disc in the
/// accent with a dot in it.
pub fn radio<M>(style: &Style, chosen: bool) -> View<M> {
    let disc = overlay([empty()
        .least(RADIO_DOT, RADIO_DOT)
        .radius(RADIO_DOT / 2.0)
        .fill(Paint::Current(1.0))
        .align(Align::Center, Align::Center)
        .opacity(if chosen { 1.0 } else { 0.0 })])
    .least(RADIO, RADIO)
    .align(Align::Center, Align::Center)
    .radius(RADIO / 2.0);
    if chosen {
        disc.fill(style.accent.background)
            .foreground(style.accent.foreground)
    } else {
        disc.border(2.0, Paint::Current(RADIO_RING))
    }
}

fn cast(shadow: Shadow) -> BoxShadow {
    BoxShadow {
        offset: Point {
            x: shadow.x,
            y: shadow.y,
        },
        blur: shadow.blur,
        spread: shadow.spread,
        color: shadow.color,
        inset: false,
    }
}

fn contrast(style: &Style) -> Contrast {
    if style.glass(Tier::Card).dark_content {
        Contrast::Light
    } else {
        Contrast::Dark
    }
}

impl<M> View<M> {
    /// A part of the desktop of `tier`: glass, tinted and rimmed as the
    /// tier is, where the style has glass, and the plain card otherwise.
    /// Either casts the tier's shadow and sets the color what is on it is
    /// drawn in. Its corners are its own.
    #[must_use]
    pub fn part(self, style: &Style, tier: Tier) -> Self {
        let depth = match tier {
            Tier::Bar => Some(style.shadows.bar),
            Tier::Card => Some(style.shadows.card),
            Tier::Dialog => Some(style.shadows.dialog),
            Tier::Menu => Some(style.shadows.menu),
            Tier::Backdrop => None,
        };
        let part = if style.glass {
            let glass = style.glass(tier);
            self.glass(Glass {
                frost: glass.frost,
                contrast: contrast(style),
                opacity: 1.0,
            })
            .fill(glass.fill)
            .foreground(glass.foreground)
            .border(1.0, glass.rim)
        } else if tier == Tier::Backdrop {
            self.fill(style.backdrop.background)
                .foreground(style.card.foreground)
        } else {
            self.fill(style.card.background)
                .foreground(style.card.foreground)
                .border(1.0, style.card.rim)
        };
        match depth {
            Some(depth) => part.box_shadow(cast(depth)),
            None => part,
        }
    }

    /// A control filled in shades of the color drawn on it, at rest,
    /// under the pointer and pressed. One `on_glass`, set into a part's
    /// glass, is glass too, a little more blurred and rimmed, and filled
    /// lightly enough for it to show.
    #[must_use]
    pub fn control(self, style: &Style, on_glass: bool) -> Self {
        let shades = style.controls(on_glass && style.glass);
        self.hovered_fill(Paint::Current(shades.hover))
            .pressed_fill(Paint::Current(shades.pressed))
            .set_in(style, on_glass, shades.fill)
    }

    /// A control pressed as its component says, for one whose presses a
    /// view around it reads, as a key of a keyboard: filled at rest or
    /// pressed, and never for the pointer over it.
    #[must_use]
    pub fn held_control(self, style: &Style, on_glass: bool, pressed: bool) -> Self {
        let shades = style.controls(on_glass && style.glass);
        let fill = if pressed { shades.pressed } else { shades.fill };
        self.set_in(style, on_glass, fill)
    }

    fn set_in(self, style: &Style, on_glass: bool, fill: f32) -> Self {
        let control = self.fill(Paint::Current(fill));
        if !(on_glass && style.glass) {
            return control;
        }
        let inset = style.inset();
        control.border(1.0, inset.rim)
    }

    /// A control with no fill at rest, filled only under the pointer and
    /// pressed.
    #[must_use]
    pub fn flat_control(self, style: &Style) -> Self {
        let shades = style.controls(false);
        self.hovered_fill(Paint::Current(shades.hover))
            .pressed_fill(Paint::Current(shades.pressed))
    }

    /// Selected or active control in the accent color; on glass it tints
    /// the backdrop so glass remains visible.
    #[must_use]
    pub fn chosen(self, style: &Style, on_glass: bool) -> Self {
        let fill = if on_glass && style.glass {
            style.glass(Tier::Card).accent
        } else {
            style.accent.background
        };
        self.fill(fill)
            .hovered_fill(fill)
            .pressed_fill(fill)
            .foreground(style.accent.foreground)
    }

    /// A control that destroys what it is for, in libadwaita's red.
    #[must_use]
    pub fn destructive(self, style: &Style, on_glass: bool) -> Self {
        let fill = if on_glass && style.glass {
            style.glass(Tier::Card).destructive
        } else {
            style.destructive.background
        };
        self.fill(fill)
            .hovered_fill(fill)
            .pressed_fill(fill)
            .foreground(style.destructive.foreground)
    }
}

#[cfg(test)]
#[expect(clippy::float_cmp, reason = "colours are compared as they were given")]
mod tests {
    use meridian_canvas::{Edit, NodeData};
    use meridian_style::{Choices, Scheme, Style, Tier};

    use crate::{draw::drawn_edits, view::empty};

    fn style(glass: bool) -> Style {
        Style::new(Choices {
            scheme: Scheme::Dark,
            glass,
            ..Choices::default()
        })
    }

    fn nodes(edits: &[Edit]) -> Vec<&NodeData> {
        edits
            .iter()
            .filter_map(|edit| match edit {
                Edit::Node { node, .. } => Some(node),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_part_is_glass_while_the_style_has_it_and_a_card_otherwise() {
        let glassy = style(true);
        let edits = drawn_edits(empty::<()>().part(&glassy, Tier::Bar), 100.0, 40.0);
        let nodes = nodes(&edits);
        let glass = nodes.iter().find_map(|node| match node {
            NodeData::Glass(glass) => Some(glass),
            _ => None,
        });
        assert_eq!(glass.map(|glass| glass.frost), Some(3));
        let fill = nodes.iter().find_map(|node| match node {
            NodeData::Rectangle(rectangle) => Some(rectangle),
            _ => None,
        });
        let fill = fill.expect("a fill");
        assert_eq!(fill.color, glassy.glass(Tier::Bar).fill);
        assert!(nodes.iter().any(|node| matches!(node, NodeData::Shadow(_))));

        let plain = style(false);
        let edits = drawn_edits(empty::<()>().part(&plain, Tier::Bar), 100.0, 40.0);
        let nodes = self::nodes(&edits);
        assert!(!nodes.iter().any(|node| matches!(node, NodeData::Glass(_))));
        let fill = nodes.iter().find_map(|node| match node {
            NodeData::Rectangle(rectangle) => Some(rectangle),
            _ => None,
        });
        let fill = fill.expect("a fill");
        assert_eq!(fill.color, plain.card.background);
        assert_eq!(fill.border.map(|border| border.color), Some(plain.card.rim));
    }

    #[test]
    fn a_control_is_shaded_in_what_is_drawn_on_it() {
        let style = style(false);
        let edits = drawn_edits(
            empty::<()>().foreground([1.0; 4]).control(&style, true),
            100.0,
            40.0,
        );
        let fill = nodes(&edits).into_iter().find_map(|node| match node {
            NodeData::Rectangle(rectangle) => Some(rectangle.color),
            _ => None,
        });
        // Without glass, a control set into a part is filled as any other.
        assert_eq!(fill, Some([1.0, 1.0, 1.0, 0.1]));
    }

    #[test]
    fn a_held_control_is_filled_pressed_as_its_component_says() {
        let style = style(false);
        let fill = |pressed| {
            let edits = drawn_edits(
                empty::<()>()
                    .foreground([1.0; 4])
                    .held_control(&style, true, pressed),
                100.0,
                40.0,
            );
            nodes(&edits).into_iter().find_map(|node| match node {
                NodeData::Rectangle(rectangle) => Some(rectangle.color),
                _ => None,
            })
        };
        assert_eq!(fill(false), Some([1.0, 1.0, 1.0, 0.1]));
        assert_eq!(fill(true), Some([1.0, 1.0, 1.0, 0.22]));
    }

    #[test]
    fn a_radio_chosen_is_an_accent_disc_with_a_dot_and_otherwise_a_faint_ring() {
        let dark = style(false);
        let rectangles = |chosen| {
            let edits = drawn_edits(super::radio::<()>(&dark, chosen), 20.0, 20.0);
            nodes(&edits)
                .into_iter()
                .filter_map(|node| match node {
                    NodeData::Rectangle(rectangle) => Some(*rectangle),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let chosen = rectangles(true);
        assert_eq!(chosen[0].color, dark.accent.background);
        assert_eq!(chosen[0].radii, [10.0; 4]);
        assert_eq!(chosen[1].color, dark.accent.foreground);
        assert_eq!(chosen[1].rect.width, 8.0);
        let ring = rectangles(false)[0];
        let border = ring.border.expect("a ring");
        assert_eq!(border.width, 2.0);
        assert_eq!(border.color[3], 0.15);
    }
}
