//! What a component shows, described anew from its state each time it
//! changes: boxes of other views, labels, and how each is laid out and
//! painted.

mod map;

use std::{
    any::Any,
    hash::{BuildHasher, Hash},
    ops::Range,
    panic::Location,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use meridian_canvas::{Color, Contrast, Driver, DropShadow, Filter, Point, Sine};
use meridian_motion::Spring;
use meridian_style::{Style, Tier};
use meridian_text::Font;
pub use xkbcommon::xkb::Keysym;

pub use crate::entry::Secret;
use crate::{
    access::{Access, Role, Value},
    controls,
    haptics::Haptic,
    image::Image,
    widgets,
};

/// Names a view among its siblings, so that it keeps what it is shown
/// with while they come and go around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key(u64);

impl Key {
    pub fn of(value: impl Hash) -> Self {
        // A hasher with fixed keys: the same value names the same view
        // each time it is described.
        Self(std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default().hash_one(value))
    }
}

/// What a press asks of the window a view is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowControl {
    /// As large as it goes, or back as it was.
    Maximize,
    /// Out of sight, until it is brought back.
    Minimize,
}

/// What the pointer looks like: the arrow, a hand over what opens, a
/// caret over text, a cross to choose a point, arrows to move or to resize
/// by an edge or a corner, and a hand to grab and holding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Cursor {
    #[default]
    Default,
    Pointer,
    Text,
    Crosshair,
    Move,
    Grab,
    Grabbing,
    NotAllowed,
    NorthResize,
    NorthEastResize,
    EastResize,
    SouthEastResize,
    SouthResize,
    SouthWestResize,
    WestResize,
    NorthWestResize,
}

/// Across or down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    Across,
    Down,
}

/// Which way a finger goes to take a layer shut or open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Swipe {
    Down,
    Up,
}

/// A layer of the shell the compositor takes open with a finger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pulled {
    Search,
    ControlCenter,
}

impl Axis {
    pub(crate) fn other(self) -> Self {
        match self {
            Self::Across => Self::Down,
            Self::Down => Self::Across,
        }
    }
}

/// Where a view goes in the room it is given, along one axis.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Align {
    /// All of it.
    #[default]
    Fill,
    Start,
    Center,
    End,
    /// This share of the way from the start to the end, from 0 to 1: a
    /// slider's knob.
    Fraction(f32),
}

/// Room around a view, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Insets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Insets {
    /// The same room on every side.
    pub fn all(each: impl Into<Length>) -> Self {
        let each = each.into().0;
        Self {
            top: each,
            right: each,
            bottom: each,
            left: each,
        }
    }

    /// Room on each side, clockwise from the top.
    pub fn new(
        top: impl Into<Length>,
        right: impl Into<Length>,
        bottom: impl Into<Length>,
        left: impl Into<Length>,
    ) -> Self {
        Self {
            top: top.into().0,
            right: right.into().0,
            bottom: bottom.into().0,
            left: left.into().0,
        }
    }

    /// Room on the left and the right.
    pub fn x(each: impl Into<Length>) -> Self {
        let each = each.into().0;
        Self {
            right: each,
            left: each,
            ..Self::default()
        }
    }

    /// Room above and below.
    pub fn y(each: impl Into<Length>) -> Self {
        let each = each.into().0;
        Self {
            top: each,
            bottom: each,
            ..Self::default()
        }
    }

    /// It with `top` above.
    #[must_use]
    pub fn top(self, top: impl Into<Length>) -> Self {
        Self {
            top: top.into().0,
            ..self
        }
    }

    /// It with `right` on the right.
    #[must_use]
    pub fn right(self, right: impl Into<Length>) -> Self {
        Self {
            right: right.into().0,
            ..self
        }
    }

    /// It with `bottom` below.
    #[must_use]
    pub fn bottom(self, bottom: impl Into<Length>) -> Self {
        Self {
            bottom: bottom.into().0,
            ..self
        }
    }

    /// It with `left` on the left.
    #[must_use]
    pub fn left(self, left: impl Into<Length>) -> Self {
        Self {
            left: left.into().0,
            ..self
        }
    }

    pub(crate) fn along(&self, axis: Axis) -> f32 {
        match axis {
            Axis::Across => self.left + self.right,
            Axis::Down => self.top + self.bottom,
        }
    }
}

macro_rules! insets_from {
    ($($number:ty),*) => {$(
        impl From<$number> for Insets {
            fn from(each: $number) -> Self {
                Self::all(each)
            }
        }
    )*};
}

insets_from!(Length, f32, f64, i32, u32);

/// A length in logical pixels, given as a whole number or a fraction:
/// `spacing(12)` and `spacing(12.5)` both take one.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Default)]
pub struct Length(pub f32);

impl From<f32> for Length {
    fn from(pixels: f32) -> Self {
        Self(pixels)
    }
}

impl From<f64> for Length {
    fn from(pixels: f64) -> Self {
        Self(pixels as f32)
    }
}

impl From<i32> for Length {
    fn from(pixels: i32) -> Self {
        Self(pixels as f32)
    }
}

impl From<u32> for Length {
    fn from(pixels: u32) -> Self {
        Self(pixels as f32)
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Layout {
    pub(crate) margin: Insets,
    pub(crate) padding: Insets,
    pub(crate) align: [Align; 2],
    pub(crate) expand: [Option<bool>; 2],
    pub(crate) least: [f32; 2],
    pub(crate) most: [Option<f32>; 2],
    pub(crate) cut: Option<f32>,
    pub(crate) share: Option<f32>,
    pub(crate) clamp: Option<(f32, f32)>,
    pub(crate) cell: Cell,
    /// It keeps a corner at a point of the room it is given, in place of
    /// being aligned in it.
    pub(crate) corner: Option<Corner>,
    pub(crate) gives_way: Option<u32>,
    pub(crate) for_left_out: bool,
    pub(crate) collapses: bool,
}

pub(crate) struct Alternate {
    pub(crate) when: When,
    pub(crate) layout: Layout,
    pub(crate) look: Look,
    pub(crate) styling: Vec<Styling>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum When {
    Below(f32),
    FocusInParent,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Corner {
    pub(crate) at: (f32, f32),
    pub(crate) edge: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Cell {
    pub(crate) at: [usize; 2],
    pub(crate) span: [usize; 2],
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            at: [0; 2],
            span: [1; 2],
        }
    }
}

/// What a view is painted in: a color; the foreground it is drawn in at
/// an opacity of its own, as CSS's `alpha(currentColor, …)`; or a paint
/// of the style, worked out from the style of the surface it shows on, so
/// that it follows light and dark and the accent. [`crate::paint`] names
/// the style's paints.
#[derive(Debug, Clone, Copy)]
pub enum Paint {
    Color(Color),
    Foreground(f32),
    /// The paint `of` makes of the style, at `opacity`.
    Styled {
        of: fn(&Style) -> Paint,
        opacity: f32,
    },
}

impl PartialEq for Paint {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Color(one), Self::Color(other)) => one == other,
            (Self::Foreground(one), Self::Foreground(other)) => one == other,
            (
                Self::Styled { of, opacity },
                Self::Styled {
                    of: other,
                    opacity: other_opacity,
                },
            ) => std::ptr::fn_addr_eq(*of, *other) && opacity == other_opacity,
            _ => false,
        }
    }
}

impl From<Color> for Paint {
    fn from(color: Color) -> Self {
        Self::Color(color)
    }
}

impl Paint {
    /// The paint `of` makes of the style of the surface it shows on.
    pub const fn styled(of: fn(&Style) -> Paint) -> Self {
        Self::Styled { of, opacity: 1.0 }
    }

    /// It at `opacity` of its own.
    #[must_use]
    pub const fn opacity(self, opacity: f32) -> Self {
        match self {
            Self::Color(color) => Self::Color(meridian_style::alpha(color, opacity)),
            Self::Foreground(alpha) => Self::Foreground(alpha * opacity),
            Self::Styled { of, opacity: own } => Self::Styled {
                of,
                opacity: own * opacity,
            },
        }
    }

    pub(crate) fn in_style(self, style: &Style) -> Self {
        match self {
            Self::Styled { of, opacity } => of(style).in_style(style).opacity(opacity),
            paint => paint,
        }
    }

    pub(crate) fn over(self, foreground: Color) -> Color {
        match self {
            Self::Color(color) => color,
            Self::Foreground(alpha) => meridian_style::alpha(foreground, alpha),
            Self::Styled { .. } => {
                unreachable!("a view's paints are worked out before it is laid out")
            }
        }
    }
}

/// What a view is filled with: a paint, or a gradient shading straight
/// down from its top color to its bottom one, as CSS's
/// `linear-gradient(top, bottom)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fill {
    Paint(Paint),
    Gradient { top: Color, bottom: Color },
}

impl From<Paint> for Fill {
    fn from(paint: Paint) -> Self {
        Self::Paint(paint)
    }
}

impl From<Color> for Fill {
    fn from(color: Color) -> Self {
        Self::Paint(Paint::Color(color))
    }
}

impl Fill {
    fn in_style(self, style: &Style) -> Self {
        match self {
            Self::Paint(paint) => Self::Paint(paint.in_style(style)),
            gradient @ Self::Gradient { .. } => gradient,
        }
    }

    pub(crate) fn over(self, foreground: Color) -> (Color, Option<Color>) {
        match self {
            Self::Paint(paint) => (paint.over(foreground), None),
            Self::Gradient { top, bottom } => (top, Some(bottom)),
        }
    }
}

/// What is behind a surface, seen blurred through a view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glass {
    /// From 1, a little blurred, to the most the canvas takes.
    pub frost: u8,
    pub contrast: Contrast,
    pub opacity: f32,
    /// How far up from its bottom edge it fades out, so that what is under
    /// it shows sharp again below; 0 for a sharp edge.
    pub fade: f32,
}

/// A shadow of a view's rounded rectangle, as CSS's box-shadow has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxShadow {
    pub offset: Point,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
    pub inset: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Look {
    pub(crate) foreground: Option<Paint>,
    pub(crate) fill: Option<Fill>,
    pub(crate) hovered: Option<Fill>,
    pub(crate) pressed: Option<Fill>,
    pub(crate) hovered_foreground: Option<Paint>,
    pub(crate) focused: Option<Fill>,
    pub(crate) focus_within: bool,
    pub(crate) ringless: bool,
    pub(crate) touched_only: bool,
    pub(crate) radii: [f32; 4],
    pub(crate) border: Option<(f32, Paint)>,
    pub(crate) opacity: f32,
    pub(crate) glass: Option<Glass>,
    pub(crate) box_shadow: Option<BoxShadow>,
    pub(crate) drop_shadows: Vec<DropShadow>,
    pub(crate) clip: bool,
    pub(crate) filter: Option<Filter>,
    pub(crate) pressed_filter: Option<Filter>,
    pub(crate) sinks: bool,
    pub(crate) sticky: bool,
    pub(crate) offset: Point,
    pub(crate) drawn_at: Option<Point>,
    pub(crate) scale: f32,
    pub(crate) held_scale: Option<f32>,
    pub(crate) spring: Option<Spring>,
    pub(crate) transition: Option<(Spring, Key)>,
    pub(crate) recolor: Option<Spring>,
    pub(crate) refusals: u32,
    pub(crate) leap: Option<Leap>,
    pub(crate) wave: Option<Wave>,
    pub(crate) pulse: bool,
    pub(crate) arrival: Option<(Point, f32, Key)>,
    pub(crate) folds: bool,
    pub(crate) held: Option<Point>,
    pub(crate) driven: Option<(Driver, f32, Pose)>,
}

/// How a view shows against where it is laid out.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// How far from where it is laid out it is drawn.
    pub offset: Point,
    /// How much larger it is drawn, about its center.
    pub scale: f32,
    pub opacity: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            foreground: None,
            fill: None,
            hovered: None,
            hovered_foreground: None,
            pressed: None,
            focused: None,
            focus_within: false,
            ringless: false,
            touched_only: false,
            radii: [0.0; 4],
            border: None,
            opacity: 1.0,
            glass: None,
            box_shadow: None,
            drop_shadows: Vec::new(),
            clip: false,
            filter: None,
            pressed_filter: None,
            sinks: false,
            sticky: false,
            offset: Point::default(),
            drawn_at: None,
            scale: 1.0,
            held_scale: None,
            spring: None,
            transition: None,
            recolor: None,
            refusals: 0,
            leap: None,
            wave: None,
            pulse: false,
            folds: false,
            arrival: None,
            held: None,
            driven: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Leap {
    pub(crate) by: (f32, f32),
    pub(crate) period: f32,
    pub(crate) leaps: u32,
}

impl Leap {
    pub(crate) fn curve(self) -> meridian_canvas::Curve {
        meridian_canvas::Curve::Leap {
            height: [self.by.0, self.by.1, 0.0, 0.0],
            period: self.period,
            leaps: self.leaps,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Wave {
    pub(crate) swing: f32,
    pub(crate) sines: [Sine; 3],
}

impl Wave {
    pub(crate) fn curve(self) -> meridian_canvas::Curve {
        meridian_canvas::Curve::Wave {
            swing: [0.0, -self.swing / 2.0, 0.0, self.swing],
            sines: self.sines,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Slide {
    pub(crate) span: f32,
    pub(crate) travel: f32,
}

impl Slide {
    pub(crate) fn curve(self, wait: f32) -> meridian_canvas::Curve {
        meridian_canvas::Curve::Sweep {
            span: [-self.span, 0.0, 0.0, 0.0],
            travel: self.travel,
            wait,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Label {
    pub(crate) text: String,
    pub(crate) font: Font,
    pub(crate) color: Option<Paint>,
    pub(crate) ellipsize: bool,
    pub(crate) in_middle: bool,
    pub(crate) wrap: bool,
    pub(crate) centred: bool,
    pub(crate) lines: Option<usize>,
    pub(crate) whole_words: bool,
    pub(crate) fitting: Option<f32>,
    pub(crate) widest: Option<f32>,
    pub(crate) links: Vec<Range<usize>>,
}

pub(crate) struct Boxed<M> {
    pub(crate) axis: Axis,
    pub(crate) spacing: f32,
    pub(crate) homogeneous: bool,
    pub(crate) children: Vec<View<M>>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Icon {
    pub(crate) names: Vec<String>,
    pub(crate) size: f32,
    pub(crate) color: Option<Paint>,
}

pub(crate) struct Grid<M> {
    pub(crate) spacing: [f32; 2],
    pub(crate) homogeneous: [bool; 2],
    pub(crate) children: Vec<View<M>>,
}

pub(crate) struct Columns<M> {
    pub(crate) count: usize,
    pub(crate) spacing: [f32; 2],
    pub(crate) children: Vec<View<M>>,
}

pub(crate) struct Stack<M> {
    pub(crate) shown: Key,
    pub(crate) narrow: Option<f32>,
    pub(crate) crossfade: Option<Spring>,
    pub(crate) children: Vec<View<M>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollTo {
    Start(usize),
    Sight(usize, usize),
}

pub(crate) struct LazyGrid<M> {
    pub(crate) columns: usize,
    pub(crate) fit: Option<(usize, usize)>,
    pub(crate) scroll_to: Option<(Key, ScrollTo)>,
    pub(crate) count: usize,
    pub(crate) cell: [f32; 2],
    pub(crate) spacing: [f32; 2],
    pub(crate) build: Rc<dyn Fn(usize) -> View<M>>,
}

pub(crate) enum Kind<M> {
    Boxed(Boxed<M>),
    Overlay(Vec<View<M>>),
    Centred(Vec<View<M>>),
    Grid(Grid<M>),
    Columns(Columns<M>),
    Stack(Stack<M>),
    Scroll(
        Axis,
        Box<View<M>>,
        Option<f32>,
        Option<usize>,
        (f32, f32),
        f32,
    ),
    LazyGrid(LazyGrid<M>),
    Label(Label),
    Icon(Icon),
    Picture(Pictured),
    Spinner,
    Path(Path),
    Marquee(Box<View<M>>, f32),
    Entry(Entry),
    Empty,
    Kept(Box<dyn Making<M>>),
    Styled(MadeInStyle<M>),
}

pub(crate) type MadeInStyle<M> = Box<dyn FnOnce(&Style) -> View<M>>;

pub(crate) trait Making<M> {
    fn same(&self, kept: &dyn Any) -> bool;

    fn make(self: Box<Self>) -> (View<M>, Box<dyn Any>);
}

struct Kept<D, M> {
    of: D,
    build: fn(&D) -> View<M>,
}

impl<D: PartialEq + 'static, M: 'static> Making<M> for Kept<D, M> {
    fn same(&self, kept: &dyn Any) -> bool {
        kept.downcast_ref::<Self>()
            .is_some_and(|kept| std::ptr::fn_addr_eq(kept.build, self.build) && kept.of == self.of)
    }

    fn make(self: Box<Self>) -> (View<M>, Box<dyn Any>) {
        ((self.build)(&self.of), self)
    }
}

struct InStyle<M> {
    making: Box<dyn Making<M>>,
    style: Style,
}

impl<M: 'static> Making<M> for InStyle<M> {
    fn same(&self, kept: &dyn Any) -> bool {
        self.making.same(kept)
    }

    fn make(self: Box<Self>) -> (View<M>, Box<dyn Any>) {
        let (mut made, kept) = self.making.make();
        made.in_style(&self.style);
        (made, kept)
    }
}

impl Look {
    fn in_style(&mut self, style: &Style) {
        self.foreground = self.foreground.map(|paint| paint.in_style(style));
        self.hovered_foreground = self.hovered_foreground.map(|paint| paint.in_style(style));
        for fill in [
            &mut self.fill,
            &mut self.hovered,
            &mut self.pressed,
            &mut self.focused,
        ] {
            *fill = fill.map(|fill| fill.in_style(style));
        }
        self.border = self
            .border
            .map(|(width, paint)| (width, paint.in_style(style)));
    }
}

impl<M: 'static> View<M> {
    #[cfg(test)]
    pub(crate) fn styled_in(mut self, style: &Style) -> Self {
        self.in_style(style);
        self
    }

    pub(crate) fn in_style(&mut self, style: &Style) {
        if let Kind::Styled(_) = self.kind
            && let Kind::Styled(make) = std::mem::replace(&mut self.kind, Kind::Empty)
        {
            self.kind = Kind::Overlay(vec![make(style)]);
        }
        for styling in std::mem::take(&mut self.styling) {
            styling(&mut self.look, style);
        }
        self.look.in_style(style);
        if let Some(alternate) = &mut self.alternate {
            for styling in std::mem::take(&mut alternate.styling) {
                styling(&mut alternate.look, style);
            }
            alternate.look.in_style(style);
        }
        let style = *style;
        let paint = |paint: &mut Option<Paint>| *paint = paint.map(|paint| paint.in_style(&style));
        match &mut self.kind {
            Kind::Boxed(Boxed { children, .. })
            | Kind::Overlay(children)
            | Kind::Centred(children)
            | Kind::Grid(Grid { children, .. })
            | Kind::Columns(Columns { children, .. })
            | Kind::Stack(Stack { children, .. }) => {
                for child in children {
                    child.in_style(&style);
                }
            }
            Kind::Scroll(_, content, ..) | Kind::Marquee(content, _) => content.in_style(&style),
            Kind::LazyGrid(grid) => {
                let build = Rc::clone(&grid.build);
                grid.build = Rc::new(move |at| {
                    let mut cell = build(at);
                    cell.in_style(&style);
                    cell
                });
            }
            Kind::Kept(making) => {
                let unstyled = std::mem::replace(
                    making,
                    Box::new(Kept {
                        of: (),
                        build: |()| empty(),
                    }),
                );
                *making = Box::new(InStyle {
                    making: unstyled,
                    style,
                });
            }
            Kind::Label(label) => paint(&mut label.color),
            Kind::Icon(icon) => paint(&mut icon.color),
            Kind::Entry(entry) => paint(&mut entry.color),
            Kind::Path(path) => {
                path.trace = match path.trace {
                    Trace::Fill(fill) => Trace::Fill(fill.in_style(&style)),
                    Trace::Line(width, line) => Trace::Line(width, line.in_style(&style)),
                };
            }
            Kind::Picture(_) | Kind::Spinner | Kind::Empty => {}
            Kind::Styled(_) => unreachable!("a view made in the style is made first"),
        }
        if let Some(popover) = &mut self.popover {
            popover.root.in_style(&style);
        }
        if let Some(carries) = &mut self.handlers.carries {
            let icon = Rc::clone(&carries.icon);
            carries.icon = Rc::new(move |lifting| {
                let mut made = icon(lifting);
                made.in_style(&style);
                made
            });
        }
    }
}

/// A point of a path, from the top left of the view it is drawn across,
/// as shares of the view's width and height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Segment {
    Move(f32, f32),
    Line(f32, f32),
    Close,
}

/// How a path is drawn: filled, or along it, as a line this wide with
/// round ends and joins.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Trace {
    Fill(Paint),
    Line(f32, Paint),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Path {
    pub(crate) segments: Vec<Segment>,
    pub(crate) trace: Trace,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Pictured {
    File(PathBuf),
    Held {
        image: Image,
        part: Option<(f32, f32, f32, f32)>,
        blocks: u8,
    },
}

pub(crate) struct Entry {
    pub(crate) text: Secret,
    pub(crate) secret: bool,
    pub(crate) revealed: bool,
    pub(crate) placeholder: String,
    pub(crate) digits: bool,
    pub(crate) font: Font,
    pub(crate) color: Option<Paint>,
    pub(crate) centred: bool,
    pub(crate) lines: bool,
    pub(crate) kept: bool,
}

/// What points at a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finger {
    /// The pointer, with its first button.
    Pointer,
    /// A finger on a touchscreen, by the number the seat gives it.
    Touch(i32),
}

/// A key pressed or let go of on a surface that has the keyboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keystroke {
    pub keysym: Keysym,
    /// The key's symbol with no modifier held, in the layout in use: `q`
    /// for Shift+Q, and `1` for the `!` of Shift+1.
    pub plain: Keysym,
    /// What it types, empty when it types nothing.
    pub text: String,
    pub modifiers: Modifiers,
    /// Pressed, or let go of.
    pub pressed: bool,
    /// Pressed again by being held, as the seat repeats keys.
    pub repeat: bool,
}

/// The modifiers held as a key is pressed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub logo: bool,
}

/// Where a finger is on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Down,
    Moved,
    Up,
    /// Taken by the compositor, as for a gesture of its own.
    Cancelled,
}

/// A finger on a view that reads fingers, at a point in the view's
/// logical pixels, and how large the view is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Touch {
    pub finger: Finger,
    pub phase: Phase,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Where a drag is on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragPhase {
    Began,
    Moved,
    Ended,
    /// Let go of before the compositor took up what the view carries,
    /// which went nowhere.
    Refused,
}

/// A view dragged, by which finger, how far from where it came down on
/// the surface, and where on the surface it is now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Drag {
    pub finger: Finger,
    pub phase: DragPhase,
    pub dx: f32,
    pub dy: f32,
    pub x: f32,
    pub y: f32,
}

/// Text or files carried by a drag over a view that takes them, from
/// wherever: what they are, what happens to them there, and where on the
/// view's surface.
#[derive(Debug, Clone, PartialEq)]
pub struct DropEvent {
    pub carried: DragData,
    pub phase: DropPhase,
    pub x: f32,
    pub y: f32,
}

/// What a drag carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DragData {
    /// Text, known on the way when the drag is of a view of this program's.
    Text(Option<String>),
    /// Files, their names as text too.
    Files,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DropPhase {
    /// Carried onto the view, or on over it.
    Over,
    /// Carried off it, or the drag ended elsewhere.
    Left,
    /// Let go of over it, with what was carried.
    Dropped(DropData),
}

/// What was let go of over a view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropData {
    Text(String),
    /// The files' URIs.
    Files(Vec<String>),
}

/// What a drag's icon is made as: whether what is under it takes it, and
/// where on the view it carries off the drag took it, and how large that
/// view is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragPreview {
    pub taken: bool,
    pub from: (f32, f32),
    pub size: (f32, f32),
}

pub(crate) type MakesIcon<M> = Rc<dyn Fn(&DragPreview) -> View<M>>;

pub(crate) struct Carries<M> {
    pub(crate) carried: DropData,
    pub(crate) icon: MakesIcon<M>,
    pub(crate) thrown_away: bool,
}

/// Which side of a view its popover goes on, as there is room for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Side {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

pub(crate) struct Popover<M> {
    pub(crate) side: Side,
    pub(crate) root: Box<View<M>>,
}

/// Where a popover went, its top left from its view's, or where a view is
/// laid out on its surface; and its size, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placed {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

pub(crate) struct PopoverOptions<M> {
    pub(crate) offset: (f32, f32),
    pub(crate) gap: f32,
    pub(crate) align: Align,
    pub(crate) passive: bool,
    pub(crate) placed: Option<Rc<dyn Fn(Placed) -> M>>,
    pub(crate) dismissed: Option<M>,
    pub(crate) owned: bool,
}

impl<M> Default for PopoverOptions<M> {
    fn default() -> Self {
        Self {
            offset: (0.0, 0.0),
            gap: 0.0,
            align: Align::Center,
            passive: false,
            placed: None,
            dismissed: None,
            owned: false,
        }
    }
}

pub(crate) type KeyReader<M> = Rc<dyn Fn(&Keystroke) -> Option<M>>;

pub(crate) type Edited<M> = Rc<dyn Fn(&str) -> M>;

pub(crate) type Read<M> = Rc<dyn Fn(&str) -> Option<M>>;

pub(crate) type Focused<M> = Rc<dyn Fn(bool) -> M>;

pub(crate) type Past<M> = (f32, Rc<dyn Fn(bool) -> M>);

pub(crate) type Pointed<M> = Rc<dyn Fn(Option<(f32, f32)>) -> M>;

pub(crate) type Rested<M> = Rc<dyn Fn(&DragData) -> Option<M>>;
pub(crate) type FeltTouch = Rc<dyn Fn(&Touch) -> Option<Haptic>>;

pub(crate) struct Handlers<M> {
    pub(crate) press: Option<M>,
    pub(crate) finger_press: Option<M>,
    pub(crate) tap: Option<M>,
    pub(crate) double_tap: Option<M>,
    pub(crate) link: Option<Rc<dyn Fn(usize) -> M>>,
    pub(crate) holds_presses: bool,
    pub(crate) press_within: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) picked: Option<M>,
    pub(crate) solid: bool,
    pub(crate) long_press: Option<M>,
    pub(crate) held_by_fingers: bool,
    pub(crate) secondary: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) middle: Option<M>,
    pub(crate) press_with: Option<Rc<dyn Fn(Modifiers) -> M>>,
    pub(crate) wheel: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) drag: Option<Rc<dyn Fn(Drag) -> M>>,
    pub(crate) drag_along: Option<Axis>,
    pub(crate) dragged_by_handle: bool,
    pub(crate) drag_handle: bool,
    pub(crate) carries: Option<Carries<M>>,
    pub(crate) carried: Option<Rc<dyn Fn(DropEvent) -> Option<M>>>,
    pub(crate) spring_loaded: Option<Rested<M>>,
    pub(crate) touch: Option<Rc<dyn Fn(Touch) -> Option<M>>>,
    pub(crate) feel: Option<Haptic>,
    pub(crate) touch_feel: Option<FeltTouch>,
    pub(crate) pointer: Option<Pointed<M>>,
    pub(crate) key: Option<KeyReader<M>>,
    pub(crate) shortcuts: Vec<(String, M)>,
    pub(crate) input: Option<Edited<M>>,
    pub(crate) submit: Option<M>,
    pub(crate) read: Option<Read<M>>,
    pub(crate) focusable: Option<bool>,
    pub(crate) autofocus: bool,
    pub(crate) modal: bool,
    pub(crate) arrows: bool,
    pub(crate) take_focus: Option<Key>,
    pub(crate) reveals: Option<(Key, Key)>,
    pub(crate) focus: Option<Focused<M>>,
    pub(crate) scrolled: Option<Rc<dyn Fn(f32) -> M>>,
    pub(crate) scrolled_past: Option<Past<M>>,
    pub(crate) turned: Option<Rc<dyn Fn(usize) -> M>>,
    pub(crate) sized: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) placed: Option<Rc<dyn Fn(Placed) -> M>>,
    pub(crate) left_out: Option<Rc<dyn Fn(Vec<usize>) -> M>>,
    pub(crate) insensitive: bool,
    pub(crate) spills: bool,
    pub(crate) inert: bool,
    pub(crate) tooltip: Option<String>,
    pub(crate) opens_menu: bool,
    pub(crate) opens_popover: bool,
    pub(crate) expires: Option<(Duration, M)>,
    pub(crate) cursor: Option<Cursor>,
    pub(crate) moves_window: bool,
    pub(crate) backdrop: bool,
    pub(crate) reach: Insets,
    pub(crate) shut_by: Option<Swipe>,
    pub(crate) opens: Vec<(Swipe, Pulled)>,
    pub(crate) window: Option<WindowControl>,
    pub(crate) access: Option<Box<Access<M>>>,
}

impl<M> Default for Handlers<M> {
    fn default() -> Self {
        Self {
            press: None,
            finger_press: None,
            tap: None,
            double_tap: None,
            link: None,
            holds_presses: false,
            press_within: None,
            picked: None,
            solid: false,
            long_press: None,
            held_by_fingers: false,
            secondary: None,
            middle: None,
            press_with: None,
            wheel: None,
            drag: None,
            drag_along: None,
            dragged_by_handle: false,
            drag_handle: false,
            carries: None,
            carried: None,
            spring_loaded: None,
            touch: None,
            feel: None,
            touch_feel: None,
            pointer: None,
            key: None,
            shortcuts: Vec::new(),
            input: None,
            read: None,
            submit: None,
            focusable: None,
            autofocus: false,
            modal: false,
            arrows: false,
            take_focus: None,
            reveals: None,
            focus: None,
            scrolled: None,
            scrolled_past: None,
            turned: None,
            sized: None,
            placed: None,
            left_out: None,
            insensitive: false,
            spills: false,
            inert: false,
            tooltip: None,
            opens_menu: false,
            opens_popover: false,
            expires: None,
            cursor: None,
            moves_window: false,
            backdrop: false,
            reach: Insets::default(),
            shut_by: None,
            opens: Vec::new(),
            window: None,
            access: None,
        }
    }
}

impl<M> Handlers<M> {
    pub(crate) fn pressable(&self) -> bool {
        self.press.is_some() || self.opens_popover
    }

    pub(crate) fn gestures(&self) -> bool {
        self.pressable()
            || self.tap.is_some()
            || self.double_tap.is_some()
            || self.holds_presses
            || self.long_press.is_some()
            || self.drag.is_some()
            || self.carries.is_some()
            || self.moves_window
            || self.shut_by.is_some()
            || !self.opens.is_empty()
            || self.window.is_some()
    }
}

/// A view: what it shows, how it is laid out and painted. `M` is what
/// the component is told of when it is used.
pub struct View<M> {
    pub(crate) key: Option<Key>,
    pub(crate) site: &'static Location<'static>,
    pub(crate) styling: Vec<Styling>,
    pub(crate) kind: Kind<M>,
    pub(crate) layout: Layout,
    pub(crate) look: Look,
    pub(crate) handlers: Handlers<M>,
    pub(crate) popover: Option<Popover<M>>,
    pub(crate) popover_options: PopoverOptions<M>,
    pub(crate) alternate: Option<Box<Alternate>>,
}

pub(crate) type Styling = Box<dyn FnOnce(&mut Look, &Style)>;

#[track_caller]
fn view<M>(kind: Kind<M>) -> View<M> {
    View {
        key: None,
        site: Location::caller(),
        styling: Vec::new(),
        kind,
        layout: Layout::default(),
        look: Look::default(),
        handlers: Handlers::default(),
        popover: None,
        popover_options: PopoverOptions::default(),
        alternate: None,
    }
}

#[track_caller]
fn boxed<M>(axis: Axis, children: impl IntoIterator<Item = impl IntoView<M>>) -> View<M> {
    view(Kind::Boxed(Boxed {
        axis,
        spacing: 0.0,
        homogeneous: false,
        children: children.into_iter().map(Into::into).collect(),
    }))
}

/// `children` side by side. [`crate::row!`] takes widgets of any kinds.
#[track_caller]
pub fn row<M>(children: impl IntoIterator<Item = impl IntoView<M>>) -> widgets::Row<M> {
    widgets::Row(boxed(Axis::Across, children))
}

/// `children` one under the other. [`crate::column!`] takes widgets of
/// any kinds.
#[track_caller]
pub fn column<M>(children: impl IntoIterator<Item = impl IntoView<M>>) -> widgets::Column<M> {
    widgets::Column(boxed(Axis::Down, children))
}

/// `start` and `end` at either end and `middle` between them, in the
/// middle while that leaves them their room, moved aside where it would
/// not; short of room for all three, the ends give it up first, down to
/// the least they take.
#[track_caller]
pub fn centered_row<M>(
    start: impl IntoView<M>,
    middle: impl IntoView<M>,
    end: impl IntoView<M>,
) -> View<M> {
    view(Kind::Centred(vec![start.into(), middle.into(), end.into()]))
}

/// `children` over each other, the last on top.
#[track_caller]
pub fn overlay<M>(children: impl IntoIterator<Item = impl IntoView<M>>) -> View<M> {
    view(Kind::Overlay(
        children.into_iter().map(Into::into).collect(),
    ))
}

/// A line of `text` in the default font.
#[track_caller]
pub fn label<M>(text: impl Into<String>) -> widgets::Label<M> {
    widgets::Label(view(Kind::Label(Label {
        text: text.into(),
        font: Font::BODY,
        color: None,
        ellipsize: false,
        in_middle: false,
        wrap: false,
        centred: false,
        lines: None,
        whole_words: false,
        fitting: None,
        widest: None,
        links: Vec::new(),
    })))
}

/// A text field holding `text`, edited by keys and the pointer.
#[track_caller]
pub fn entry<M>(text: &str) -> widgets::Entry<M> {
    widgets::Entry(view(Kind::Entry(Entry {
        text: Secret::from(text),
        secret: false,
        revealed: false,
        placeholder: String::new(),
        digits: false,
        font: Font::BODY,
        color: None,
        centred: false,
        lines: false,
        kept: false,
    })))
}

/// A text field holding the secret `text`, a password: it shows a dot for
/// each character, and what it holds is wiped as it goes.
#[track_caller]
pub fn password_entry<M>(text: &Secret) -> widgets::Entry<M> {
    widgets::Entry(view(Kind::Entry(Entry {
        text: text.clone(),
        secret: true,
        revealed: false,
        placeholder: String::new(),
        digits: false,
        font: Font::BODY,
        color: None,
        centred: false,
        lines: false,
        kept: false,
    })))
}

/// `children` in a grid, each in the cell it is put in.
#[track_caller]
pub fn grid<M>(children: impl IntoIterator<Item = impl IntoView<M>>) -> widgets::Grid<M> {
    widgets::Grid(view(Kind::Grid(Grid {
        spacing: [0.0; 2],
        homogeneous: [false; 2],
        children: children.into_iter().map(Into::into).collect(),
    })))
}

/// `children` in `count` columns all as wide, each in turn under the
/// shortest, so that the columns end about as low.
#[track_caller]
pub fn columns<M>(
    count: usize,
    children: impl IntoIterator<Item = impl IntoView<M>>,
) -> widgets::Columns<M> {
    widgets::Columns(view(Kind::Columns(Columns {
        count: count.max(1),
        spacing: [0.0; 2],
        children: children.into_iter().map(Into::into).collect(),
    })))
}

/// The view `build` makes of `of`, made again only when `of` is no
/// longer equal to what it was last made of; else what is shown of it is
/// kept as it was. `build` is a function pointer instead of a closure so
/// nothing but `of` can change what it makes.
#[track_caller]
pub fn memo<M: 'static, D: PartialEq + 'static>(of: D, build: fn(&D) -> View<M>) -> View<M> {
    view(Kind::Kept(Box::new(Kept { of, build })))
}

/// The view `make` makes in the style of the surface it shows on, for
/// what a paint cannot follow: a symbol or a shape that differ between
/// light and dark, or with glass and without. It shows as an overlay of
/// that view.
#[track_caller]
pub fn with_style<M, W: IntoView<M>>(make: impl FnOnce(&Style) -> W + 'static) -> View<M> {
    view(Kind::Styled(Box::new(move |style| make(style).into())))
}

/// The one of `children` keyed `shown`.
#[track_caller]
pub fn stack<M>(
    shown: impl Hash,
    children: impl IntoIterator<Item = impl IntoView<M>>,
) -> widgets::Stack<M> {
    widgets::Stack(view(Kind::Stack(Stack {
        shown: Key::of(shown),
        narrow: None,
        crossfade: None,
        children: children.into_iter().map(Into::into).collect(),
    })))
}

/// `narrow` while the surface it shows on is narrower than `below`, else
/// `wide`: a part that takes another shape on a phone or in a narrow
/// window.
#[track_caller]
pub fn responsive<M>(
    below: impl Into<Length>,
    narrow: impl IntoView<M>,
    wide: impl IntoView<M>,
) -> View<M> {
    let below = below.into().0;
    view(Kind::Stack(Stack {
        shown: Key::of(WIDE),
        narrow: Some(below),
        crossfade: None,
        children: vec![narrow.into().key(NARROW), wide.into().key(WIDE)],
    }))
}

pub(crate) const NARROW: &str = "narrow";
pub(crate) const WIDE: &str = "wide";

/// `content` scrolled along `axis`, cut to the room it is given.
#[track_caller]
pub fn scroll<M>(axis: Axis, content: impl IntoView<M>) -> widgets::Scroll<M> {
    widgets::Scroll(view(Kind::Scroll(
        axis,
        Box::new(content.into()),
        None,
        None,
        (crate::tree::BAR_ENDS, crate::tree::BAR_ENDS),
        0.0,
    )))
}

/// `children` as pages side by side along `axis`, each as large as the
/// view, one showing at a time: turned by a finger or the pointer dragging
/// them, by the wheel or a touchpad, and coming to rest on one, which it
/// tells; the first showing until said otherwise.
#[track_caller]
pub fn carousel<M>(
    axis: Axis,
    children: impl IntoIterator<Item = impl IntoView<M>>,
) -> widgets::Carousel<M> {
    let pages = boxed(axis, children).homogeneous();
    widgets::Carousel(view(Kind::Scroll(
        axis,
        Box::new(pages),
        None,
        Some(0),
        (0.0, 0.0),
        0.0,
    )))
}

/// `count` cells `cell` large, `columns` to a row, each made by `build`
/// from its index only once it comes into the window of the scroll view
/// it is in, and let go of as it leaves.
#[track_caller]
pub fn lazy_grid<M, W: IntoView<M>>(
    columns: usize,
    count: usize,
    cell: (f32, f32),
    build: impl Fn(usize) -> W + 'static,
) -> widgets::LazyGrid<M> {
    widgets::LazyGrid(view(Kind::LazyGrid(LazyGrid {
        columns: columns.max(1),
        fit: None,
        scroll_to: None,
        count,
        cell: [cell.0, cell.1],
        spacing: [0.0; 2],
        build: Rc::new(move |at| build(at).into()),
    })))
}

/// The icon theme's icon `name`, `size` logical pixels square.
#[track_caller]
pub fn icon<M>(name: impl Into<String>, size: impl Into<Length>) -> widgets::Icon<M> {
    let size = size.into().0;
    themed_icon([name.into()], size)
}

/// The first of the icons `names` that the icon theme has, as a file's
/// type names its own icon and then more generic ones, `size` logical
/// pixels square.
#[track_caller]
pub fn themed_icon<M>(
    names: impl IntoIterator<Item = String>,
    size: impl Into<Length>,
) -> widgets::Icon<M> {
    let size = size.into().0;
    widgets::Icon(view(Kind::Icon(Icon {
        // A name no icon theme has would be refused with the client.
        names: names
            .into_iter()
            .filter(|name| meridian_canvas::limits::icon_name(name))
            .take(meridian_canvas::limits::ICON_NAMES)
            .collect(),
        size,
        color: None,
    })))
}

/// `icon` as a view `size` pixels square: the icon theme's by the first
/// of its names it has, or the picture in its file.
#[track_caller]
pub fn gio_icon<M>(icon: &gio::Icon, size: impl Into<Length>) -> View<M> {
    use gio::prelude::*;
    let size = size.into().0;
    if let Some(path) = icon
        .downcast_ref::<gio::FileIcon>()
        .and_then(|icon| icon.file().path())
    {
        return picture(path).min_size(size, size);
    }
    let names: Vec<String> = icon
        .downcast_ref::<gio::ThemedIcon>()
        .map(|themed| themed.names().iter().map(ToString::to_string).collect())
        .filter(|names: &Vec<String>| !names.is_empty())
        .unwrap_or_else(|| vec!["application-x-executable".to_owned()]);
    themed_icon(names, size).into()
}

/// The picture in the file at `path`, covering the room it is given,
/// what is left over cut off evenly; nothing until it is read.
#[track_caller]
pub fn picture<M>(path: impl Into<PathBuf>) -> View<M> {
    view(Kind::Picture(Pictured::File(path.into())))
}

/// `image`, covering the room it is given as a picture does.
#[track_caller]
pub fn image<M>(image: &Image) -> View<M> {
    view(Kind::Picture(Pictured::Held {
        image: image.clone(),
        part: None,
        blocks: 0,
    }))
}

/// The part of `image` at x, y, as wide and tall as `part` says in its
/// pixels, stretched over the room it is given: in blocks `blocks` of its
/// pixels across, each the mean of the pixels in it, or as it is for 0.
#[track_caller]
pub fn image_part<M>(image: &Image, part: (f32, f32, f32, f32), blocks: u8) -> View<M> {
    view(Kind::Picture(Pictured::Held {
        image: image.clone(),
        part: Some(part),
        blocks: blocks.min(meridian_canvas::limits::BLOCKS),
    }))
}

/// Something going on: a faint ring with an arc going round it in its
/// foreground, 16 pixels across or as large as its room up to 64.
#[track_caller]
pub fn spinner<M>() -> View<M> {
    view(Kind::Spinner)
}

/// `segments` drawn across the room it is given as `trace` says, taking
/// no room of its own.
#[track_caller]
pub fn path<M>(segments: Vec<Segment>, trace: Trace) -> View<M> {
    view(Kind::Path(Path { segments, trace }))
}

/// `content` in a line at most `widest` across: when it is wider, cut to
/// that, faded at the ends it runs past, and sliding to its end and back,
/// waiting a while at each, as a line too long for its room does.
#[track_caller]
pub fn marquee<M>(content: impl IntoView<M>, widest: impl Into<Length>) -> View<M> {
    let widest = widest.into().0;
    view(Kind::Marquee(Box::new(content.into()), widest))
}

/// Nothing, taking only the room it is given at least.
#[track_caller]
pub fn empty<M>() -> View<M> {
    view(Kind::Empty)
}

impl<M> View<M> {
    /// Its look set as `set` sets it: at once, or after the styling it
    /// waits on, so that what is said of it later still wins.
    fn looks(mut self, set: impl FnOnce(&mut Look) + 'static) -> Self {
        if self.styling.is_empty() {
            set(&mut self.look);
        } else {
            self.styling.push(Box::new(move |look, _| set(look)));
        }
        self
    }

    pub(crate) fn styled(mut self, styling: impl FnOnce(&mut Look, &Style) + 'static) -> Self {
        self.styling.push(Box::new(styling));
        self
    }

    #[must_use]
    pub(crate) fn spacing(mut self, spacing: f32) -> Self {
        match &mut self.kind {
            Kind::Boxed(boxed) => boxed.spacing = spacing,
            Kind::Grid(grid) => grid.spacing = [spacing; 2],
            Kind::Columns(columns) => columns.spacing = [spacing; 2],
            Kind::LazyGrid(grid) => grid.spacing = [spacing; 2],
            _ => {}
        }
        self
    }

    #[must_use]
    pub(crate) fn grid_spacing(mut self, columns: f32, rows: f32) -> Self {
        match &mut self.kind {
            Kind::Grid(grid) => grid.spacing = [columns, rows],
            Kind::Columns(shown) => shown.spacing = [columns, rows],
            Kind::LazyGrid(grid) => grid.spacing = [columns, rows],
            _ => {}
        }
        self
    }

    #[must_use]
    pub(crate) fn fit_columns(mut self, least: usize, most: usize) -> Self {
        if let Kind::LazyGrid(grid) = &mut self.kind {
            grid.fit = Some((least.max(1), most.max(least).max(1)));
        }
        self
    }

    #[must_use]
    pub(crate) fn scrolled_to(mut self, index: usize, generation: impl Hash) -> Self {
        if let Kind::LazyGrid(grid) = &mut self.kind {
            grid.scroll_to = Some((Key::of(generation), ScrollTo::Start(index)));
        }
        self
    }

    #[must_use]
    pub(crate) fn brought_into_sight(
        mut self,
        first: usize,
        last: usize,
        generation: impl Hash,
    ) -> Self {
        if let Kind::LazyGrid(grid) = &mut self.kind {
            grid.scroll_to = Some((Key::of(generation), ScrollTo::Sight(first, last)));
        }
        self
    }

    #[must_use]
    pub(crate) fn grows_to(mut self, most: f32) -> Self {
        if let Kind::Scroll(_, _, grows, ..) = &mut self.kind {
            *grows = Some(most);
        }
        self
    }

    #[must_use]
    pub(crate) fn transition(mut self, spring: Spring, transition: impl Hash) -> Self {
        self.look.transition = Some((spring, Key::of(transition)));
        self
    }

    #[must_use]
    pub(crate) fn bar_ends(mut self, start: f32, end: f32) -> Self {
        if let Kind::Scroll(.., ends, _) = &mut self.kind {
            *ends = (start, end);
        }
        self
    }

    #[must_use]
    pub(crate) fn covered(mut self, covered: f32) -> Self {
        if let Kind::Scroll(.., top) = &mut self.kind {
            *top = covered;
        }
        self
    }

    #[must_use]
    pub(crate) fn showing(mut self, index: usize) -> Self {
        if let Kind::Scroll(_, _, _, Some(showing), ..) = &mut self.kind {
            *showing = index;
        }
        self
    }

    #[must_use]
    pub(crate) fn on_turned(mut self, turned: impl Fn(usize) -> M + 'static) -> Self {
        self.handlers.turned = Some(Rc::new(turned));
        self
    }

    #[must_use]
    pub(crate) fn homogeneous(mut self) -> Self {
        match &mut self.kind {
            Kind::Boxed(boxed) => boxed.homogeneous = true,
            Kind::Grid(grid) => grid.homogeneous = [true; 2],
            _ => {}
        }
        self
    }

    #[must_use]
    pub(crate) fn grid_homogeneous(mut self, columns: bool, rows: bool) -> Self {
        if let Kind::Grid(grid) = &mut self.kind {
            grid.homogeneous = [columns, rows];
        }
        self
    }

    #[must_use]
    pub(crate) fn on_input(mut self, edited: impl Fn(String) -> M + 'static) -> Self {
        self.handlers.input = Some(Rc::new(move |text: &str| edited(text.to_owned())));
        self
    }

    #[must_use]
    pub(crate) fn on_secret_input(mut self, edited: impl Fn(Secret) -> M + 'static) -> Self {
        self.handlers.input = Some(Rc::new(move |text: &str| edited(Secret::from(text))));
        self
    }

    #[must_use]
    pub(crate) fn owned_popover(self, side: Side, content: Self, closed: Option<M>) -> Self {
        let mut view = self.popover(side, content);
        view.popover_options.owned = true;
        view.popover_options.dismissed = closed;
        view
    }

    #[must_use]
    pub(crate) fn held_scale(mut self, scale: f32) -> Self {
        self.look.held_scale = Some(scale);
        self
    }

    #[must_use]
    pub(crate) fn on_read(mut self, read: impl Fn(&str) -> Option<M> + 'static) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.kept = true;
        }
        self.handlers.read = Some(Rc::new(read));
        self
    }

    #[must_use]
    pub(crate) fn on_submit(mut self, message: M) -> Self {
        self.handlers.submit = Some(message);
        self
    }

    #[must_use]
    pub(crate) fn revealed(mut self, revealed: bool) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.revealed = revealed;
        }
        self
    }

    #[must_use]
    pub(crate) fn multiline(mut self) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.lines = true;
        }
        self
    }

    /// A text field asking for digits, which input methods are told, so
    /// that on-screen keys show a number pad.
    #[must_use]
    pub(crate) fn digits(mut self) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.digits = true;
        }
        self
    }

    #[must_use]
    pub(crate) fn placeholder(mut self, text: impl Into<String>) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.placeholder = text.into();
        }
        self
    }

    fn access(&mut self) -> &mut Access<M> {
        self.handlers.access.get_or_insert_with(Box::default)
    }

    #[must_use]
    pub(crate) fn on_scrolled(mut self, scrolled: impl Fn(f32) -> M + 'static) -> Self {
        self.handlers.scrolled = Some(Rc::new(scrolled));
        self
    }

    #[must_use]
    pub(crate) fn on_scrolled_past(mut self, at: f32, past: impl Fn(bool) -> M + 'static) -> Self {
        self.handlers.scrolled_past = Some((at, Rc::new(past)));
        self
    }

    #[must_use]
    pub(crate) fn crossfade(mut self, spring: Spring) -> Self {
        if let Kind::Stack(stack) = &mut self.kind {
            stack.crossfade = Some(spring);
        }
        self
    }

    #[must_use]
    pub(crate) fn font(mut self, font: Font) -> Self {
        match &mut self.kind {
            Kind::Label(label) => label.font = font,
            Kind::Entry(entry) => entry.font = font,
            _ => {}
        }
        self
    }

    #[must_use]
    pub(crate) fn links(
        mut self,
        ranges: Vec<Range<usize>>,
        pressed: impl Fn(usize) -> M + 'static,
    ) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.links = ranges;
            self.handlers.link = Some(Rc::new(pressed));
        }
        self
    }

    #[must_use]
    pub(crate) fn color(mut self, paint: impl Into<Paint>) -> Self {
        let paint = Some(paint.into());
        match &mut self.kind {
            Kind::Label(label) => label.color = paint,
            Kind::Icon(icon) => icon.color = paint,
            Kind::Entry(entry) => entry.color = paint,
            _ => {}
        }
        self
    }

    /// A label cut short with an ellipsis when it has less room than it
    /// needs, so that it can be given less.
    #[must_use]
    pub(crate) fn ellipsize(mut self) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.ellipsize = true;
        }
        self
    }

    #[must_use]
    pub(crate) fn ellipsize_in_middle(mut self) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.ellipsize = true;
            label.in_middle = true;
        }
        self
    }

    #[must_use]
    pub(crate) fn wrap(mut self) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.wrap = true;
        }
        self
    }

    #[must_use]
    pub(crate) fn centred(mut self) -> Self {
        match &mut self.kind {
            Kind::Label(label) => {
                label.wrap = true;
                label.centred = true;
            }
            Kind::Entry(entry) => entry.centred = true,
            _ => {}
        }
        self
    }

    #[must_use]
    pub(crate) fn fitting(mut self, largest: f32) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.fitting = Some(largest);
        }
        self
    }

    #[must_use]
    pub(crate) fn at_most(mut self, width: f32) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.widest = Some(width);
        }
        self
    }

    #[must_use]
    pub(crate) fn whole_words(mut self) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.wrap = true;
            label.whole_words = true;
        }
        self
    }

    #[must_use]
    pub(crate) fn lines(mut self, most: usize) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.wrap = true;
            label.lines = Some(most.max(1));
        }
        self
    }
}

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

/// How a widget is sized and placed, and where its popover goes.
pub trait WidgetLayout: Widget {
    /// Puts it in a grid at `column` and `row`, spanning `columns` and
    /// `rows`.
    #[must_use]
    fn cell(self, column: usize, row: usize, columns: usize, rows: usize) -> Self {
        self.with_view(move |mut view| {
            view.layout.cell = Cell {
                at: [column, row],
                span: [columns.max(1), rows.max(1)],
            };
            view
        })
    }

    /// Room around it, inside what it is laid out in: `margin(12)` on
    /// every side, `margin(Insets::x(12).bottom(6))` on some.
    #[must_use]
    fn margin(self, margin: impl Into<Insets>) -> Self {
        let margin = margin.into();
        self.with_view(move |mut view| {
            view.layout.margin = margin;
            view
        })
    }

    #[must_use]
    fn align(self, across: Align, down: Align) -> Self {
        self.with_view(move |mut view| {
            view.layout.align = [across, down];
            view
        })
    }

    /// In the middle of the room it is given, both ways, at its natural
    /// size.
    #[must_use]
    fn center(self) -> Self {
        self.align(Align::Center, Align::Center)
    }

    /// Takes the room its siblings leave over, both ways, whatever its
    /// children take.
    #[must_use]
    fn expand(self) -> Self {
        self.with_view(move |mut view| {
            view.layout.expand = [Some(true), Some(true)];
            view
        })
    }

    /// Takes the room its siblings leave over across. Down it takes none,
    /// whatever its children take, unless [`WidgetLayout::expand_height`] says
    /// otherwise.
    #[must_use]
    fn expand_width(self) -> Self {
        self.with_view(move |mut view| {
            view.layout.expand = [Some(true), view.layout.expand[1].or(Some(false))];
            view
        })
    }

    /// Takes the room its siblings leave over down. Across it takes none,
    /// whatever its children take, unless [`WidgetLayout::expand_width`] says
    /// otherwise.
    #[must_use]
    fn expand_height(self) -> Self {
        self.with_view(move |mut view| {
            view.layout.expand = [view.layout.expand[0].or(Some(false)), Some(true)];
            view
        })
    }

    /// Takes none of the room its siblings leave over, whatever its
    /// children take.
    #[must_use]
    fn no_expand(self) -> Self {
        self.with_view(move |mut view| {
            view.layout.expand = [Some(false), Some(false)];
            view
        })
    }

    /// Takes at least this much room, its margins aside.
    #[must_use]
    fn min_size(self, width: impl Into<Length>, height: impl Into<Length>) -> Self {
        let (width, height) = (width.into().0, height.into().0);
        self.with_view(move |mut view| {
            view.layout.least = [width, height];
            view
        })
    }

    /// Takes at least `width` across, its margins aside.
    #[must_use]
    fn min_width(self, width: impl Into<Length>) -> Self {
        let width = width.into().0;
        self.with_view(move |mut view| {
            view.layout.least[0] = width;
            view
        })
    }

    /// Takes at least `height` down, its margins aside.
    #[must_use]
    fn min_height(self, height: impl Into<Length>) -> Self {
        let height = height.into().0;
        self.with_view(move |mut view| {
            view.layout.least[1] = height;
            view
        })
    }

    /// Takes no more than `width` across, its margins aside, unless what
    /// is in it cannot take less: what is in it is laid out in that, as
    /// text wrapping there.
    #[must_use]
    fn max_width(self, width: impl Into<Length>) -> Self {
        let width = width.into().0;
        self.with_view(move |mut view| {
            view.layout.most[0] = Some(width);
            view
        })
    }

    /// Takes no more than `height` down, its margins aside, unless what is
    /// in it cannot take less: what is in it is laid out in that, a scroll
    /// view in it scrolling instead of growing past it.
    #[must_use]
    fn max_height(self, height: impl Into<Length>) -> Self {
        let height = height.into().0;
        self.with_view(move |mut view| {
            view.layout.most[1] = Some(height);
            view
        })
    }

    /// Takes no more than `height` down in what it is in, its margins
    /// aside, whatever is in it: that is laid out as though it took all it
    /// would, past its end, where a view it is in that clips cuts it off;
    /// a list folding away under the card it is on.
    #[must_use]
    fn visible_height(self, height: impl Into<Length>) -> Self {
        let height = height.into().0;
        self.with_view(move |mut view| {
            view.layout.cut = Some(height.max(0.0));
            view
        })
    }

    /// Takes all the room across it is given up to `tightening`, then less
    /// and less of what is past that, up to `most`, centered: a page's
    /// content, which a wide window does not stretch out.
    #[must_use]
    fn clamp(self, most: impl Into<Length>, tightening: impl Into<Length>) -> Self {
        let most = most.into().0;
        let tightening = tightening.into().0;
        self.with_view(move |mut view| {
            view.layout.clamp = Some((most, tightening));
            view
        })
    }

    /// In a row that is the start, middle or end of a centered row, or is
    /// in one of them, it is left out while the centered row is short of
    /// the least room its views take: those of the lowest `rank` first,
    /// across all three, until what is left fits.
    #[must_use]
    fn overflow_priority(self, rank: u32) -> Self {
        self.with_view(move |mut view| {
            view.layout.gives_way = Some(rank);
            view
        })
    }

    /// In a row, it shows in place of the views of the row left out as
    /// they give way, and only while any are, there or in the other rows
    /// of its start, middle or end; the row takes no room for it otherwise.
    #[must_use]
    fn overflow_indicator(self) -> Self {
        self.with_view(move |mut view| {
            view.layout.for_left_out = true;
            view
        })
    }

    /// In a row in one of a centered row's start, middle and end, it takes
    /// no room and shows nothing while all in the rows it holds that give
    /// way is left out, and nothing in them stays: an island of a bar
    /// whose applets all left it.
    #[must_use]
    fn collapse_when_empty(self) -> Self {
        self.with_view(move |mut view| {
            view.layout.collapses = true;
            view
        })
    }

    /// Takes `share` of the room across it is given, from none to all of
    /// it, whatever it would take otherwise: the filled part of a level.
    #[must_use]
    fn width_fraction(self, share: f32) -> Self {
        self.with_view(move |mut view| {
            view.layout.share = Some(share.clamp(0.0, 1.0));
            view
        })
    }

    /// Shows `content` beside it on `side`, or the other side when there
    /// is no room there, on a surface of its own over what is around.
    #[must_use]
    fn popover(self, side: Side, content: impl IntoView<Self::Message>) -> Self {
        let content = content.into();
        self.with_view(move |mut view| {
            view.popover = Some(Popover {
                side,
                root: Box::new(content),
            });
            view
        })
    }

    /// Moves its popover by `x` and `y` from where its side puts it.
    #[must_use]
    fn popover_offset(self, x: impl Into<Length>, y: impl Into<Length>) -> Self {
        let x = x.into().0;
        let y = y.into().0;
        self.with_view(move |mut view| {
            view.popover_options.offset = (x, y);
            view
        })
    }

    /// Lays it out with a corner at (`x`, `y`) of the room it is given,
    /// margins and all: its top left, or on a side where it would not all
    /// be in the room, the corner on the other, for it to open away from
    /// that side. Where neither fits it goes as near as it is all in the
    /// room, `edge` clear of its sides.
    #[must_use]
    fn anchor(self, x: impl Into<Length>, y: impl Into<Length>, edge: impl Into<Length>) -> Self {
        let x = x.into().0;
        let y = y.into().0;
        let edge = edge.into().0;
        self.with_view(move |mut view| {
            view.layout.corner = Some(Corner { at: (x, y), edge });
            view
        })
    }

    /// Lines its popover up with the start or the end of its side, going
    /// on past it, in place of the middle.
    #[must_use]
    fn popover_align(self, align: Align) -> Self {
        self.with_view(move |mut view| {
            view.popover_options.align = align;
            view
        })
    }

    /// Lets the pointer and fingers through its popover, to what is under
    /// it, as for something shown only to be seen.
    #[must_use]
    fn passive_popover(self) -> Self {
        self.with_view(move |mut view| {
            view.popover_options.passive = true;
            view
        })
    }

    /// Has the component told where its popover went, as it shows and each
    /// time it moves.
    #[must_use]
    fn on_popover_placed(self, placed: impl Fn(Placed) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.popover_options.placed = Some(Rc::new(placed));
            view
        })
    }

    /// Has its popover take the pointer and fingers while it shows, as a
    /// menu does: pressed outside it, it is dismissed and the component is
    /// told `dismissed`, to stop showing it.
    #[must_use]
    fn on_popover_dismissed(self, dismissed: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.popover_options.dismissed = Some(dismissed);
            view
        })
    }

    /// Has it laid out and painted as `shape` is while the surface it shows
    /// on is narrower than `below`, what `shape` shows and does aside: a
    /// part that takes another shape on a phone or in a narrow window,
    /// keeping what is in it.
    #[must_use]
    fn below_width(self, below: impl Into<Length>, shape: impl IntoView<Self::Message>) -> Self {
        with_alternate(self, When::Below(below.into().0), shape.into())
    }

    /// Has the component told what `sized` makes of how wide and tall it
    /// is laid out, as it shows and each time that changes.
    #[must_use]
    fn on_sized(self, sized: impl Fn(f32, f32) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.sized = Some(Rc::new(sized));
            view
        })
    }

    /// Has the component told what `placed` makes of where it is laid out
    /// on its surface, as it shows and each time that changes: where what
    /// opened something is, for it to come out of there. Where it is laid
    /// out, not where it is drawn moved or scaled.
    #[must_use]
    fn on_placed(self, placed: impl Fn(Placed) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.placed = Some(Rc::new(placed));
            view
        })
    }

    /// Has the component told what `left_out` makes of which of its
    /// children, by their place among them, give way for want of room, as
    /// it shows and each time that changes.
    #[must_use]
    fn on_overflow(self, left_out: impl Fn(Vec<usize>) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.left_out = Some(Rc::new(left_out));
            view
        })
    }

    /// Keeps it in sight at the top of the scroll view it is in, clear of
    /// the toolbar, while the view it is in shows, as a section's heading
    /// in a long list stays over its section's rows until the next
    /// section pushes it out. It is drawn over the rest of what scrolls.
    #[must_use]
    fn sticky(self) -> Self {
        self.with_view(move |mut view| {
            view.look.sticky = true;
            view
        })
    }
}

impl<W: Widget> WidgetLayout for W {}

/// How a widget is painted: its colors, corners, border, shadows and where it is drawn.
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
            view.look.focus_within = true;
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
            view.handlers.cursor = Some(cursor);
            view
        })
    }

    #[must_use]
    fn radius(self, radius: impl Into<Length>) -> Self {
        let radius = radius.into().0;
        self.with_view(move |mut view| {
            view.look.radii = [radius; 4];
            view
        })
    }

    /// Its corners rounded each by its own radius: top left, top right,
    /// bottom right, bottom left.
    #[must_use]
    fn radii(self, radii: [f32; 4]) -> Self {
        self.with_view(move |mut view| {
            view.look.radii = radii;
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

    #[must_use]
    fn opacity(self, opacity: f32) -> Self {
        self.with_view(move |mut view| {
            view.look.opacity = opacity;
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
            view.look.drop_shadows.push(shadow);
            view
        })
    }

    /// Cuts what is in it to its rounded rectangle.
    #[must_use]
    fn clip(self) -> Self {
        self.with_view(move |mut view| {
            view.look.clip = true;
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
            view.look.offset = Point { x, y };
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
            view.look.drawn_at = Some(Point { x, y });
            view
        })
    }

    /// Draws it `scale` times as large as it is laid out, about its center.
    #[must_use]
    fn scale(self, scale: f32) -> Self {
        self.with_view(move |mut view| {
            view.look.scale = scale;
            view
        })
    }

    /// Blurs, darkens or grays what is in it, as one picture.
    #[must_use]
    fn filter(self, filter: Filter) -> Self {
        self.with_view(move |mut view| {
            view.look.filter = Some(filter);
            view
        })
    }

    /// Passes what is in it through `filter` while it is pressed, as an
    /// icon darkens under the finger.
    #[must_use]
    fn pressed_filter(self, filter: Filter) -> Self {
        self.with_view(move |mut view| {
            view.look.pressed_filter = Some(filter);
            view
        })
    }
}

impl<W: Widget> WidgetLook for W {}

/// What a widget takes: presses, touches, drags, keys and the focus.
pub trait WidgetInput: Widget {
    /// Has Up and Down move the keyboard's focus to the view after or
    /// before the one with it among those in it that take it, as a menu's
    /// items, stopping at the first and the last.
    #[must_use]
    fn arrow_navigation(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers.arrows = true;
            view
        })
    }

    /// Has the component told `message` when it is pressed, by a finger or
    /// the pointer's first button, and let go of over it.
    #[must_use]
    fn on_press(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers.press = Some(message);
            view
        })
    }

    /// As [`WidgetInput::on_press`] with a message, and pressed by nothing
    /// without one, as a row that does nothing while what it would do is
    /// done.
    #[must_use]
    fn on_press_maybe(self, message: Option<Self::Message>) -> Self {
        self.with_view(move |mut view| {
            view.handlers.press = message;
            view
        })
    }

    /// Has the component told what `pressed` makes of the modifiers held
    /// as the pointer's first button or a finger pressed it and was let go
    /// of over it, as Ctrl and Shift choose more than one item of a list;
    /// pressed by keys or assistive technologies, of none held.
    #[must_use]
    fn on_press_with(self, pressed: impl Fn(Modifiers) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.press = Some(pressed(Modifiers::default()));
            view.handlers.press_with = Some(Rc::new(pressed));
            view
        })
    }

    /// Has the component told `message` in place of what [`WidgetInput::on_press`]
    /// says for touch presses instead of pointer presses: for actions only
    /// for touch, as the on-screen keys.
    #[must_use]
    fn on_touch_press(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers.finger_press = Some(message);
            view
        })
    }

    /// Has the component told `message` when it is pressed and let go of
    /// where it came down, not dragged across it: what a press anywhere on
    /// a large backdrop does, which a drag over it should not.
    #[must_use]
    fn on_tap(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers.tap = Some(message);
            view
        })
    }

    /// Has the component told `message` when a finger taps it twice in
    /// quick succession, about where it tapped the first time. A tap is
    /// one finger's press, no other down, let go of where it came down
    /// before it would be held long.
    #[must_use]
    fn on_double_tap(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers.double_tap = Some(message);
            view
        })
    }

    /// Has a drag of it move the window it is in, a double click make the
    /// window as large as it goes or back, and the pointer's secondary
    /// button show the window's menu, as a title bar does: on what the
    /// views in it take no presses of.
    #[must_use]
    fn window_handle(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers.moves_window = true;
            view
        })
    }

    /// Has a press on it, let go of over it, have the compositor do
    /// `control` to the window it is in.
    #[must_use]
    fn on_press_window(self, control: WindowControl) -> Self {
        self.with_view(move |mut view| {
            view.handlers.window = Some(control);
            view
        })
    }

    /// Has the component told what it is pressed with by a click that
    /// closes the menu of another view of its surface too, as one of the
    /// buttons of a bar opening menus instead of only closing that menu.
    #[must_use]
    fn opens_menu(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers.opens_menu = true;
            view
        })
    }

    /// Keeps the presses on it that nothing in it takes from what it is
    /// in, telling nothing of them: a card on a layer that closes when
    /// pressed beside it.
    #[must_use]
    fn absorbs_presses(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers.holds_presses = true;
            view
        })
    }

    /// Has the component told what `pressed` makes of the point on its
    /// surface where each press on it lands, by any button or finger,
    /// beside what in it takes the press: a card that lets go of
    /// something once anything else on it is pressed.
    #[must_use]
    fn on_press_within(self, pressed: impl Fn(f32, f32) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.press_within = Some(Rc::new(pressed));
            view
        })
    }

    /// Has the component told `picked` each time a view in it is pressed
    /// and tells what it does, after that: a list put away once a row of it
    /// is picked.
    #[must_use]
    fn on_pick_within(self, picked: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers.picked = Some(picked);
            view
        })
    }

    /// Has the component told what `pressed` makes of the point on its
    /// surface where the pointer's secondary button goes down on it: a
    /// menu opening there.
    #[must_use]
    fn on_secondary_press(self, pressed: impl Fn(f32, f32) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.secondary = Some(Rc::new(pressed));
            view
        })
    }

    /// Has the component told `message` as the pointer's middle button
    /// goes down on it.
    #[must_use]
    fn on_middle_press(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers.middle = Some(message);
            view
        })
    }

    /// Has the component told what `turned` makes of the wheel turning
    /// over it, by whole notches rightward and down: a touchpad's scroll
    /// counts a notch each time it goes as far as one moves.
    #[must_use]
    fn on_wheel(self, turned: impl Fn(f32, f32) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.wheel = Some(Rc::new(turned));
            view
        })
    }

    /// Takes the pointer and fingers over it on a passive layer, which
    /// they go through elsewhere: a card over what is still used beside
    /// it.
    #[must_use]
    fn input_region(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers.solid = true;
            view
        })
    }

    /// Has the component told `message` when it is held still long
    /// enough; it is then not pressed as it is let go of.
    #[must_use]
    fn on_long_press(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers.long_press = Some(message);
            view
        })
    }

    /// As [`WidgetInput::on_long_press`], held long by a finger alone.
    #[must_use]
    fn on_touch_long_press(self, message: Self::Message) -> Self {
        self.with_view(move |mut view| {
            view.handlers.long_press = Some(message);
            view.handlers.held_by_fingers = true;
            view
        })
    }

    /// Has the component told what `dragged` makes of it being dragged,
    /// once a finger on it has moved far enough to drag it; it is then
    /// not pressed as it is let go of.
    #[must_use]
    fn on_drag(self, dragged: impl Fn(Drag) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.drag = Some(Rc::new(dragged));
            view
        })
    }

    /// As [`WidgetInput::on_drag`], but dragged only by a finger moving more
    /// along `axis` than across it; one moving across it scrolls what it
    /// is in, as a card in a row thrown out upward leaves the row to
    /// scroll sideways.
    #[must_use]
    fn on_drag_along(self, axis: Axis, dragged: impl Fn(Drag) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.drag = Some(Rc::new(dragged));
            view.handlers.drag_along = Some(axis);
            view
        })
    }

    /// As [`WidgetInput::on_drag`], but dragged only by a press begun on a view in
    /// it marked [`WidgetInput::drag_handle`]; one begun anywhere else in it
    /// scrolls what it is in, as on a list whose rows are dragged into
    /// order by their handles.
    #[must_use]
    fn on_drag_by_handle(self, dragged: impl Fn(Drag) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.drag = Some(Rc::new(dragged));
            view.handlers.dragged_by_handle = true;
            view
        })
    }

    /// Where what it is in is dragged from, by [`WidgetInput::on_drag_by_handle`].
    #[must_use]
    fn drag_handle(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers.drag_handle = true;
            view
        })
    }

    /// Has a drag of it carry `text` off its surface to whatever takes it,
    /// under the view `icon` makes, held by its middle unless it says
    /// otherwise, and made anew as what is under it takes it or not. Its
    /// drag is told as it begins and once it ends, wherever it was let go,
    /// where it began: what is under it on the way is told by what it is
    /// carried over.
    #[must_use]
    fn draggable(
        self,
        text: impl Into<String>,
        icon: impl Fn(&DragPreview) -> View<Self::Message> + 'static,
    ) -> Self {
        self.with_view(move |mut view| {
            view.handlers.carries = Some(Carries {
                carried: DropData::Text(text.into()),
                icon: Rc::new(icon),
                thrown_away: false,
            });
            view
        })
    }

    /// Has a drag of it carry the files of `uris` off its surface, as
    /// [`WidgetInput::draggable`] carries text, their URIs as text too.
    #[must_use]
    fn draggable_files(
        self,
        uris: Vec<String>,
        icon: impl Fn(&DragPreview) -> View<Self::Message> + 'static,
    ) -> Self {
        self.with_view(move |mut view| {
            view.handlers.carries = Some(Carries {
                carried: DropData::Files(uris),
                icon: Rc::new(icon),
                thrown_away: false,
            });
            view
        })
    }

    /// Has what it carries be thrown away when nothing takes it: its icon
    /// fades out where dropped instead of returning to its origin.
    #[must_use]
    fn discard_on_cancel(self) -> Self {
        self.with_view(move |mut view| {
            if let Some(carries) = &mut view.handlers.carries {
                carries.thrown_away = true;
            }
            view
        })
    }

    /// Has it held by `x` and `y` from its corner as a drag's icon, in
    /// place of its middle.
    #[must_use]
    fn drag_hotspot(self, x: impl Into<Length>, y: impl Into<Length>) -> Self {
        let x = x.into().0;
        let y = y.into().0;
        self.with_view(move |mut view| {
            view.look.held = Some(Point { x, y });
            view
        })
    }

    /// Has the component told what `carried` makes of text carried over
    /// it by a drag, from this program or another: it takes the text while
    /// that makes something of it, and is then told where it goes, whether
    /// it leaves, and what it was when it is let go of over it.
    #[must_use]
    fn on_drop(self, carried: impl Fn(DropEvent) -> Option<Self::Message> + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.carried = Some(Rc::new(carried));
            view
        })
    }

    /// Has the component told what `rested` makes of what a drag carries
    /// once it has rested over it for [`meridian_motion::SPRING_LOADING`],
    /// as a folder springs open under a file held over it; again only after
    /// the drag leaves it and comes back. It need not take what is carried.
    #[must_use]
    fn spring_loaded(self, rested: impl Fn(&DragData) -> Option<Self::Message> + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.spring_loaded = Some(Rc::new(rested));
            view
        })
    }

    /// Has the component told what `touched` makes of each finger landing
    /// on it, from where it lands to where it lifts, wherever it goes
    /// meanwhile. It reads them ahead of the views in it, which take none
    /// of them.
    #[must_use]
    fn on_touch(self, touched: impl Fn(Touch) -> Option<Self::Message> + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.touch = Some(Rc::new(touched));
            view
        })
    }

    /// Has the vibration motor felt as `feel` each time what
    /// [`WidgetInput::on_press`] or [`WidgetInput::on_tap`] says is told, as a switch
    /// flips.
    #[must_use]
    fn haptic(self, feel: Haptic) -> Self {
        self.with_view(move |mut view| {
            view.handlers.feel = Some(feel);
            view
        })
    }

    /// Has the vibration motor felt as `felt` makes of each finger
    /// [`WidgetInput::on_touch`] reads, as a slider reaching an end is.
    #[must_use]
    fn touch_haptic(self, felt: impl Fn(&Touch) -> Option<Haptic> + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.touch_feel = Some(Rc::new(felt));
            view
        })
    }

    /// Has the component told what `pointed` makes of where on the
    /// surface the pointer is each time it moves over the view, and of none
    /// once it leaves it.
    #[must_use]
    fn on_pointer(self, pointed: impl Fn(Option<(f32, f32)>) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.pointer = Some(Rc::new(pointed));
            view
        })
    }

    /// Has the component told what `struck` makes of each key pressed or
    /// let go of while it, or a view in it, has the keyboard's focus; a
    /// key it makes nothing of goes on to the view it is in.
    #[must_use]
    fn on_key(self, struck: impl Fn(&Keystroke) -> Option<Self::Message> + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.key = Some(Rc::new(struck));
            view
        })
    }

    /// Tells `message` when `accelerator`, written as `<Control>q`, is
    /// pressed anywhere on its surface, unless the view with the keyboard's
    /// focus or one it is in takes the key first, as a text field takes
    /// the keys it edits with. Of several views saying the same, the one
    /// the focus is in wins, then the one drawn on top; while a modal view
    /// shows, only those in it count.
    #[must_use]
    fn shortcut(self, accelerator: &str, message: Self::Message) -> Self {
        let accelerator = accelerator.to_owned();
        self.with_view(move |mut view| {
            view.handlers.shortcuts.push((accelerator, message));
            view
        })
    }

    /// While not `sensitive`, neither it nor what is in it takes presses,
    /// touches, keys or the focus, and it is drawn half faded; the focus
    /// it had goes, and comes back to what asks for it once it is
    /// sensitive again.
    #[must_use]
    fn enabled(self, sensitive: bool) -> Self {
        self.with_view(move |mut view| {
            view.handlers.insensitive = !sensitive;
            view
        })
    }

    /// Drawn as it is, but taking nothing, all input going to what is under
    /// it: a picture of a view being dragged.
    #[must_use]
    fn inert(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers.inert = true;
            view
        })
    }

    /// Takes the pointer and presses `beyond` its edges as well, for a
    /// target smaller than a pointer or a finger is sure to hit.
    #[must_use]
    fn hit_slop(self, beyond: Insets) -> Self {
        self.with_view(move |mut view| {
            view.handlers.reach = beyond;
            view
        })
    }

    /// What is in it takes presses where it is drawn past this view's own
    /// room, as it is drawn there: views moved on to further pages, in the
    /// first of a set of pages.
    #[must_use]
    fn input_overflow(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers.spills = true;
            view
        })
    }

    /// Whether it takes the keyboard's focus, Tab moving it there; views
    /// pressed and text fields do unless said otherwise.
    #[must_use]
    fn focusable(self, focusable: bool) -> Self {
        self.with_view(move |mut view| {
            view.handlers.focusable = Some(focusable);
            view
        })
    }

    /// Has it take the keyboard's focus whenever nothing on its surface
    /// has it, as it shows and after what had it goes.
    #[must_use]
    fn autofocus(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers.autofocus = true;
            view
        })
    }

    /// Keeps the keyboard's focus in it while it shows, as a dialog over
    /// its window does: Tab goes round what is in it alone, and the focus
    /// goes back where it was once it is gone.
    #[must_use]
    fn modal(self) -> Self {
        self.with_view(move |mut view| {
            view.handlers.modal = true;
            view
        })
    }

    /// Has it take the keyboard's focus from whatever has it as it comes
    /// onto a surface already shown or opens on a popover, and each time
    /// `generation` is another than it was last described with; described
    /// with its surface, it only says which it is.
    #[must_use]
    fn focus_on_show(self, generation: impl Hash) -> Self {
        self.with_view(move |mut view| {
            view.handlers.take_focus = Some(Key::of(generation));
            view
        })
    }

    /// Moves the scroll view that the view keyed `key` in it is in to show
    /// that view from its start, as it comes and each time `generation`
    /// is another than it was last described with.
    #[must_use]
    fn reveals(self, key: impl Hash, generation: impl Hash) -> Self {
        self.with_view(move |mut view| {
            view.handlers.reveals = Some((Key::of(key), Key::of(generation)));
            view
        })
    }

    /// Has the component told what `focused` makes of the keyboard's
    /// focus coming to it or a view in it, with true, and of it leaving,
    /// with false. The focus is in it only while its surface has the
    /// keyboard.
    #[must_use]
    fn on_focus(self, focused: impl Fn(bool) -> Self::Message + 'static) -> Self {
        self.with_view(move |mut view| {
            view.handlers.focus = Some(Rc::new(focused));
            view
        })
    }
}

impl<W: Widget> WidgetInput for W {}

/// What assistive technologies are told of a widget.
pub trait WidgetAccess: Widget {
    /// Names what it does in `text`, on a card under it once the pointer
    /// has rested on it a moment, for as long as it stays there; pressed,
    /// it is put away until the pointer comes again.
    #[must_use]
    fn tooltip(self, text: impl Into<String>) -> Self {
        self.with_view(move |mut view| {
            view.handlers.tooltip = Some(text.into());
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
}

impl<W: Widget> WidgetAccess for W {}

/// How a widget moves and changes: transitions, entrances and motions the compositor runs.
pub trait WidgetMotion: Widget {
    /// Its place, size, opacity and colors glide to what they change to
    /// on `spring`, which it fades out on when it is taken away. It
    /// appears at once.
    #[must_use]
    fn animate(self, spring: Spring) -> Self {
        self.with_view(move |mut view| {
            view.look.spring = Some(spring);
            view
        })
    }

    /// Has its fill go over to another color it is given on `spring`, as
    /// a tint does, while its size and place follow at once.
    #[must_use]
    fn color_transition(self, spring: Spring) -> Self {
        self.with_view(move |mut view| {
            view.look.recolor = Some(spring);
            view
        })
    }

    /// Shakes it as what is refused shakes each time `refusals` changes:
    /// how often what it holds was refused. It shakes no more than it
    /// moves when less motion is asked for.
    #[must_use]
    fn refused(self, refusals: u32) -> Self {
        self.with_view(move |mut view| {
            view.look.refusals = refusals;
            view
        })
    }

    /// Has it leap up `height` and back down along a parabola, a leap
    /// every `period` seconds at the usual pace, as an icon does while its
    /// app starts, coming to rest after `leaps` leaps counted from when it
    /// began, or going on while `leaps` is 0; told later how many, it
    /// lands once the leap it is in comes down. One no longer leaping
    /// finishes its leaps, or comes down at once on a spring from leaping
    /// on. It leaps by moving its group, so it is to be a view of its own,
    /// at rest where it is laid out: inside the one that moves.
    #[must_use]
    fn bounce(self, height: impl Into<Length>, period: f32, leaps: u32) -> Self {
        let height = height.into().0;
        self.with_view(move |view| view.bounce_toward((0.0, -height), period, leaps))
    }

    /// Has it leap as [`WidgetMotion::bounce`] does, but `by` across and down at
    /// the top of each leap: away from the side of the display a dock
    /// along it is on.
    #[must_use]
    fn bounce_toward(self, by: (f32, f32), period: f32, leaps: u32) -> Self {
        self.with_view(move |mut view| {
            view.look.leap = Some(Leap { by, period, leaps });
            view
        })
    }

    /// Has it go from how it is described to how `to` poses it as `by`
    /// comes in from 0 to 1, drawn by the compositor as `by` moves: the
    /// header that grows as the Control Center comes down, the small clock
    /// it takes the place of. It is posed by moving its group, as a leap is.
    #[must_use]
    fn driven(self, by: Driver, to: Pose) -> Self {
        self.with_view(move |view| view.driven_until(by, 1.0, to))
    }

    /// The same, all the way posed once `by` is at `until` and staying so
    /// on to 1: what changes as soon as a sheet coming down is under it.
    #[must_use]
    fn driven_until(self, by: Driver, until: f32, to: Pose) -> Self {
        self.with_view(move |mut view| {
            view.look.driven = Some((by, until.clamp(f32::MIN_POSITIVE, 1.0), to));
            view
        })
    }

    /// Has its fill grow and shrink about its middle, up to `swing` taller
    /// and as much shorter as the sum of `sines` says, for as long as it
    /// is described so, drawn by the compositor; one no longer waving
    /// glides back on a spring.
    #[must_use]
    fn waving(self, swing: f32, sines: [Sine; 3]) -> Self {
        self.with_view(move |mut view| {
            view.look.wave = Some(Wave { swing, sines });
            view
        })
    }

    /// Has it fade down and back up again and again while `pulsing`, drawn
    /// by the compositor, as what stands for something on its way does;
    /// it rests when less motion is asked for.
    #[must_use]
    fn pulses(self, pulsing: bool) -> Self {
        self.with_view(move |mut view| {
            view.look.pulse = pulsing;
            view
        })
    }

    /// Has it come from `x` and `y` away from where it is drawn each time
    /// `arrival` is another, there at once and gliding to its place on its
    /// spring: what is let go of somewhere going into its place from there.
    /// It comes at the scale [`WidgetMotion::enter_scaled`] gives it too.
    #[must_use]
    fn enter_from(self, x: impl Into<Length>, y: impl Into<Length>, arrival: impl Hash) -> Self {
        let x = x.into().0;
        let y = y.into().0;
        self.with_view(move |mut view| {
            let scale = view.look.arrival.map_or(1.0, |(_, scale, _)| scale);
            view.look.arrival = Some((Point { x, y }, scale, Key::of(arrival)));
            view
        })
    }

    /// Has it come from `scale` times its size about its middle each time
    /// `arrival` is another, there at once and shrinking or growing to its
    /// size on its spring; from where [`WidgetMotion::enter_from`] says too, as
    /// a page grows out of what opened it.
    #[must_use]
    fn enter_scaled(self, scale: f32, arrival: impl Hash) -> Self {
        self.with_view(move |mut view| {
            let from = view
                .look
                .arrival
                .map_or_else(Point::default, |(from, _, _)| from);
            view.look.arrival = Some((from, scale, Key::of(arrival)));
            view
        })
    }

    /// Draws it a little smaller while it is pressed, shrinking and
    /// growing back on [`Spring::QUICK`], as a control with room around it
    /// does: a tile or a round button.
    #[must_use]
    fn press_scale(self) -> Self {
        self.with_view(move |mut view| {
            view.look.sinks = true;
            view
        })
    }

    /// Has it come into a view already drawn with its clip opening down
    /// from nothing as it fades in, and go with its clip folding back up as
    /// it fades out, on its spring, while what is after it glides into or
    /// out of its room: a row coming into a list or going from it. Rows of
    /// a column coming or going together each open or fold along the edge
    /// of the one above. It is to clip and animate; on a surface drawn for
    /// the first time it is there at once.
    #[must_use]
    fn collapse_transition(self) -> Self {
        self.with_view(move |mut view| {
            view.look.folds = true;
            view
        })
    }
}

impl<W: Widget> WidgetMotion for W {}

/// The toolkit's own looks: parts of the desktop, controls in their states, glass.
pub trait WidgetMaterial: Widget {
    // Materials: the looks of the parts of the desktop and its controls,
    // in the style of the surface the widget shows on.

    /// A part of the desktop of `tier`: glass, tinted and rimmed as the
    /// tier is, where the style has glass, and the plain card otherwise.
    /// Either casts the tier's shadow and sets the color what is on it is
    /// drawn in. Its corners are its own.
    #[must_use]
    fn part(self, tier: Tier) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| controls::part(look, style, tier, style.card))
        })
    }

    /// A dialog over everything: glass and shadowed as [`Tier::Dialog`]
    /// parts are, and in the dialog's colors where the style has no
    /// glass.
    #[must_use]
    fn dialog(self) -> Self {
        self.with_view(move |view| {
            view.styled(|look, style| controls::part(look, style, Tier::Dialog, style.dialog))
        })
    }

    /// The glass of a part of `tier` under its fill, for one drawn in
    /// pieces of its own.
    #[must_use]
    fn tier_glass(self, tier: Tier) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| look.glass = Some(controls::tier_glass(style, tier)))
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

    /// A control that destroys what it is for, in the destructive red.
    #[must_use]
    fn destructive(self, on_glass: bool) -> Self {
        self.with_view(move |view| {
            view.styled(move |look, style| controls::destructive(look, style, on_glass))
        })
    }
}

impl<W: Widget> WidgetMaterial for W {}

impl<M> Widget for View<M> {
    type Message = M;

    fn with_view(self, change: impl FnOnce(View<M>) -> View<M>) -> Self {
        change(self)
    }
}

impl<W: Widget> crate::meridian::Pulls for W {
    fn shut_by(self, swipe: Swipe) -> Self {
        self.with_view(move |mut view| {
            view.handlers.shut_by = Some(swipe);
            view
        })
    }

    fn opens_by(self, swipe: Swipe, pulled: Pulled) -> Self {
        self.with_view(move |mut view| {
            view.handlers.opens.push((swipe, pulled));
            view
        })
    }
}
