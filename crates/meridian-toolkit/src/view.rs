//! What a component shows, described anew from its state each time it
//! changes: boxes of other views, labels, and how each is laid out and
//! painted.

use std::{
    any::Any,
    hash::{BuildHasher, Hash},
    ops::Range,
    path::PathBuf,
    rc::Rc,
};

use meridian_canvas::{Color, Contrast, Driver, DropShadow, Filter, Point, Sine};
use meridian_motion::Spring;
use meridian_style::Style;
pub use xkbcommon::xkb::Keysym;

pub use crate::entry::Secret;
use crate::{
    access::{Access, Role, Value},
    haptics::Feel,
    image::Image,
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
    Along(f32),
}

/// Room around a view, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Sides {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Sides {
    pub fn all(each: f32) -> Self {
        Self {
            top: each,
            right: each,
            bottom: each,
            left: each,
        }
    }

    pub(crate) fn along(&self, axis: Axis) -> f32 {
        match axis {
            Axis::Across => self.left + self.right,
            Axis::Down => self.top + self.bottom,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Layout {
    pub(crate) margin: Sides,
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
    Current(f32),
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
            (Self::Current(one), Self::Current(other)) => one == other,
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
            Self::Current(alpha) => Self::Current(alpha * opacity),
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
            Self::Current(alpha) => meridian_style::alpha(foreground, alpha),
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
    pub(crate) offset: Point,
    pub(crate) drawn_at: Option<Point>,
    pub(crate) scale: f32,
    pub(crate) spring: Option<Spring>,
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
            offset: Point::default(),
            drawn_at: None,
            scale: 1.0,
            spring: None,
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
    pub(crate) font: String,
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
    Scroll(Axis, Box<View<M>>, Option<f32>, Option<usize>),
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
    Styled(Box<dyn FnOnce(&Style) -> View<M>>),
}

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
    pub(crate) font: String,
    pub(crate) color: Option<Paint>,
    pub(crate) centred: bool,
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
pub struct Carry {
    pub carried: Carried,
    pub phase: CarryPhase,
    pub x: f32,
    pub y: f32,
}

/// What a drag carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Carried {
    /// Text, known on the way when the drag is of a view of this program's.
    Text(Option<String>),
    /// Files, their names as text too.
    Files,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CarryPhase {
    /// Carried onto the view, or on over it.
    Over,
    /// Carried off it, or the drag ended elsewhere.
    Left,
    /// Let go of over it, with what was carried.
    Dropped(Dropped),
}

/// What was let go of over a view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dropped {
    Text(String),
    /// The files' URIs.
    Files(Vec<String>),
}

/// What a drag's icon is made as: whether what is under it takes it, and
/// where on the view it carries off the drag took it, and how large that
/// view is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lifting {
    pub taken: bool,
    pub from: (f32, f32),
    pub size: (f32, f32),
}

pub(crate) type MakesIcon<M> = Rc<dyn Fn(&Lifting) -> View<M>>;

pub(crate) struct Carries<M> {
    pub(crate) carried: Dropped,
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
        }
    }
}

pub(crate) type KeyReader<M> = Rc<dyn Fn(&Keystroke) -> Option<M>>;

pub(crate) type Edited<M> = Rc<dyn Fn(&str) -> M>;

pub(crate) type Focused<M> = Rc<dyn Fn(bool) -> M>;

pub(crate) type Pointed<M> = Rc<dyn Fn(Option<(f32, f32)>) -> M>;

pub(crate) type Rested<M> = Rc<dyn Fn(&Carried) -> Option<M>>;
pub(crate) type FeltTouch = Rc<dyn Fn(&Touch) -> Option<Feel>>;

pub(crate) struct Handlers<M> {
    pub(crate) press: Option<M>,
    pub(crate) finger_press: Option<M>,
    pub(crate) tap: Option<M>,
    pub(crate) double_tap: Option<M>,
    pub(crate) link: Option<Rc<dyn Fn(usize) -> M>>,
    pub(crate) holds_presses: bool,
    pub(crate) press_within: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) solid: bool,
    pub(crate) long_press: Option<M>,
    pub(crate) held_by_fingers: bool,
    pub(crate) secondary: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) middle: Option<M>,
    pub(crate) wheel: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) drag: Option<Rc<dyn Fn(Drag) -> M>>,
    pub(crate) drag_along: Option<Axis>,
    pub(crate) dragged_by_handle: bool,
    pub(crate) drag_handle: bool,
    pub(crate) carries: Option<Carries<M>>,
    pub(crate) carried: Option<Rc<dyn Fn(Carry) -> Option<M>>>,
    pub(crate) spring_loaded: Option<Rested<M>>,
    pub(crate) touch: Option<Rc<dyn Fn(Touch) -> Option<M>>>,
    pub(crate) feel: Option<Feel>,
    pub(crate) touch_feel: Option<FeltTouch>,
    pub(crate) pointer: Option<Pointed<M>>,
    pub(crate) key: Option<KeyReader<M>>,
    pub(crate) input: Option<Edited<M>>,
    pub(crate) submit: Option<M>,
    pub(crate) focusable: Option<bool>,
    pub(crate) autofocus: bool,
    pub(crate) modal: bool,
    pub(crate) arrows: bool,
    pub(crate) take_focus: Option<Key>,
    pub(crate) reveals: Option<(Key, Key)>,
    pub(crate) focus: Option<Focused<M>>,
    pub(crate) scrolled: Option<Rc<dyn Fn(f32) -> M>>,
    pub(crate) turned: Option<Rc<dyn Fn(usize) -> M>>,
    pub(crate) sized: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) placed: Option<Rc<dyn Fn(Placed) -> M>>,
    pub(crate) left_out: Option<Rc<dyn Fn(Vec<usize>) -> M>>,
    pub(crate) insensitive: bool,
    pub(crate) spills: bool,
    pub(crate) inert: bool,
    pub(crate) tooltip: Option<String>,
    pub(crate) opens_menu: bool,
    pub(crate) cursor: Option<Cursor>,
    pub(crate) moves_window: bool,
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
            solid: false,
            long_press: None,
            held_by_fingers: false,
            secondary: None,
            middle: None,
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
            input: None,
            submit: None,
            focusable: None,
            autofocus: false,
            modal: false,
            arrows: false,
            take_focus: None,
            reveals: None,
            focus: None,
            scrolled: None,
            turned: None,
            sized: None,
            placed: None,
            left_out: None,
            insensitive: false,
            spills: false,
            inert: false,
            tooltip: None,
            opens_menu: false,
            cursor: None,
            moves_window: false,
            shut_by: None,
            opens: Vec::new(),
            window: None,
            access: None,
        }
    }
}

impl<M> Handlers<M> {
    pub(crate) fn gestures(&self) -> bool {
        self.press.is_some()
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
    pub(crate) styling: Vec<Styling>,
    pub(crate) kind: Kind<M>,
    pub(crate) layout: Layout,
    pub(crate) look: Look,
    pub(crate) handlers: Handlers<M>,
    pub(crate) popover: Option<Popover<M>>,
    pub(crate) popover_options: PopoverOptions<M>,
}

pub(crate) type Styling = Box<dyn FnOnce(&mut Look, &Style)>;

/// The font views' text is set in when none is given.
pub const DEFAULT_FONT: &str = "Adwaita Sans 11";
/// What heads a part, as a name under a picture.
pub const HEADING_FONT: &str = "Adwaita Sans Bold 11";
/// A dialog's title.
pub const TITLE_FONT: &str = "Adwaita Sans ExtraBold 15";
/// What goes smaller over or under what matters more.
pub const SMALL_FONT: &str = "Adwaita Sans 9";

fn view<M>(kind: Kind<M>) -> View<M> {
    View {
        key: None,
        styling: Vec::new(),
        kind,
        layout: Layout::default(),
        look: Look::default(),
        handlers: Handlers::default(),
        popover: None,
        popover_options: PopoverOptions::default(),
    }
}

fn boxed<M>(axis: Axis, children: impl IntoIterator<Item = View<M>>) -> View<M> {
    view(Kind::Boxed(Boxed {
        axis,
        spacing: 0.0,
        homogeneous: false,
        children: children.into_iter().collect(),
    }))
}

/// `children` side by side.
pub fn row<M>(children: impl IntoIterator<Item = View<M>>) -> View<M> {
    boxed(Axis::Across, children)
}

/// `children` one under the other.
pub fn column<M>(children: impl IntoIterator<Item = View<M>>) -> View<M> {
    boxed(Axis::Down, children)
}

/// `start` and `end` at either end and `middle` between them, in the
/// middle while that leaves them their room, moved aside where it would
/// not; short of room for all three, the ends give it up first, down to
/// the least they take.
pub fn centred_row<M>(start: View<M>, middle: View<M>, end: View<M>) -> View<M> {
    view(Kind::Centred(vec![start, middle, end]))
}

/// `children` over each other, the last on top.
pub fn overlay<M>(children: impl IntoIterator<Item = View<M>>) -> View<M> {
    view(Kind::Overlay(children.into_iter().collect()))
}

/// A line of `text` in the default font.
pub fn label<M>(text: impl Into<String>) -> View<M> {
    view(Kind::Label(Label {
        text: text.into(),
        font: DEFAULT_FONT.to_owned(),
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
    }))
}

/// A text field holding `text`, edited by keys and the pointer.
pub fn entry<M>(text: &str) -> View<M> {
    view(Kind::Entry(Entry {
        text: Secret::from(text),
        secret: false,
        revealed: false,
        placeholder: String::new(),
        digits: false,
        font: DEFAULT_FONT.to_owned(),
        color: None,
        centred: false,
    }))
}

/// A text field holding the secret `text`, a password: it shows a dot for
/// each character, and what it holds is wiped as it goes.
pub fn secret_entry<M>(text: &Secret) -> View<M> {
    view(Kind::Entry(Entry {
        text: text.clone(),
        secret: true,
        revealed: false,
        placeholder: String::new(),
        digits: false,
        font: DEFAULT_FONT.to_owned(),
        color: None,
        centred: false,
    }))
}

/// `children` in a grid, each in the cell it is put in.
pub fn grid<M>(children: impl IntoIterator<Item = View<M>>) -> View<M> {
    view(Kind::Grid(Grid {
        spacing: [0.0; 2],
        homogeneous: [false; 2],
        children: children.into_iter().collect(),
    }))
}

/// `children` in `count` columns all as wide, each in turn under the
/// shortest, so that the columns end about as low.
pub fn columns<M>(count: usize, children: impl IntoIterator<Item = View<M>>) -> View<M> {
    view(Kind::Columns(Columns {
        count: count.max(1),
        spacing: [0.0; 2],
        children: children.into_iter().collect(),
    }))
}

/// The view `build` makes of `of`, made again only when `of` is no
/// longer equal to what it was last made of; else what is shown of it is
/// kept as it was. `build` is a function pointer instead of a closure so
/// nothing but `of` can change what it makes.
pub fn kept<M: 'static, D: PartialEq + 'static>(of: D, build: fn(&D) -> View<M>) -> View<M> {
    view(Kind::Kept(Box::new(Kept { of, build })))
}

/// The view `make` makes in the style of the surface it shows on, for
/// what a paint cannot follow: a symbol or a shape that differ between
/// light and dark, or with glass and without. It shows as an overlay of
/// that view.
pub fn with_style<M>(make: impl FnOnce(&Style) -> View<M> + 'static) -> View<M> {
    view(Kind::Styled(Box::new(make)))
}

/// The one of `children` keyed `shown`.
pub fn stack<M>(shown: impl Hash, children: impl IntoIterator<Item = View<M>>) -> View<M> {
    view(Kind::Stack(Stack {
        shown: Key::of(shown),
        crossfade: None,
        children: children.into_iter().collect(),
    }))
}

/// `content` scrolled along `axis`, cut to the room it is given.
pub fn scroll<M>(axis: Axis, content: View<M>) -> View<M> {
    view(Kind::Scroll(axis, Box::new(content), None, None))
}

/// `children` as pages side by side along `axis`, each as large as the
/// view, one showing at a time: turned by a finger or the pointer dragging
/// them, by the wheel or a touchpad, and coming to rest on one, which it
/// tells; the first showing until said otherwise.
pub fn pages<M>(axis: Axis, children: impl IntoIterator<Item = View<M>>) -> View<M> {
    let pages = boxed(axis, children).homogeneous();
    view(Kind::Scroll(axis, Box::new(pages), None, Some(0)))
}

/// `count` cells `cell` large, `columns` to a row, each made by `build`
/// from its index only once it comes into the window of the scroll view
/// it is in, and let go of as it leaves.
pub fn lazy_grid<M>(
    columns: usize,
    count: usize,
    cell: (f32, f32),
    build: impl Fn(usize) -> View<M> + 'static,
) -> View<M> {
    view(Kind::LazyGrid(LazyGrid {
        columns: columns.max(1),
        fit: None,
        scroll_to: None,
        count,
        cell: [cell.0, cell.1],
        spacing: [0.0; 2],
        build: Rc::new(build),
    }))
}

/// The icon theme's icon `name`, `size` logical pixels square.
pub fn icon<M>(name: impl Into<String>, size: f32) -> View<M> {
    themed_icon([name.into()], size)
}

/// The first of the icons `names` that the icon theme has, as a file's
/// type names its own icon and then more generic ones, `size` logical
/// pixels square.
pub fn themed_icon<M>(names: impl IntoIterator<Item = String>, size: f32) -> View<M> {
    view(Kind::Icon(Icon {
        // A name no icon theme has would be refused with the client.
        names: names
            .into_iter()
            .filter(|name| meridian_canvas::limits::icon_name(name))
            .take(meridian_canvas::limits::ICON_NAMES)
            .collect(),
        size,
        color: None,
    }))
}

/// `icon` as a view `size` pixels square: the icon theme's by the first
/// of its names it has, or the picture in its file.
pub fn gio_icon<M>(icon: &gio::Icon, size: f32) -> View<M> {
    use gio::prelude::*;
    if let Some(path) = icon
        .downcast_ref::<gio::FileIcon>()
        .and_then(|icon| icon.file().path())
    {
        return picture(path).least(size, size);
    }
    let names: Vec<String> = icon
        .downcast_ref::<gio::ThemedIcon>()
        .map(|themed| themed.names().iter().map(ToString::to_string).collect())
        .filter(|names: &Vec<String>| !names.is_empty())
        .unwrap_or_else(|| vec!["application-x-executable".to_owned()]);
    themed_icon(names, size)
}

/// The picture in the file at `path`, covering the room it is given,
/// what is left over cut off evenly; nothing until it is read.
pub fn picture<M>(path: impl Into<PathBuf>) -> View<M> {
    view(Kind::Picture(Pictured::File(path.into())))
}

/// `image`, covering the room it is given as a picture does.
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
pub fn image_part<M>(image: &Image, part: (f32, f32, f32, f32), blocks: u8) -> View<M> {
    view(Kind::Picture(Pictured::Held {
        image: image.clone(),
        part: Some(part),
        blocks: blocks.min(meridian_canvas::limits::BLOCKS),
    }))
}

/// Something going on: a faint ring with an arc going round it in its
/// foreground, 16 pixels across or as large as its room up to 64.
pub fn spinner<M>() -> View<M> {
    view(Kind::Spinner)
}

/// `segments` drawn across the room it is given as `trace` says, taking
/// no room of its own.
pub fn path<M>(segments: Vec<Segment>, trace: Trace) -> View<M> {
    view(Kind::Path(Path { segments, trace }))
}

/// `content` in a line at most `widest` across: when it is wider, cut to
/// that, faded at the ends it runs past, and sliding to its end and back,
/// waiting a while at each, as a line too long for its room does.
pub fn marquee<M>(content: View<M>, widest: f32) -> View<M> {
    view(Kind::Marquee(Box::new(content), widest))
}

/// Nothing, taking only the room it is given at least.
pub fn empty<M>() -> View<M> {
    view(Kind::Empty)
}

impl<M> View<M> {
    #[must_use]
    pub fn key(mut self, key: impl Hash) -> Self {
        self.key = Some(Key::of(key));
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

    /// Room between a box's children, or a grid's columns and rows.
    #[must_use]
    pub fn spacing(mut self, spacing: f32) -> Self {
        match &mut self.kind {
            Kind::Boxed(boxed) => boxed.spacing = spacing,
            Kind::Grid(grid) => grid.spacing = [spacing; 2],
            Kind::Columns(columns) => columns.spacing = [spacing; 2],
            Kind::LazyGrid(grid) => grid.spacing = [spacing; 2],
            _ => {}
        }
        self
    }

    /// Room between a grid's columns, and between its rows; or between
    /// columns and between the views in each.
    #[must_use]
    pub fn grid_spacing(mut self, columns: f32, rows: f32) -> Self {
        match &mut self.kind {
            Kind::Grid(grid) => grid.spacing = [columns, rows],
            Kind::Columns(shown) => shown.spacing = [columns, rows],
            Kind::LazyGrid(grid) => grid.spacing = [columns, rows],
            _ => {}
        }
        self
    }

    /// A lazy grid's columns as many as fit, between `least` and `most`,
    /// its cells widened to fill the room it is given.
    #[must_use]
    pub fn fit_columns(mut self, least: usize, most: usize) -> Self {
        if let Kind::LazyGrid(grid) = &mut self.kind {
            grid.fit = Some((least.max(1), most.max(least).max(1)));
        }
        self
    }

    /// Moves the scroll view a lazy grid is in to show its cell `index`
    /// first, each time `generation` is another.
    #[must_use]
    pub fn scrolled_to(mut self, index: usize, generation: impl Hash) -> Self {
        if let Kind::LazyGrid(grid) = &mut self.kind {
            grid.scroll_to = Some((Key::of(generation), ScrollTo::Start(index)));
        }
        self
    }

    /// Moves the scroll view a lazy grid is in as little as shows its
    /// cells from `first` to `last`, each time `generation` is another.
    #[must_use]
    pub fn brought_into_sight(mut self, first: usize, last: usize, generation: impl Hash) -> Self {
        if let Kind::LazyGrid(grid) = &mut self.kind {
            grid.scroll_to = Some((Key::of(generation), ScrollTo::Sight(first, last)));
        }
        self
    }

    /// A scroll view as long along its axis as its content asks, up to
    /// `most`, scrolling only past that.
    #[must_use]
    pub fn grows_to(mut self, most: f32) -> Self {
        if let Kind::Scroll(_, _, grows, _) = &mut self.kind {
            *grows = Some(most);
        }
        self
    }

    /// Pages turned to the one at `index`, on the compositor's spring, each
    /// time it is another than described before; at once as they first
    /// show.
    #[must_use]
    pub fn showing(mut self, index: usize) -> Self {
        if let Kind::Scroll(_, _, _, Some(showing)) = &mut self.kind {
            *showing = index;
        }
        self
    }

    /// Has the component told what `turned` makes of the page that pages
    /// come to rest on, each time it is another.
    #[must_use]
    pub fn on_turned(mut self, turned: impl Fn(usize) -> M + 'static) -> Self {
        self.handlers.turned = Some(Rc::new(turned));
        self
    }

    /// A box's children each as large as the largest along it; a grid's
    /// columns each as wide as the widest, and its rows as tall as the
    /// tallest.
    #[must_use]
    pub fn homogeneous(mut self) -> Self {
        match &mut self.kind {
            Kind::Boxed(boxed) => boxed.homogeneous = true,
            Kind::Grid(grid) => grid.homogeneous = [true; 2],
            _ => {}
        }
        self
    }

    /// A grid's columns each as wide as the widest, or its rows each as
    /// tall as the tallest.
    #[must_use]
    pub fn grid_homogeneous(mut self, columns: bool, rows: bool) -> Self {
        if let Kind::Grid(grid) = &mut self.kind {
            grid.homogeneous = [columns, rows];
        }
        self
    }

    /// Puts it in a grid at `column` and `row`, spanning `columns` and
    /// `rows`.
    #[must_use]
    pub fn cell(mut self, column: usize, row: usize, columns: usize, rows: usize) -> Self {
        self.layout.cell = Cell {
            at: [column, row],
            span: [columns.max(1), rows.max(1)],
        };
        self
    }

    #[must_use]
    pub fn margin(mut self, margin: Sides) -> Self {
        self.layout.margin = margin;
        self
    }

    #[must_use]
    pub fn align(mut self, across: Align, down: Align) -> Self {
        self.layout.align = [across, down];
        self
    }

    /// Takes room left over by its siblings each way it says, or none,
    /// whatever its children take.
    #[must_use]
    pub fn expand(mut self, across: bool, down: bool) -> Self {
        self.layout.expand = [Some(across), Some(down)];
        self
    }

    /// Takes at least this much room, its margins aside.
    #[must_use]
    pub fn least(mut self, width: f32, height: f32) -> Self {
        self.layout.least = [width, height];
        self
    }

    /// Takes no more than `width` across, its margins aside, unless what
    /// is in it cannot take less: what is in it is laid out in that, as
    /// text wrapping there.
    #[must_use]
    pub fn most_across(mut self, width: f32) -> Self {
        self.layout.most[0] = Some(width);
        self
    }

    /// Takes no more than `height` down, its margins aside, unless what is
    /// in it cannot take less: what is in it is laid out in that, a scroll
    /// view in it scrolling instead of growing past it.
    #[must_use]
    pub fn most_down(mut self, height: f32) -> Self {
        self.layout.most[1] = Some(height);
        self
    }

    /// Takes no more than `height` down in what it is in, its margins
    /// aside, whatever is in it: that is laid out as though it took all it
    /// would, past its end, where a view it is in that clips cuts it off;
    /// a list folding away under the card it is on.
    #[must_use]
    pub fn cut_down(mut self, height: f32) -> Self {
        self.layout.cut = Some(height.max(0.0));
        self
    }

    /// Takes all the room across it is given up to `tightening`, then less
    /// and less of what is past that, up to `most`, centered: a page's
    /// content, which a wide window does not stretch out.
    #[must_use]
    pub fn clamp(mut self, most: f32, tightening: f32) -> Self {
        self.layout.clamp = Some((most, tightening));
        self
    }

    /// In a row that is the start, middle or end of a centered row, or is
    /// in one of them, it is left out while the centered row is short of
    /// the least room its views take: those of the lowest `rank` first,
    /// across all three, until what is left fits.
    #[must_use]
    pub fn gives_way(mut self, rank: u32) -> Self {
        self.layout.gives_way = Some(rank);
        self
    }

    /// In a row, it shows in place of the views of the row left out as
    /// they give way, and only while any are, there or in the other rows
    /// of its start, middle or end; the row takes no room for it otherwise.
    #[must_use]
    pub fn for_left_out(mut self) -> Self {
        self.layout.for_left_out = true;
        self
    }

    /// In a row in one of a centered row's start, middle and end, it takes
    /// no room and shows nothing while all in the rows it holds that give
    /// way is left out, and nothing in them stays: an island of a bar
    /// whose applets all left it.
    #[must_use]
    pub fn collapses(mut self) -> Self {
        self.layout.collapses = true;
        self
    }

    /// Takes `share` of the room across it is given, from none to all of
    /// it, whatever it would take otherwise: the filled part of a level.
    #[must_use]
    pub fn share_across(mut self, share: f32) -> Self {
        self.layout.share = Some(share.clamp(0.0, 1.0));
        self
    }

    /// What its labels and symbolic icons are drawn in, and what is in it
    /// that says none of its own.
    #[must_use]
    pub fn foreground(self, paint: impl Into<Paint>) -> Self {
        let paint = paint.into();
        self.looks(move |look| look.foreground = Some(paint))
    }

    #[must_use]
    pub fn fill(self, fill: impl Into<Fill>) -> Self {
        let fill = fill.into();
        self.looks(move |look| look.fill = Some(fill))
    }

    /// Its fill while the pointer is over it.
    #[must_use]
    pub fn hovered_fill(self, fill: impl Into<Fill>) -> Self {
        let fill = fill.into();
        self.looks(move |look| look.hovered = Some(fill))
    }

    /// Its fill while it is pressed.
    #[must_use]
    pub fn pressed_fill(self, fill: impl Into<Fill>) -> Self {
        let fill = fill.into();
        self.looks(move |look| look.pressed = Some(fill))
    }

    /// Its fill while it shows the focus.
    #[must_use]
    pub fn focused_fill(self, fill: impl Into<Fill>) -> Self {
        let fill = fill.into();
        self.looks(move |look| look.focused = Some(fill))
    }

    /// Shows the focus, its ring and its focused fill, while what has the
    /// focus is in it, which shows none of its own: a text field in a
    /// pill with a button beside it, the pill ringed as one.
    #[must_use]
    pub fn focus_within(mut self) -> Self {
        self.look.focus_within = true;
        self
    }

    /// Shows the focus by its focused fill alone, or not at all: a text
    /// field set in a box with nothing to show it, as a search field.
    #[must_use]
    pub fn ringless(self) -> Self {
        self.looks(|look| look.ringless = true)
    }

    /// Has Up and Down move the keyboard's focus to the view after or
    /// before the one with it among those in it that take it, as a menu's
    /// items, stopping at the first and the last.
    #[must_use]
    pub fn arrows(mut self) -> Self {
        self.handlers.arrows = true;
        self
    }

    /// Shows `content` beside it on `side`, or the other side when there
    /// is no room there, on a surface of its own over what is around.
    #[must_use]
    pub fn popover(mut self, side: Side, content: View<M>) -> Self {
        self.popover = Some(Popover {
            side,
            root: Box::new(content),
        });
        self
    }

    /// Has the pointer look as `cursor` says over it, unless a view in it
    /// says otherwise.
    #[must_use]
    pub fn cursor(mut self, cursor: Cursor) -> Self {
        self.handlers.cursor = Some(cursor);
        self
    }

    /// Names what it does in `text`, on a card under it once the pointer
    /// has rested on it a moment, for as long as it stays there; pressed,
    /// it is put away until the pointer comes again.
    #[must_use]
    pub fn tooltip(mut self, text: impl Into<String>) -> Self {
        self.handlers.tooltip = Some(text.into());
        self
    }

    /// Moves its popover by `x` and `y` from where its side puts it.
    #[must_use]
    pub fn popover_offset(mut self, x: f32, y: f32) -> Self {
        self.popover_options.offset = (x, y);
        self
    }

    /// Lays it out with a corner at (`x`, `y`) of the room it is given,
    /// margins and all: its top left, or on a side where it would not all
    /// be in the room, the corner on the other, for it to open away from
    /// that side. Where neither fits it goes as near as it is all in the
    /// room, `edge` clear of its sides.
    #[must_use]
    pub fn corner_at(mut self, x: f32, y: f32, edge: f32) -> Self {
        self.layout.corner = Some(Corner { at: (x, y), edge });
        self
    }

    /// Lines its popover up with the start or the end of its side, going
    /// on past it, in place of the middle.
    #[must_use]
    pub fn popover_align(mut self, align: Align) -> Self {
        self.popover_options.align = align;
        self
    }

    /// Lets the pointer and fingers through its popover, to what is under
    /// it, as for something shown only to be seen.
    #[must_use]
    pub fn passive_popover(mut self) -> Self {
        self.popover_options.passive = true;
        self
    }

    /// Has the component told where its popover went, as it shows and each
    /// time it moves.
    #[must_use]
    pub fn on_popover_placed(mut self, placed: impl Fn(Placed) -> M + 'static) -> Self {
        self.popover_options.placed = Some(Rc::new(placed));
        self
    }

    /// Has its popover take the pointer and fingers while it shows, as a
    /// menu does: pressed outside it, it is dismissed and the component is
    /// told `dismissed`, to stop showing it.
    #[must_use]
    pub fn on_popover_dismissed(mut self, dismissed: M) -> Self {
        self.popover_options.dismissed = Some(dismissed);
        self
    }

    /// Has the component told `message` when it is pressed, by a finger or
    /// the pointer's first button, and let go of over it.
    #[must_use]
    pub fn on_press(mut self, message: M) -> Self {
        self.handlers.press = Some(message);
        self
    }

    /// Has the component told `message` in place of what [`View::on_press`]
    /// says for touch presses instead of pointer presses: for actions only
    /// for touch, as the on-screen keys.
    #[must_use]
    pub fn on_finger_press(mut self, message: M) -> Self {
        self.handlers.finger_press = Some(message);
        self
    }

    /// Has the component told `message` when it is pressed and let go of
    /// where it came down, not dragged across it: what a press anywhere on
    /// a large backdrop does, which a drag over it should not.
    #[must_use]
    pub fn on_tap(mut self, message: M) -> Self {
        self.handlers.tap = Some(message);
        self
    }

    /// Has the component told `message` when a finger taps it twice in
    /// quick succession, about where it tapped the first time. A tap is
    /// one finger's press, no other down, let go of where it came down
    /// before it would be held long.
    #[must_use]
    pub fn on_double_tap(mut self, message: M) -> Self {
        self.handlers.double_tap = Some(message);
        self
    }

    /// Has a drag of it move the window it is in, a double click make the
    /// window as large as it goes or back, and the pointer's secondary
    /// button show the window's menu, as a title bar does: on what the
    /// views in it take no presses of.
    #[must_use]
    pub fn moves_window(mut self) -> Self {
        self.handlers.moves_window = true;
        self
    }

    /// Has a press on it, let go of over it, have the compositor do
    /// `control` to the window it is in.
    #[must_use]
    pub fn on_press_window(mut self, control: WindowControl) -> Self {
        self.handlers.window = Some(control);
        self
    }

    /// Has the component told what it is pressed with by a click that
    /// closes the menu of another view of its surface too, as one of the
    /// buttons of a bar opening menus instead of only closing that menu.
    #[must_use]
    pub fn opens_menu(mut self) -> Self {
        self.handlers.opens_menu = true;
        self
    }

    /// Keeps the presses on it that nothing in it takes from what it is
    /// in, telling nothing of them: a card on a layer that closes when
    /// pressed beside it.
    #[must_use]
    pub fn holds_presses(mut self) -> Self {
        self.handlers.holds_presses = true;
        self
    }

    /// Has the component told what `pressed` makes of the point on its
    /// surface where each press on it lands, by any button or finger,
    /// beside what in it takes the press: a card that lets go of
    /// something once anything else on it is pressed.
    #[must_use]
    pub fn on_press_within(mut self, pressed: impl Fn(f32, f32) -> M + 'static) -> Self {
        self.handlers.press_within = Some(Rc::new(pressed));
        self
    }

    /// Has the component told what `pressed` makes of the point on its
    /// surface where the pointer's secondary button goes down on it: a
    /// menu opening there.
    #[must_use]
    pub fn on_secondary_press(mut self, pressed: impl Fn(f32, f32) -> M + 'static) -> Self {
        self.handlers.secondary = Some(Rc::new(pressed));
        self
    }

    /// Has the component told `message` as the pointer's middle button
    /// goes down on it.
    #[must_use]
    pub fn on_middle_press(mut self, message: M) -> Self {
        self.handlers.middle = Some(message);
        self
    }

    /// Has the component told what `turned` makes of the wheel turning
    /// over it, by whole notches rightward and down: a touchpad's scroll
    /// counts a notch each time it goes as far as one moves.
    #[must_use]
    pub fn on_wheel(mut self, turned: impl Fn(f32, f32) -> M + 'static) -> Self {
        self.handlers.wheel = Some(Rc::new(turned));
        self
    }

    /// Takes the pointer and fingers over it on a passive layer, which
    /// they go through elsewhere: a card over what is still used beside
    /// it.
    #[must_use]
    pub fn solid(mut self) -> Self {
        self.handlers.solid = true;
        self
    }

    /// Has the component told `message` when it is held still long
    /// enough; it is then not pressed as it is let go of.
    #[must_use]
    pub fn on_long_press(mut self, message: M) -> Self {
        self.handlers.long_press = Some(message);
        self
    }

    /// As [`View::on_long_press`], held long by a finger alone.
    #[must_use]
    pub fn on_finger_held(mut self, message: M) -> Self {
        self.handlers.long_press = Some(message);
        self.handlers.held_by_fingers = true;
        self
    }

    /// Has the component told what `dragged` makes of it being dragged,
    /// once a finger on it has moved far enough to drag it; it is then
    /// not pressed as it is let go of.
    #[must_use]
    pub fn on_drag(mut self, dragged: impl Fn(Drag) -> M + 'static) -> Self {
        self.handlers.drag = Some(Rc::new(dragged));
        self
    }

    /// As [`View::on_drag`], but dragged only by a finger moving more
    /// along `axis` than across it; one moving across it scrolls what it
    /// is in, as a card in a row thrown out upward leaves the row to
    /// scroll sideways.
    #[must_use]
    pub fn on_drag_along(mut self, axis: Axis, dragged: impl Fn(Drag) -> M + 'static) -> Self {
        self.handlers.drag = Some(Rc::new(dragged));
        self.handlers.drag_along = Some(axis);
        self
    }

    /// As [`View::on_drag`], but dragged only by a press begun on a view in
    /// it marked [`View::drag_handle`]; one begun anywhere else in it
    /// scrolls what it is in, as on a list whose rows are dragged into
    /// order by their handles.
    #[must_use]
    pub fn on_drag_by_handle(mut self, dragged: impl Fn(Drag) -> M + 'static) -> Self {
        self.handlers.drag = Some(Rc::new(dragged));
        self.handlers.dragged_by_handle = true;
        self
    }

    /// Where what it is in is dragged from, by [`View::on_drag_by_handle`].
    #[must_use]
    pub fn drag_handle(mut self) -> Self {
        self.handlers.drag_handle = true;
        self
    }

    /// Has a drag of it carry `text` off its surface to whatever takes it,
    /// under the view `icon` makes, held by its middle unless it says
    /// otherwise, and made anew as what is under it takes it or not. Its
    /// drag is told as it begins and once it ends, wherever it was let go,
    /// where it began: what is under it on the way is told by what it is
    /// carried over.
    #[must_use]
    pub fn carries(
        mut self,
        text: impl Into<String>,
        icon: impl Fn(&Lifting) -> View<M> + 'static,
    ) -> Self {
        self.handlers.carries = Some(Carries {
            carried: Dropped::Text(text.into()),
            icon: Rc::new(icon),
            thrown_away: false,
        });
        self
    }

    /// Has a drag of it carry the files of `uris` off its surface, as
    /// [`View::carries`] carries text, their URIs as text too.
    #[must_use]
    pub fn carries_files(
        mut self,
        uris: Vec<String>,
        icon: impl Fn(&Lifting) -> View<M> + 'static,
    ) -> Self {
        self.handlers.carries = Some(Carries {
            carried: Dropped::Files(uris),
            icon: Rc::new(icon),
            thrown_away: false,
        });
        self
    }

    /// Has what it carries be thrown away when nothing takes it: its icon
    /// fades out where dropped instead of returning to its origin.
    #[must_use]
    pub fn thrown_away(mut self) -> Self {
        if let Some(carries) = &mut self.handlers.carries {
            carries.thrown_away = true;
        }
        self
    }

    /// Has it held by `x` and `y` from its corner as a drag's icon, in
    /// place of its middle.
    #[must_use]
    pub fn held_by(mut self, x: f32, y: f32) -> Self {
        self.look.held = Some(Point { x, y });
        self
    }

    /// Has the component told what `carried` makes of text carried over
    /// it by a drag, from this program or another: it takes the text while
    /// that makes something of it, and is then told where it goes, whether
    /// it leaves, and what it was when it is let go of over it.
    #[must_use]
    pub fn on_carried(mut self, carried: impl Fn(Carry) -> Option<M> + 'static) -> Self {
        self.handlers.carried = Some(Rc::new(carried));
        self
    }

    /// Has the component told what `rested` makes of what a drag carries
    /// once it has rested over it for [`meridian_motion::SPRING_LOADING`],
    /// as a folder springs open under a file held over it; again only after
    /// the drag leaves it and comes back. It need not take what is carried.
    #[must_use]
    pub fn spring_loaded(mut self, rested: impl Fn(&Carried) -> Option<M> + 'static) -> Self {
        self.handlers.spring_loaded = Some(Rc::new(rested));
        self
    }

    /// Has the component told what `touched` makes of each finger landing
    /// on it, from where it lands to where it lifts, wherever it goes
    /// meanwhile. It reads them ahead of the views in it, which take none
    /// of them.
    #[must_use]
    pub fn on_touch(mut self, touched: impl Fn(Touch) -> Option<M> + 'static) -> Self {
        self.handlers.touch = Some(Rc::new(touched));
        self
    }

    /// Has the vibration motor felt as `feel` each time what
    /// [`View::on_press`] or [`View::on_tap`] says is told, as a switch
    /// flips.
    #[must_use]
    pub fn feels(mut self, feel: Feel) -> Self {
        self.handlers.feel = Some(feel);
        self
    }

    /// Has the vibration motor felt as `felt` makes of each finger
    /// [`View::on_touch`] reads, as a slider reaching an end is.
    #[must_use]
    pub fn feels_touch(mut self, felt: impl Fn(&Touch) -> Option<Feel> + 'static) -> Self {
        self.handlers.touch_feel = Some(Rc::new(felt));
        self
    }

    /// Has the component told what `pointed` makes of where on the
    /// surface the pointer is each time it moves over the view, and of none
    /// once it leaves it.
    #[must_use]
    pub fn on_pointer(mut self, pointed: impl Fn(Option<(f32, f32)>) -> M + 'static) -> Self {
        self.handlers.pointer = Some(Rc::new(pointed));
        self
    }

    /// Has the component told what `struck` makes of each key pressed or
    /// let go of while it, or a view in it, has the keyboard's focus; a
    /// key it makes nothing of goes on to the view it is in.
    #[must_use]
    pub fn on_key(mut self, struck: impl Fn(&Keystroke) -> Option<M> + 'static) -> Self {
        self.handlers.key = Some(Rc::new(struck));
        self
    }

    /// Has the component told what `edited` makes of a text field's text
    /// each time it is edited.
    #[must_use]
    pub fn on_input(mut self, edited: impl Fn(String) -> M + 'static) -> Self {
        self.handlers.input = Some(Rc::new(move |text: &str| edited(text.to_owned())));
        self
    }

    /// Has the component told what `edited` makes of a secret field's text
    /// each time it is edited, kept secret.
    #[must_use]
    pub fn on_secret_input(mut self, edited: impl Fn(Secret) -> M + 'static) -> Self {
        self.handlers.input = Some(Rc::new(move |text: &str| edited(Secret::from(text))));
        self
    }

    /// Has the component told `message` when Enter is pressed in a text
    /// field.
    #[must_use]
    pub fn on_submit(mut self, message: M) -> Self {
        self.handlers.submit = Some(message);
        self
    }

    /// Shows what a secret field holds as it is, in place of dots, while
    /// `revealed`: it is still never copied out or told to input methods.
    #[must_use]
    pub fn revealed(mut self, revealed: bool) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.revealed = revealed;
        }
        self
    }

    /// A text field asking for digits, which input methods are told, so
    /// that on-screen keys show a number pad.
    #[must_use]
    pub fn digits(mut self) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.digits = true;
        }
        self
    }

    /// What a text field shows, dimmed, while it is empty.
    #[must_use]
    pub fn placeholder(mut self, text: impl Into<String>) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.placeholder = text.into();
        }
        self
    }

    /// While not `sensitive`, neither it nor what is in it takes presses,
    /// touches, keys or the focus, and it is drawn half faded; the focus
    /// it had goes, and comes back to what asks for it once it is
    /// sensitive again.
    #[must_use]
    pub fn sensitive(mut self, sensitive: bool) -> Self {
        self.handlers.insensitive = !sensitive;
        self
    }

    /// Drawn as it is, but taking nothing, all input going to what is under
    /// it: a picture of a view being dragged.
    #[must_use]
    pub fn inert(mut self) -> Self {
        self.handlers.inert = true;
        self
    }

    /// What is in it takes presses where it is drawn past this view's own
    /// room, as it is drawn there: views moved on to further pages, in the
    /// first of a set of pages.
    #[must_use]
    pub fn spills(mut self) -> Self {
        self.handlers.spills = true;
        self
    }

    /// Whether it takes the keyboard's focus, Tab moving it there; views
    /// pressed and text fields do unless said otherwise.
    #[must_use]
    pub fn focusable(mut self, focusable: bool) -> Self {
        self.handlers.focusable = Some(focusable);
        self
    }

    /// Has it take the keyboard's focus whenever nothing on its surface
    /// has it, as it shows and after what had it goes.
    #[must_use]
    pub fn autofocus(mut self) -> Self {
        self.handlers.autofocus = true;
        self
    }

    /// Keeps the keyboard's focus in it while it shows, as a dialog over
    /// its window does: Tab goes round what is in it alone, and the focus
    /// goes back where it was once it is gone.
    #[must_use]
    pub fn modal(mut self) -> Self {
        self.handlers.modal = true;
        self
    }

    fn access(&mut self) -> &mut Access<M> {
        self.handlers.access.get_or_insert_with(Box::default)
    }

    /// Says what it is to assistive technologies, where its kind and what
    /// it takes do not.
    #[must_use]
    pub fn role(mut self, role: Role) -> Self {
        self.access().role = Some(role);
        self
    }

    /// Names it to assistive technologies, in place of its tooltip or of
    /// the text in it.
    #[must_use]
    pub fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.access().name = Some(name.into());
        self
    }

    /// Tells assistive technologies more of it than its name.
    #[must_use]
    pub fn accessible_description(mut self, description: impl Into<String>) -> Self {
        let description = description.into();
        if !description.is_empty() {
            self.access().description = Some(description);
        }
        self
    }

    /// Leaves it, and what is in it, out of what assistive technologies
    /// are told, as what only dims what is under it.
    #[must_use]
    pub fn hidden_from_access(mut self) -> Self {
        self.access().hidden = true;
        self
    }

    /// Tells assistive technologies what it shows chosen, as a combo row
    /// does.
    #[must_use]
    pub fn accessible_value(mut self, shows: impl Into<String>) -> Self {
        self.access().shows = Some(shows.into());
        self
    }

    /// Tells assistive technologies it is on or off, as a switch or a
    /// check box is.
    #[must_use]
    pub fn toggled(mut self, on: bool) -> Self {
        self.access().toggled = Some(on);
        self
    }

    /// Tells assistive technologies whether what it opens is open.
    #[must_use]
    pub fn expanded(mut self, expanded: bool) -> Self {
        self.access().expanded = Some(expanded);
        self
    }

    /// Tells assistive technologies whether it is the one chosen.
    #[must_use]
    pub fn selected(mut self, selected: bool) -> Self {
        self.access().selected = Some(selected);
        self
    }

    /// Shows the number `now` between `lower` and `upper`, which assistive
    /// technologies are told and cannot set, as a progress bar's.
    #[must_use]
    pub fn measured(mut self, now: f64, (lower, upper): (f64, f64)) -> Self {
        self.access().measured = Some((now, lower, upper));
        self
    }

    /// Shows the number `now` between `lower` and `upper`, set in steps of
    /// `step`: assistive technologies set it, and Left, Right, Up, Down,
    /// Page Up, Page Down, Home and End move it while it has the focus,
    /// each telling what `set` makes of the number it goes to.
    #[must_use]
    pub fn adjustable(
        mut self,
        now: f64,
        (lower, upper): (f64, f64),
        step: f64,
        set: impl Fn(f64) -> M + 'static,
    ) -> Self {
        self.access().value = Some(Value {
            now,
            lower,
            upper,
            step,
            set: Rc::new(set),
        });
        self
    }

    /// Has it take the keyboard's focus from whatever has it as it comes
    /// onto a surface already shown or opens on a popover, and each time
    /// `generation` is another than it was last described with; described
    /// with its surface, it only says which it is.
    #[must_use]
    pub fn take_focus(mut self, generation: impl Hash) -> Self {
        self.handlers.take_focus = Some(Key::of(generation));
        self
    }

    /// Moves the scroll view that the view keyed `key` in it is in to show
    /// that view from its start, as it comes and each time `generation`
    /// is another than it was last described with.
    #[must_use]
    pub fn reveals(mut self, key: impl Hash, generation: impl Hash) -> Self {
        self.handlers.reveals = Some((Key::of(key), Key::of(generation)));
        self
    }

    /// Has the component told what `focused` makes of the keyboard's
    /// focus coming to it or a view in it, with true, and of it leaving,
    /// with false. The focus is in it only while its surface has the
    /// keyboard.
    #[must_use]
    pub fn on_focus(mut self, focused: impl Fn(bool) -> M + 'static) -> Self {
        self.handlers.focus = Some(Rc::new(focused));
        self
    }

    /// Has the component told what `scrolled` makes of how far a scroll
    /// view's content is moved back, as it shows and each time that
    /// changes; for one gliding, where it glides to.
    #[must_use]
    pub fn on_scrolled(mut self, scrolled: impl Fn(f32) -> M + 'static) -> Self {
        self.handlers.scrolled = Some(Rc::new(scrolled));
        self
    }

    /// Has the component told what `sized` makes of how wide and tall it
    /// is laid out, as it shows and each time that changes.
    #[must_use]
    pub fn on_sized(mut self, sized: impl Fn(f32, f32) -> M + 'static) -> Self {
        self.handlers.sized = Some(Rc::new(sized));
        self
    }

    /// Has the component told what `placed` makes of where it is laid out
    /// on its surface, as it shows and each time that changes: where what
    /// opened something is, for it to come out of there. Where it is laid
    /// out, not where it is drawn moved or scaled.
    #[must_use]
    pub fn on_placed(mut self, placed: impl Fn(Placed) -> M + 'static) -> Self {
        self.handlers.placed = Some(Rc::new(placed));
        self
    }

    /// Has the component told what `left_out` makes of which of its
    /// children, by their place among them, give way for want of room, as
    /// it shows and each time that changes.
    #[must_use]
    pub fn on_left_out(mut self, left_out: impl Fn(Vec<usize>) -> M + 'static) -> Self {
        self.handlers.left_out = Some(Rc::new(left_out));
        self
    }

    #[must_use]
    pub fn radius(mut self, radius: f32) -> Self {
        self.look.radii = [radius; 4];
        self
    }

    /// Its corners rounded each by its own radius: top left, top right,
    /// bottom right, bottom left.
    #[must_use]
    pub fn radii(mut self, radii: [f32; 4]) -> Self {
        self.look.radii = radii;
        self
    }

    /// Drawn inside its edge, over its fill.
    #[must_use]
    pub fn border(self, width: f32, paint: impl Into<Paint>) -> Self {
        let paint = paint.into();
        self.looks(move |look| look.border = Some((width, paint)))
    }

    #[must_use]
    pub fn opacity(mut self, opacity: f32) -> Self {
        self.look.opacity = opacity;
        self
    }

    /// Glass under its fill.
    #[must_use]
    pub fn glass(self, glass: Glass) -> Self {
        self.looks(move |look| look.glass = Some(glass))
    }

    /// A shadow of its rounded rectangle, under all it draws.
    #[must_use]
    pub fn box_shadow(self, shadow: BoxShadow) -> Self {
        self.looks(move |look| look.box_shadow = Some(shadow))
    }

    /// A shadow of the shape of all it draws, under it.
    #[must_use]
    pub fn drop_shadow(mut self, shadow: DropShadow) -> Self {
        self.look.drop_shadows.push(shadow);
        self
    }

    /// Its place, size, opacity and colors glide to what they change to
    /// on `spring`, which it fades out on when it is taken away. It
    /// appears at once.
    #[must_use]
    pub fn animate(mut self, spring: Spring) -> Self {
        self.look.spring = Some(spring);
        self
    }

    /// Has its fill go over to another color it is given on `spring`, as
    /// a tint does, while its size and place follow at once.
    #[must_use]
    pub fn recolors(mut self, spring: Spring) -> Self {
        self.look.recolor = Some(spring);
        self
    }

    /// A stack's view fading in on `spring` as the one it replaces fades
    /// out, whether that is hidden or taken off it.
    #[must_use]
    pub fn crossfade(mut self, spring: Spring) -> Self {
        if let Kind::Stack(stack) = &mut self.kind {
            stack.crossfade = Some(spring);
        }
        self
    }

    /// Cuts what is in it to its rounded rectangle.
    #[must_use]
    pub fn clip(mut self) -> Self {
        self.look.clip = true;
        self
    }

    /// Draws it `x` across and `y` down from where it is laid out, taking
    /// the room it took there.
    #[must_use]
    pub fn offset(mut self, x: f32, y: f32) -> Self {
        self.look.offset = Point { x, y };
        self
    }

    /// Draws its corner `x` across and `y` down from the corner of what it
    /// is in, wherever it is laid out there, taking the room it took
    /// there: a view dragged about among others moving out of its way.
    #[must_use]
    pub fn drawn_at(mut self, x: f32, y: f32) -> Self {
        self.look.drawn_at = Some(Point { x, y });
        self
    }

    /// Draws it `scale` times as large as it is laid out, about its center.
    #[must_use]
    pub fn scale(mut self, scale: f32) -> Self {
        self.look.scale = scale;
        self
    }

    /// Shakes it as what is refused shakes each time `refusals` changes:
    /// how often what it holds was refused. It shakes no more than it
    /// moves when less motion is asked for.
    #[must_use]
    pub fn refused(mut self, refusals: u32) -> Self {
        self.look.refusals = refusals;
        self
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
    pub fn leaping(self, height: f32, period: f32, leaps: u32) -> Self {
        self.leaping_toward((0.0, -height), period, leaps)
    }

    /// Has it leap as [`View::leaping`] does, but `by` across and down at
    /// the top of each leap: away from the side of the display a dock
    /// along it is on.
    #[must_use]
    pub fn leaping_toward(mut self, by: (f32, f32), period: f32, leaps: u32) -> Self {
        self.look.leap = Some(Leap { by, period, leaps });
        self
    }

    /// Has it go from how it is described to how `to` poses it as `by`
    /// comes in from 0 to 1, drawn by the compositor as `by` moves: the
    /// header that grows as the Control Center comes down, the small clock
    /// it takes the place of. It is posed by moving its group, as a leap is.
    #[must_use]
    pub fn driven(self, by: Driver, to: Pose) -> Self {
        self.driven_until(by, 1.0, to)
    }

    /// The same, all the way posed once `by` is at `until` and staying so
    /// on to 1: what changes as soon as a sheet coming down is under it.
    #[must_use]
    pub fn driven_until(mut self, by: Driver, until: f32, to: Pose) -> Self {
        self.look.driven = Some((by, until.clamp(f32::MIN_POSITIVE, 1.0), to));
        self
    }

    /// Has its fill grow and shrink about its middle, up to `swing` taller
    /// and as much shorter as the sum of `sines` says, for as long as it
    /// is described so, drawn by the compositor; one no longer waving
    /// glides back on a spring.
    #[must_use]
    pub fn waving(mut self, swing: f32, sines: [Sine; 3]) -> Self {
        self.look.wave = Some(Wave { swing, sines });
        self
    }

    /// Has it fade down and back up again and again while `pulsing`, drawn
    /// by the compositor, as what stands for something on its way does;
    /// it rests when less motion is asked for.
    #[must_use]
    pub fn pulses(mut self, pulsing: bool) -> Self {
        self.look.pulse = pulsing;
        self
    }

    /// Has it come from `x` and `y` away from where it is drawn each time
    /// `arrival` is another, there at once and gliding to its place on its
    /// spring: what is let go of somewhere going into its place from there.
    /// It comes at the scale [`View::arrives_scaled`] gives it too.
    #[must_use]
    pub fn arrives_from(mut self, x: f32, y: f32, arrival: impl Hash) -> Self {
        let scale = self.look.arrival.map_or(1.0, |(_, scale, _)| scale);
        self.look.arrival = Some((Point { x, y }, scale, Key::of(arrival)));
        self
    }

    /// Has it come from `scale` times its size about its middle each time
    /// `arrival` is another, there at once and shrinking or growing to its
    /// size on its spring; from where [`View::arrives_from`] says too, as
    /// a page grows out of what opened it.
    #[must_use]
    pub fn arrives_scaled(mut self, scale: f32, arrival: impl Hash) -> Self {
        let from = self
            .look
            .arrival
            .map_or_else(Point::default, |(from, _, _)| from);
        self.look.arrival = Some((from, scale, Key::of(arrival)));
        self
    }

    /// Blurs, darkens or grays what is in it, as one picture.
    #[must_use]
    pub fn filter(mut self, filter: Filter) -> Self {
        self.look.filter = Some(filter);
        self
    }

    /// Draws it a little smaller while it is pressed, shrinking and
    /// growing back on [`Spring::QUICK`], as a control with room around it
    /// does: a tile or a round button.
    #[must_use]
    pub fn sinks(mut self) -> Self {
        self.look.sinks = true;
        self
    }

    /// Has it come into a view already drawn with its clip opening down
    /// from nothing as it fades in, and go with its clip folding back up as
    /// it fades out, on its spring, while what is after it glides into or
    /// out of its room: a row coming into a list or going from it. Rows of
    /// a column coming or going together each open or fold along the edge
    /// of the one above. It is to clip and animate; on a surface drawn for
    /// the first time it is there at once.
    #[must_use]
    pub fn folds(mut self) -> Self {
        self.look.folds = true;
        self
    }

    /// Passes what is in it through `filter` while it is pressed, as an
    /// icon darkens under the finger.
    #[must_use]
    pub fn pressed_filter(mut self, filter: Filter) -> Self {
        self.look.pressed_filter = Some(filter);
        self
    }

    /// A label's font, as the session's settings describe fonts.
    #[must_use]
    pub fn font(mut self, font: impl Into<String>) -> Self {
        match &mut self.kind {
            Kind::Label(label) => label.font = font.into(),
            Kind::Entry(entry) => entry.font = font.into(),
            _ => {}
        }
        self
    }

    /// A label's links: the bytes of its text in `ranges` drawn as links,
    /// a press on one telling what `pressed` makes of its place among them,
    /// in place of what a press on the view under the label tells.
    #[must_use]
    pub fn links(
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

    /// A label's color, or a symbolic icon's, in place of the foreground
    /// it is in.
    #[must_use]
    pub fn color(mut self, paint: impl Into<Paint>) -> Self {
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
    pub fn ellipsize(mut self) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.ellipsize = true;
        }
        self
    }

    /// A label cut short as [`View::ellipsize`] cuts it, but in its middle,
    /// as a file's name keeps its extension.
    #[must_use]
    pub fn ellipsize_in_middle(mut self) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.ellipsize = true;
            label.in_middle = true;
        }
        self
    }

    /// A label wrapped to the width it is given, between words, and inside
    /// a word wider than that, taking as many lines as it needs.
    #[must_use]
    pub fn wrap(mut self) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.wrap = true;
        }
        self
    }

    /// A label wrapped as [`View::wrap`] wraps it, each line centered along
    /// the widest; a text field's text in the middle of its place while it
    /// fits there.
    #[must_use]
    pub fn centred(mut self) -> Self {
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

    /// A label as large as `largest` pixels, or smaller by as much as its
    /// line is wider than it is high: a word or two fill a square so.
    #[must_use]
    pub fn fitting(mut self, largest: f32) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.fitting = Some(largest);
        }
        self
    }

    /// A label taking no more than `width` when it is given what it asks
    /// for, cut short or wrapped there as it is to be, else as wide as it
    /// cannot be narrower than.
    #[must_use]
    pub fn at_most(mut self, width: f32) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.widest = Some(width);
        }
        self
    }

    /// A wrapped label broken only between words, a word wider than its
    /// line cut short there with an ellipsis, as a title is.
    #[must_use]
    pub fn whole_words(mut self) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.wrap = true;
            label.whole_words = true;
        }
        self
    }

    /// A label wrapped in at most `most` lines, the last cut short with an
    /// ellipsis when text is left over.
    #[must_use]
    pub fn lines(mut self, most: usize) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.wrap = true;
            label.lines = Some(most.max(1));
        }
        self
    }
}

impl<M> crate::meridian::Pulls for View<M> {
    fn shut_by(mut self, swipe: Swipe) -> Self {
        self.handlers.shut_by = Some(swipe);
        self
    }

    fn opens_by(mut self, swipe: Swipe, pulled: Pulled) -> Self {
        self.handlers.opens.push((swipe, pulled));
        self
    }
}
