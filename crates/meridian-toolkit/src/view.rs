//! What a component shows, described anew from its state each time it
//! changes: boxes of other views, labels, and how each is laid out and
//! painted.

mod map;
mod widget;

pub(crate) use widget::with_alternate;
pub use widget::{
    IntoView, Widget, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial,
    WidgetMotion, into_view,
};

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
use meridian_style::Style;
use meridian_text::Font;
pub use xkbcommon::xkb::Keysym;

pub use crate::entry::Secret;
use crate::{access::Access, haptics::Haptic, image::Image, widgets};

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
    pub(crate) take_focus: bool,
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
            take_focus: false,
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

/// `icon`, as a desktop entry names an app's, as a view `size` pixels
/// square: the icon theme's, or the picture in its file.
#[track_caller]
pub fn desktop_icon<M>(icon: &meridian_desktop::Icon, size: impl Into<Length>) -> View<M> {
    let size = size.into().0;
    match icon {
        meridian_desktop::Icon::Named(name) => self::icon(name.clone(), size).into(),
        meridian_desktop::Icon::File(path) => picture(path.clone()).min_size(size, size),
    }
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
    pub(crate) fn reveals(mut self, key: impl Hash, generation: impl Hash) -> Self {
        self.handlers.reveals = Some((Key::of(key), Key::of(generation)));
        self
    }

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
