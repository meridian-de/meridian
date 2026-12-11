//! The content of a `meridian_canvas_v1` surface: a tree of nodes the
//! compositor keeps and draws, the edits a client sends to change it, and
//! how those are written as bytes.
//!
//! # Nodes
//!
//! Coordinates are the surface's, in logical pixels, from its top left;
//! nothing shows past the surface's size. A group places what is in it: its
//! children are drawn in their order, each over the ones before, turned
//! clockwise by the group's turn about its pivot, scaled by its scale about
//! its origin, and moved by its translation. What they draw is then cut to the group's clip, passed through
//! its filter, casts its shadows under it, and is faded by its opacity, all
//! as a single composited picture instead of per-child. A group's children are given apart from the group
//! itself, so a group's values change without its children being sent
//! again.
//!
//! A sticky group stays in sight in the nearest group above it with a
//! clip, as a section's heading does while its section scrolls: it is
//! moved down as far as it takes to keep it no higher than its top below
//! that clip's top, but never past its until, the most its translation
//! goes down to in the group it is in. It is drawn over what is in that
//! clipped group outside its composited picture.
//!
//! Colors are sRGB with straight alpha, each channel from 0 to 1. Radii
//! round the corners top left, top right, bottom right, bottom left.
//!
//! # Animations
//!
//! An animation takes a channel of a node (a group's translation, scale,
//! turn or opacity, a shape's bounds, a color) from where it is shown to a target
//! along a curve: a spring as `meridian-motion` has them, critically damped
//! and taking about its response to arrive, a decay, which goes to its
//! target as a fling does, fastest at first and slowing by its rate each
//! second, a shake, swinging about its target as what is refused shakes
//! in `meridian-motion`, a leap, out from its target and back as an icon
//! leaps while its app starts, a sweep, going between its target and a
//! span past it as a line too long for its room slides, or a wave, going
//! about its target as the sum of its sines, as bars do while something
//! plays. A sweep and a wave go on until another animation of the channel
//! takes their place. The node's value is the target from then on: an edit giving the
//! same value leaves the animation running, an edit giving another sets
//! the value at once and ends it. An animation sent while another runs on
//! the same channel starts from where that one shows the value, a spring at
//! that one's velocity unless one is given; a leap sent while one of the
//! same height and period leaps to the same target only tells that one
//! when to land. [`Motion`] works out where an animation is at a time, as
//! the compositor does.
//!
//! # Edits as bytes
//!
//! A commit's edits are written one after another, each a byte naming it
//! followed by its values, all little-endian: `u8`, `u32`, and `f32`, which
//! must be finite. A node id is a `u32` other than 0. An option is a `u8`, 0
//! or 1, and the value when 1; a list is a `u32` count and its items; a
//! string a `u32` length and as many bytes of UTF-8. A rectangle is four
//! `f32`: x, y, width, height; radii and colors are four `f32`.
//!
//! | Byte | Edit | Values |
//! |------|------|--------|
//! | 1 | size | width `u32`, height `u32` |
//! | 2 | root | id, or 0 for none |
//! | 3 | destroy | id |
//! | 4 | children | group's id, list of ids |
//! | 5 | animate | id, channel `u8`, target, velocity option, curve, cookie `u32` |
//! | 16 | group | id, translation x y, scale x y, turn, pivot x y, opacity, clip option (rectangle, radii, fade across, fade down), filter option (blur, brightness, saturation), list of shadows (x, y, blur, color), sticky option (top, until) |
//! | 17 | rectangle | id, rectangle, radii, color, bottom color option, border option (width, color) |
//! | 18 | shadow | id, rectangle, radii, x, y, blur, spread, color, inset `u8` |
//! | 19 | glass | id, rectangle, radii, opacity, contrast `u8`, frost `u8` |
//! | 20 | text | id, x, y, font `u32`, size, color, list of glyphs (id `u32`, x, y) |
//! | 21 | icon | id, rectangle, a count of names, each a string, four colors |
//! | 22 | image | id, rectangle, image `u32`, source rectangle option, radii, blocks `u8` |
//! | 23 | path | id, list of elements, paint |
//! | 24 | spinner | id, rectangle, color |
//! | 25 | synthesized text | id, x, y, font `u32`, size, color, skew `f32`, embolden `u8`, list of glyphs (id `u32`, x, y) |
//!
//! A channel is 0 translation (two values), 1 scale (two), 2 opacity (one),
//! 3 bounds (four) or 4 color (four); its target and velocity hold as many
//! `f32`. A curve is a `u8`, 0 for a spring followed by its response in
//! seconds, 1 for a decay followed by its rate, 2 for a shake followed by
//! its swing, as many `f32` as the channel has, which keeps the target
//! within the channel's bounds swung either way, or 3 for a leap followed by
//! its height, as many `f32` as the channel has, which keeps the target
//! within its bounds at the top of a leap, its period in seconds and the
//! leaps it lands after as a `u32`; only a spring takes a velocity.
//! A curve 4 is a sweep followed by its span, as many `f32` as the channel
//! has, which keeps the target within its bounds at the far end, then the
//! seconds it crosses in and waits at each end; 5 is a wave followed by
//! its swing, as many `f32` as the channel has, then three sines, each its
//! frequency in radians a second, amplitude and phase in radians, which
//! keep the target within its bounds swung either way by as much as the
//! amplitudes add up to. A curve 7 follows a finger, followed by how many
//! seconds before the commit the finger put it at the target, at most a
//! second. A cookie of 0 asks for no word of the end.
//!
//! A path element is a `u8`, 0 move, 1 line, 2 quadratic, 3 cubic or 4
//! close, followed by its points' coordinates (one, one, two, three or no
//! points). A paint is a `u8`: 0 fill, followed by its rule `u8` (0 nonzero,
//! 1 even-odd) and color; 1 stroke, followed by its width, cap `u8` (0
//! butt, 1 round, 2 square), join `u8` (0 miter, 1 round, 2 bevel), miter
//! limit, list of dash lengths, dash offset and color.
//!
//! Each value has the bounds [`limits`] gives, and the edits of a commit
//! must keep the tree whole: [`Tree::apply`] says what breaks it.

pub mod limits;
mod motion;
mod tree;
mod wire;

use std::num::NonZeroU32;

pub use motion::Motion;
pub use tree::{Effect, Invalid, Node, Tree};
pub use wire::{Decoder, Malformed};

/// A node, named by the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub NonZeroU32);

/// A font made from the canvas' manager, by its handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FontId(pub u32);

/// An image made from the canvas' manager, by its handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ImageId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Top left, top right, bottom right, bottom left.
pub type Radii = [f32; 4];

/// Red, green, blue and alpha, sRGB, alpha straight.
pub type Color = [f32; 4];

/// One edit of a canvas.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    /// The surface's size, in whole logical pixels.
    Size {
        width: u32,
        height: u32,
    },
    /// The node drawn as the surface's content.
    Root(Option<NodeId>),
    /// A node made, or given new values.
    Node {
        id: NodeId,
        node: NodeData,
    },
    /// A group's children, in the order they are drawn, in place of those
    /// it had.
    Children {
        group: NodeId,
        children: Vec<NodeId>,
    },
    Destroy(NodeId),
    Animate(Animation),
}

/// What a node draws, and with what.
#[derive(Debug, Clone, PartialEq)]
pub enum NodeData {
    Group(Group),
    Rectangle(Rectangle),
    Shadow(Shadow),
    Glass(Glass),
    Text(Text),
    Icon(Icon),
    Image(Image),
    Path(Path),
    Spinner(Spinner),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    pub translation: Point,
    pub scale: Point,
    /// Clockwise, in degrees.
    pub turn: f32,
    /// What it turns about, in its own coordinates.
    pub pivot: Point,
    pub opacity: f32,
    pub clip: Option<Clip>,
    pub filter: Option<Filter>,
    /// Cast by what the group draws, under it.
    pub shadows: Vec<DropShadow>,
    pub sticky: Option<Sticky>,
}

/// How a sticky group keeps in sight: no higher than `top` below the clip
/// of the nearest group above it with one, moved down to no further than
/// a translation of `until` down.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sticky {
    pub top: f32,
    pub until: f32,
}

impl Default for Group {
    fn default() -> Self {
        Self {
            translation: Point::default(),
            scale: Point { x: 1.0, y: 1.0 },
            turn: 0.0,
            pivot: Point::default(),
            opacity: 1.0,
            clip: None,
            filter: None,
            shadows: Vec::new(),
            sticky: None,
        }
    }
}

/// A rounded rectangle what is in a group is cut to, in the group's own
/// coordinates. What reaches past its left or right side fades out inside
/// that side over as many pixels as it reaches past, `fade.x` at most, and
/// past its top or bottom over `fade.y` at most.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clip {
    pub rect: Rect,
    pub radii: Radii,
    pub fade: Point,
}

/// What a group's picture is passed through: blurred by a Gaussian whose
/// standard deviation is `blur` logical pixels, as CSS's `blur()` filter,
/// its brightness and saturation multiplied.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Filter {
    pub blur: f32,
    pub brightness: f32,
    pub saturation: f32,
}

/// The shape of what a group draws, moved, blurred and in a color. The
/// blur is a radius as CSS's `drop-shadow()` has it: twice the standard
/// deviation of the Gaussian.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropShadow {
    pub offset: Point,
    pub blur: f32,
    pub color: Color,
}

/// A filled rounded rectangle, with a border drawn inside its edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rectangle {
    pub rect: Rect,
    pub radii: Radii,
    /// Its color, or the color at its top edge with a bottom one.
    pub color: Color,
    /// The color at its bottom edge, which the top one shades into
    /// straight down; an animation of its color leaves it as it is.
    pub bottom: Option<Color>,
    pub border: Option<Border>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Border {
    pub width: f32,
    pub color: Color,
}

/// The shadow of a rounded rectangle: cast outside it, or, inset, inside
/// it, as CSS's box-shadow. The blur is a radius, twice the standard
/// deviation of the Gaussian; the spread grows the shape cast (shrinks it,
/// inset) and its corners' radii with it, as CSS has them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    pub rect: Rect,
    pub radii: Radii,
    pub offset: Point,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
    pub inset: bool,
}

/// What is behind the surface seen through a pane of glass, blurred, over
/// what the canvas drew before it. Groups above it move, scale, fade and
/// cut it square, but their rounded clips, filters and shadows leave it
/// be: in a group drawn as one picture, it goes under that picture. A
/// negative radius curves its corner the other way, the edge above or
/// below reaching that far out past the side, as where a bar meets the
/// edge it hangs from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glass {
    pub rect: Rect,
    pub radii: Radii,
    pub opacity: f32,
    pub contrast: Contrast,
    /// From 1, a little blurred, to [`limits::FROST`].
    pub frost: u8,
    /// How far up from its bottom edge it fades out, so that what is under
    /// it shows sharp again below; 0 for a sharp edge.
    pub fade: f32,
}

/// What goes over glass, which what shows through is kept apart from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Contrast {
    #[default]
    None,
    /// Light content: what shows through is kept dark enough.
    Dark,
    /// Dark content: what shows through is kept light enough.
    Light,
}

/// Glyphs of one font at one size, placed from a point on their baseline.
/// Each is drawn from its outline at the size it shows at on each output,
/// its pen on a whole pixel down and a quarter pixel across, fitted to the
/// pixel grid as the session's font hinting says.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub origin: Point,
    pub font: FontId,
    /// In logical pixels.
    pub size: f32,
    pub color: Color,
    /// Synthetic oblique slant in degrees, positive leaning right.
    pub skew: f32,
    /// Synthetic bold outline thickening.
    pub embolden: bool,
    pub glyphs: Vec<Glyph>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glyph {
    pub id: u32,
    /// From the text's origin.
    pub offset: Point,
}

/// An icon from the session's icon theme, filling its rectangle. A
/// symbolic one is drawn in its colors: the foreground, then those for
/// success, warning and error.
#[derive(Debug, Clone, PartialEq)]
pub struct Icon {
    pub rect: Rect,
    /// Its names, the first the theme has drawn: as a file's type names
    /// its own icon, then more generic ones.
    pub names: Vec<String>,
    pub palette: [Color; 4],
}

/// Something going on: a faint ring centered in its rectangle, as large as
/// fits up to 64 pixels across, and an arc going round it, growing and
/// shrinking, in its color. The arc moves from when the node is made, for
/// as long as it is shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spinner {
    pub rect: Rect,
    pub color: Color,
}

/// Orthogonal orientation applied when sampling an image or reporting a
/// display output's rotation, matching `wl_output::Transform`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Transform {
    #[default]
    Normal,
    _90,
    _180,
    _270,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
}

impl Transform {
    /// Its wire value in `wl_output::Transform` and the canvas wire format.
    #[must_use]
    pub const fn wire(self) -> u8 {
        match self {
            Self::Normal => 0,
            Self::_90 => 1,
            Self::_180 => 2,
            Self::_270 => 3,
            Self::Flipped => 4,
            Self::Flipped90 => 5,
            Self::Flipped180 => 6,
            Self::Flipped270 => 7,
        }
    }

    /// Decodes a wire value (`0..=7`).
    #[must_use]
    pub const fn from_wire(wire: u8) -> Option<Self> {
        match wire {
            0 => Some(Self::Normal),
            1 => Some(Self::_90),
            2 => Some(Self::_180),
            3 => Some(Self::_270),
            4 => Some(Self::Flipped),
            5 => Some(Self::Flipped90),
            6 => Some(Self::Flipped180),
            7 => Some(Self::Flipped270),
            _ => None,
        }
    }

    /// Whether this transform swaps width and height.
    #[must_use]
    pub const fn swaps_axes(self) -> bool {
        matches!(
            self,
            Self::_90 | Self::_270 | Self::Flipped90 | Self::Flipped270
        )
    }

    /// Whether this transform mirrors horizontally.
    #[must_use]
    pub const fn flipped(self) -> bool {
        matches!(
            self,
            Self::Flipped | Self::Flipped90 | Self::Flipped180 | Self::Flipped270
        )
    }

    /// Rotation in degrees (`0`, `90`, `180`, or `270`) applied to buffer
    /// content when shown (clockwise on screen, matching `wl_output::Transform`).
    #[must_use]
    pub const fn degrees(self) -> u32 {
        match self {
            Self::Normal | Self::Flipped => 0,
            Self::_90 | Self::Flipped90 => 90,
            Self::_180 | Self::Flipped180 => 180,
            Self::_270 | Self::Flipped270 => 270,
        }
    }
}

/// An image stretched over its rectangle, the part of it given by the
/// source in its pixels, or all of it. With blocks, it is drawn in squares
/// that many of its pixels a side from the source's top left, each the
/// mean of the pixels in it, which makes what it shows unreadable.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Image {
    pub rect: Rect,
    pub image: ImageId,
    pub source: Option<Rect>,
    pub radii: Radii,
    pub blocks: u8,
    pub transform: Transform,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    pub elements: Vec<PathElement>,
    pub paint: Paint,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PathElement {
    Move(Point),
    Line(Point),
    Quadratic(Point, Point),
    Cubic(Point, Point, Point),
    Close,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Paint {
    Fill { rule: FillRule, color: Color },
    Stroke(Stroke),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillRule {
    NonZero,
    EvenOdd,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stroke {
    pub width: f32,
    pub cap: Cap,
    pub join: Join,
    pub miter_limit: f32,
    /// Lengths on and off, in turn, an odd number of them taken twice over
    /// as SVG does; none for a solid line.
    pub dashes: Vec<f32>,
    pub dash_offset: f32,
    pub color: Color,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Join {
    Miter,
    Round,
    Bevel,
}

/// A node's channel moving to a target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Animation {
    pub node: NodeId,
    pub channel: Channel,
    /// As many values as the channel has, the rest 0.
    pub target: [f32; 4],
    /// Per value per second, for a spring; none keeps the velocity it is
    /// moving at.
    pub velocity: Option<[f32; 4]>,
    pub curve: Curve,
    /// Told when it ends, unless 0.
    pub cookie: u32,
}

/// What of a node an animation moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Channel {
    /// A group's, x and y.
    Translation,
    /// A group's, x and y.
    Scale,
    /// A group's.
    Turn,
    /// A group's or glass'.
    Opacity,
    /// The rectangle of a rectangle, shadow, glass, icon, image or
    /// spinner, or of a group's clip: x, y, width and height.
    Bounds,
    /// The color of a rectangle, shadow, text or spinner, or an icon's
    /// foreground.
    Color,
}

impl Channel {
    pub const ALL: [Self; 6] = [
        Self::Translation,
        Self::Scale,
        Self::Turn,
        Self::Opacity,
        Self::Bounds,
        Self::Color,
    ];

    /// How many values it has.
    pub const fn count(self) -> usize {
        match self {
            Self::Translation | Self::Scale => 2,
            Self::Turn | Self::Opacity => 1,
            Self::Bounds | Self::Color => 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Curve {
    /// A critically damped spring, arriving in about this many seconds.
    Spring { response: f32 },
    /// Going to the target from `x` as a fling does, at
    /// `target - (target - x) e^(-rate t)`.
    Decay { rate: f32 },
    /// Shaking about the target as what is refused does: out to
    /// `target + swing` first, back across and out the other way, each
    /// swing smaller, at rest on the target 450 ms on.
    Shake { swing: [f32; 4] },
    /// Leaping out to `target + height` and back along a parabola, a leap
    /// every `period` seconds, as an icon does while its app starts; the
    /// first goes from `x` to the target. It comes to rest on the target
    /// after `leaps` leaps, or goes on while `leaps` is 0. Another leap of
    /// the same height and period to the same target, sent while it goes,
    /// changes only how many leaps it comes to rest after, counted from its
    /// start, and never before the leap it is in comes down.
    Leap {
        height: [f32; 4],
        period: f32,
        leaps: u32,
    },
    /// Going between the target and `target + span` and back, as a line
    /// too long for its room slides: waiting `wait` seconds at each end
    /// and crossing in `travel`, eased in and out. Its first wait is at
    /// the target, which it comes to from `x` over that wait.
    Sweep {
        span: [f32; 4],
        travel: f32,
        wait: f32,
    },
    /// Going about the target, out to `target + swing` times the sum of
    /// `sines`, as bars do while something plays. It takes over from `x`
    /// within its first few tenths of a second.
    Wave { swing: [f32; 4], sines: [Sine; 3] },
    /// Following a finger that put the channel at the target `ago` seconds
    /// before the commit: drawn where the finger had it a like time before
    /// each refresh, between the places it put it, or on from the last two
    /// no further than half the time between them, as Meridian draws a
    /// window the pointer drags. Drawn at the newest place as each comes, a
    /// finger reporting less often than the display refreshes leaves some
    /// refreshes standing still. Another followed animation of the channel
    /// adds its place to this one's, which comes to rest at the target once
    /// the finger rests.
    Follow { ago: f32 },
}

/// One sine of a wave: its frequency in radians a second, how far it goes
/// either way as a share of the wave's swing, and where it starts, in
/// radians.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sine {
    pub frequency: f32,
    pub amplitude: f32,
    pub phase: f32,
}
