//! The toolkit's own looks for a widget.

use meridian_style::Tier;

use crate::{
    controls,
    view::{Paint, Widget},
};

/// The toolkit's own looks: parts of the desktop, controls in their states, glass.
pub trait WidgetMaterial: Widget {
    // Materials: the looks of the parts of the desktop and its controls,
    // in the style of the surface the widget shows on.

    /// A part of the desktop of `tier`: glass, tinted and rimmed as the
    /// tier is, where the style has glass, and opaque otherwise, as it
    /// floats over what is under it: a menu, a popover, a tooltip or a
    /// toast as the style's floating parts are, others as an overlay.
    /// Either casts the tier's shadow and sets the color what is on it is
    /// drawn in. Its corners are its own.
    #[must_use]
    fn part(self, tier: Tier) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| {
                let plain = if tier == Tier::Menu {
                    style.floating
                } else {
                    style.overlay
                };
                controls::part(look, style, tier, plain);
            })
        })
    }

    /// A dialog over everything: glass and shadowed as [`Tier::Dialog`]
    /// parts are, and an overlay where the style has no glass.
    #[must_use]
    fn dialog(self) -> Self {
        self.with_view(move |view| {
            view.styled(|look, style| controls::part(look, style, Tier::Dialog, style.overlay))
        })
    }

    /// The glass of a part of `tier` under its fill, for one drawn in
    /// pieces of its own, where the style has glass.
    #[must_use]
    fn tier_glass(self, tier: Tier) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| {
                look.glass = style.glass.then(|| controls::tier_glass(style, tier));
            })
        })
    }

    /// Its glass, where it has any, as blurred as the glass of a part of
    /// `tier`: keys over home as blurred as the backdrop, for its icons
    /// and names not to read through them.
    #[must_use]
    fn frost_of(self, tier: Tier) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| {
                if let Some(glass) = &mut look.glass {
                    glass.frost = style.glass(tier).frost;
                }
            })
        })
    }

    /// A control filled in shades of the color drawn on it, at rest,
    /// under the pointer and pressed. One `on_glass`, set into a part's
    /// glass, is glass too, a little more blurred and rimmed, and filled
    /// lightly enough for it to show.
    #[must_use]
    fn control(self, on_glass: bool) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| controls::control(look, style, on_glass))
        })
    }

    /// A control pressed as its component says, for one whose presses a
    /// view around it reads, as a key of a keyboard: filled at rest or
    /// pressed, and never for the pointer over it.
    #[must_use]
    fn held_control(self, on_glass: bool, pressed: bool) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| {
                let shades = style.controls(on_glass && style.glass);
                let fill = if pressed { shades.pressed } else { shades.fill };
                controls::set_in(look, style, on_glass, fill);
            })
        })
    }

    /// Set into the glass of the part it is on, rimmed, where the style
    /// has glass.
    #[must_use]
    fn inset(self) -> Self {
        self.with_view(move |view| view.styled(controls::inset))
    }

    /// A control with no fill at rest, filled only under the pointer and
    /// pressed.
    #[must_use]
    fn flat_control(self) -> Self {
        self.with_view(move |view| view.styled(controls::flat))
    }

    /// A button of a bar: no fill at rest, filled under the pointer and
    /// pressed, and as pressed while the menu it opens is `open`. One
    /// `on_glass` is set into the bar's glass while it is filled.
    #[must_use]
    fn bar_control(self, on_glass: bool, open: bool) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| {
                let shades = style.controls(false);
                controls::shaded(
                    look,
                    open.then_some(shades.pressed),
                    shades.hover,
                    shades.pressed,
                );
                look.ringless = true;
                if on_glass && style.glass {
                    look.touched_only = !open;
                    controls::inset(look, style);
                }
            })
        })
    }

    /// A control filled only under the pointer, pressed, or showing the
    /// focus, which it shows by its fill alone, as a menu's item; one
    /// `on_glass` is set into the part's glass only then.
    #[must_use]
    fn item_control(self, on_glass: bool) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| {
                let on_glass = on_glass && style.glass;
                let shades = style.controls(on_glass);
                controls::shaded(look, None, shades.fill, shades.hover);
                look.focused = Some(Paint::Foreground(shades.fill).into());
                look.ringless = true;
                if on_glass {
                    look.touched_only = true;
                    controls::inset(look, style);
                }
            })
        })
    }

    /// One of icons laid out together, as the apps of a grid: filled only
    /// under the pointer, and in the pressed shade while `chosen`, set into
    /// the glass of what it is on only then. Being chosen is how it shows
    /// the focus, so it has no ring.
    #[must_use]
    fn icon_control(self, chosen: bool) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| {
                let shades = style.controls(style.glass);
                if chosen {
                    look.fill = Some(Paint::Foreground(shades.pressed).into());
                } else {
                    controls::shaded(look, None, shades.fill, shades.fill);
                }
                look.ringless = true;
                look.touched_only = !chosen;
                controls::inset(look, style);
            })
        })
    }

    /// Selected or active control in the accent color; on glass it tints
    /// the backdrop so glass remains visible.
    #[must_use]
    fn chosen(self, on_glass: bool) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| controls::chosen(look, style, on_glass))
        })
    }

    /// A tile that is on, or a choice that is chosen, tinted over the glass
    /// it is on; without glass, a tile as it is off, what is on it telling.
    #[must_use]
    fn tile_on(self) -> Self {
        self.with_view(move |view| {
            view.styled(|look, style| {
                if !style.glass {
                    controls::control(look, style, true);
                    return;
                }
                let on = style.tile_on();
                controls::inset(look, style);
                look.border = Some((1.0, on.rim.into()));
                look.fill = Some(on.fill.into());
                look.hovered = Some(on.hover.into());
                look.pressed = Some(on.pressed.into());
            })
        })
    }

    /// What is on, lit whatever is behind it, set into the glass of the
    /// part it is on; without glass, plainly in the accent.
    #[must_use]
    fn lit(self) -> Self {
        self.with_view(move |view| {
            view.styled(|look, style| {
                if !style.glass {
                    controls::chosen(look, style, false);
                    return;
                }
                let (lit, on) = style.lit();
                controls::inset(look, style);
                look.border = Some((1.0, lit.rim.into()));
                look.fill = Some(lit.fill.into());
                look.hovered = Some(lit.hover.into());
                look.pressed = Some(lit.pressed.into());
                look.foreground = Some(on.into());
            })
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

    /// A control that destroys what it is for, in the destructive red.
    #[must_use]
    fn destructive(self, on_glass: bool) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| controls::destructive(look, style, on_glass))
        })
    }
}

impl<W: Widget> WidgetMaterial for W {}
