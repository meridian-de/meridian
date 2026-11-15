//! How the panel and the dock look along the display edge they are on, in
//! the styles `org.meridian.panel` and `org.meridian.dock` each set: across
//! the display in the session's colors or a color chosen, as islands or
//! a whole bar floating clear of the edge, or hung from the edge with its
//! ends flaring into it.

use meridian_toolkit::{
    Align, BoxShadow, Insets, Paint, Segment, Spring, Trace, View, Widget, WidgetInput,
    WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion,
    canvas::{Color, Point},
    empty, overlay, path, stack,
    style::{Style, Tier},
};

/// How far an attached part's free corners round, and flare into the edge.
pub const ATTACHED_RADIUS: f32 = 12.0;
const SCHEME_FILL: f32 = 0.88;
const ISLAND_FILL: f32 = 0.92;
const SCHEME_LINE: f32 = 0.08;
const ISLAND_RIM: f32 = 0.06;
const FLARE_STEPS: u16 = 12;

/// The display edge a part is along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

/// The styles a part along an edge is drawn in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Look {
    /// Across the display, glass where the session has it.
    Scheme,
    /// Across the display in a color chosen.
    Solid(Color),
    /// Islands of their own, floating clear of the edge.
    Floating,
    /// Whole, floating clear of the edge.
    FloatingBar,
    /// Hung from the edge, flaring into it.
    Attached,
    /// No plate at all, what is on it light or dark by what is behind.
    Transparent,
    /// Filled with the color along the top of the window below it, and
    /// Transparent where no window is.
    AppColor,
}

/// Whether what is behind a part with no plate reads as light or dark,
/// which what is on it is drawn against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Shade {
    #[default]
    Dark,
    Light,
}

impl Shade {
    /// What `light`, from 0 to 1, makes of what was `self`: it goes over
    /// only past a margin either side of the middle, so that what is
    /// behind hovering about it does not flicker.
    pub fn after(self, light: f32) -> Self {
        if light >= 0.55 {
            Self::Light
        } else if light <= 0.45 {
            Self::Dark
        } else {
            self
        }
    }

    /// What `color` reads as, by whichever of white and black shows more
    /// on it.
    pub fn of(color: Color) -> Self {
        if text_on(color)[0] > 0.5 {
            Self::Dark
        } else {
            Self::Light
        }
    }

    /// What is drawn over it: white over dark, near black over light.
    pub fn foreground(self) -> Color {
        match self {
            Self::Dark => [1.0, 1.0, 1.0, 1.0],
            Self::Light => [0.11, 0.11, 0.13, 1.0],
        }
    }
}

impl Look {
    /// The style named `style`, `solid` its color as "#rrggbb" where it is
    /// one of a color chosen.
    pub fn named(style: &str, solid: &str) -> Self {
        match style {
            "solid" => Self::Solid(
                meridian_accent::parse(solid).map_or([0.0, 0.0, 0.0, 1.0], meridian_accent::rgba),
            ),
            "floating" => Self::Floating,
            "floating-bar" => Self::FloatingBar,
            "attached" => Self::Attached,
            "transparent" => Self::Transparent,
            "app-color" => Self::AppColor,
            _ => Self::Scheme,
        }
    }

    pub fn casts(self) -> bool {
        matches!(self, Self::Floating | Self::FloatingBar | Self::Attached)
    }

    pub fn floats(self) -> bool {
        matches!(self, Self::Floating | Self::FloatingBar)
    }

    /// Whether it is glass, while the session's style has glass.
    pub fn glass(self) -> bool {
        !matches!(self, Self::Solid(_) | Self::Transparent | Self::AppColor)
    }

    /// Whether it has no plate of its own: what is on it is drawn light or
    /// dark by what is behind.
    pub fn plateless(self) -> bool {
        matches!(self, Self::Transparent | Self::AppColor)
    }
}

/// `part` across the display along `edge`, in the session's colors or
/// glass, a line along its free side where it is not glass.
pub fn across<M>(style: &Style, edge: Edge, part: View<M>) -> View<M> {
    if style.glass {
        return part.part(Tier::Bar).radius(0.0);
    }
    let window = style.dialog;
    part.background(alpha(window.background, SCHEME_FILL))
        .foreground(window.foreground)
        .box_shadow(line_inside(edge, alpha(window.foreground, SCHEME_LINE)))
}

/// `part` across the display in `color`, its text whichever of white and
/// black shows more on it.
pub fn solid<M>(part: View<M>, color: Color) -> View<M> {
    part.background(color).foreground(text_on(color))
}

/// `part` filled with `color`, taken from the window it runs on into,
/// gliding to the next it is given, what is on it white or near black,
/// whichever shows more.
pub fn tinted<M>(part: View<M>, color: Color) -> View<M> {
    plateless(
        part.background(color).color_transition(Spring::SWIFT),
        Shade::of(color),
    )
}

/// `part` with no plate, what is on it drawn for `shade` behind it, going
/// over to the other with a short cross-fade.
pub fn plateless<M>(part: View<M>, shade: Shade) -> View<M> {
    stack(shade, [part.foreground(shade.foreground()).key(shade)])
        .crossfade(Spring::SWIFT)
        .into()
}

/// An island, or a floating bar, rimmed and casting the bar tier's shadow
/// in the session's window color, or glass where the session has it.
pub fn plain_or_glass<M>(style: &Style, part: View<M>) -> View<M> {
    if style.glass {
        return part.part(Tier::Bar);
    }
    let window = style.dialog;
    part.background(alpha(window.background, ISLAND_FILL))
        .foreground(window.foreground)
        .border(1.0, alpha(window.foreground, ISLAND_RIM))
        .box_shadow(depth(style))
}

/// A part hung from `edge`, `deep` from it and as long as it is
/// given, its corners away from the edge round and those at the edge
/// flaring `flare` into it beyond its ends, all in its color, glass or
/// not, `content` on it.
pub fn attached<M: 'static>(
    style: &Style,
    edge: Edge,
    flare: f32,
    deep: f32,
    content: View<M>,
) -> View<M> {
    let (fill, foreground) = if style.glass {
        let glass = style.glass(Tier::Bar);
        (glass.fill, glass.foreground)
    } else {
        (style.dialog.background, style.dialog.foreground)
    };
    // Top left, top right, bottom right, bottom left: which meet the edge.
    let at_edge = match edge {
        Edge::Top => [true, true, false, false],
        Edge::Bottom => [false, false, true, true],
        Edge::Left => [true, false, false, true],
        Edge::Right => [false, true, true, false],
    };
    let radii = at_edge.map(|at| if at { 0.0 } else { ATTACHED_RADIUS });
    let mut body = vec![];
    if style.glass {
        body.push(
            empty()
                .tier_glass(Tier::Bar)
                .radii(at_edge.map(|at| if at { -flare } else { ATTACHED_RADIUS })),
        );
    }
    body.push(
        empty()
            .background(fill)
            .radii(radii)
            .box_shadow(depth(style)),
    );
    if style.glass {
        // Its rim runs along its free side alone: along the others it
        // meets the edge and its flares.
        body.push(
            empty()
                .radii(radii)
                .box_shadow(line_inside(edge, style.glass(Tier::Bar).rim)),
        );
    }
    body.push(content);
    let along = matches!(edge, Edge::Top | Edge::Bottom);
    // Over each other, the flares at the ends: in a row the body would be
    // given all it takes, past the room there is.
    let body = overlay(body);
    let body = if along {
        body.min_size(0.0, deep).margin(Insets {
            right: flare,
            left: flare,
            ..Insets::default()
        })
    } else {
        body.min_size(deep, 0.0).margin(Insets {
            top: flare,
            bottom: flare,
            ..Insets::default()
        })
    }
    .input_region();
    let (start, end) = match edge {
        Edge::Top => ((Align::Start, Align::Start), (Align::End, Align::Start)),
        Edge::Bottom => ((Align::Start, Align::End), (Align::End, Align::End)),
        Edge::Left => ((Align::Start, Align::Start), (Align::Start, Align::End)),
        Edge::Right => ((Align::End, Align::Start), (Align::End, Align::End)),
    };
    // The flares over the body: under its glass they would be blurred
    // into it.
    overlay![
        body,
        flare_view(flare, fill, edge, true).align(start.0, start.1),
        flare_view(flare, fill, edge, false).align(end.0, end.1),
    ]
    .foreground(foreground)
}

fn flare_view<M>(width: f32, fill: Color, edge: Edge, start: bool) -> View<M> {
    if width <= 0.0 {
        return empty();
    }
    // A point of the flare's square given along the edge and away from it,
    // from its corner at the edge away from the part.
    let point = |along: f32, away: f32| {
        let along = if start { along } else { 1.0 - along };
        match edge {
            Edge::Top => (along, away),
            Edge::Bottom => (along, 1.0 - away),
            Edge::Left => (away, along),
            Edge::Right => (1.0 - away, along),
        }
    };
    let (x, y) = point(0.0, 0.0);
    let mut segments = vec![Segment::Move(x, y)];
    // Filled from the edge to the quarter circle whose middle is the
    // flare's corner away from both the edge and the part.
    for (along, away) in [(1.0, 0.0), (1.0, 1.0)] {
        let (x, y) = point(along, away);
        segments.push(Segment::Line(x, y));
    }
    for step in 1..FLARE_STEPS {
        let angle = std::f32::consts::FRAC_PI_2 * f32::from(step) / f32::from(FLARE_STEPS);
        let (x, y) = point(angle.cos(), 1.0 - angle.sin());
        segments.push(Segment::Line(x, y));
    }
    segments.push(Segment::Close);
    path(segments, Trace::Fill(Paint::Color(fill))).min_size(width, width)
}

/// The bar tier's shadow.
pub fn depth(style: &Style) -> BoxShadow {
    let shadow = style.shadows.bar;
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

fn line_inside(edge: Edge, color: Color) -> BoxShadow {
    let (x, y) = match edge {
        Edge::Top => (0.0, -1.0),
        Edge::Bottom => (0.0, 1.0),
        Edge::Left => (-1.0, 0.0),
        Edge::Right => (1.0, 0.0),
    };
    BoxShadow {
        offset: Point { x, y },
        blur: 0.0,
        spread: 0.0,
        color,
        inset: true,
    }
}

fn alpha(color: Color, amount: f32) -> Color {
    [color[0], color[1], color[2], color[3] * amount]
}

/// White or black, whichever has more contrast on `background`.
pub fn text_on(background: Color) -> Color {
    let linear = |channel: f32| {
        if channel <= 0.040_45 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = 0.2126 * linear(background[0])
        + 0.7152 * linear(background[1])
        + 0.0722 * linear(background[2]);
    if 1.05 / (luminance + 0.05) >= (luminance + 0.05) / 0.05 {
        [1.0; 4]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

#[cfg(test)]
mod tests {
    use super::text_on;

    #[test]
    fn a_colour_chosen_has_the_text_most_seen_on_it() {
        let white = text_on([0.0, 0.0, 0.0, 1.0]);
        assert!(white.iter().all(|&channel| channel > 0.99), "{white:?}");
        let black = text_on([1.0, 1.0, 0.8, 1.0]);
        assert!(
            black[..3].iter().all(|&channel| channel < 0.01),
            "{black:?}"
        );
    }
}
