//! What a component shows, described anew from its state each time it
//! changes: boxes of other views, labels, and how each is laid out and
//! painted.

mod build;
mod events;
mod map;
mod widget;

pub(crate) use build::{
    NARROW, WIDE, form, form_row, owned_stack, owned_tabs_stack, view as view_of,
};
pub use build::{
    carousel, centered_row, column, columns, desktop_icon, empty, entry, first_fitting,
    fitted_image, fitted_picture, fitted_picture_bytes, frame_sink, frame_sink_contain,
    frame_sink_exact, frame_sink_with, grid, icon, image, image_part, label, lazy_grid, lazy_list,
    marquee, memo, overlay, password_entry, path, picture, picture_bytes, pixel_path, responsive,
    row, scroll, spinner, stack, themed_icon, thumbnail, with_style, wrap_box,
};
pub(crate) use events::Carry;
pub use events::{
    Band, Drag, DragData, DragPhase, DragPreview, DropAction, DropData, DropEvent, DropPhase,
    Fellow, Finger, ImeEvent, ImeHandle, Keystroke, Modifiers, Phase, Pinch, PointerButton,
    PointerEvent, ScrollDelta, ScrollSource, TextPurpose, Touch,
};

pub(crate) use widget::with_alternate;
pub use widget::{
    __extend_views, __into_view, __views_vec, IntoView, Widget, WidgetAccess, WidgetInput,
    WidgetLayout, WidgetLook, WidgetMaterial, WidgetMotion,
};

use std::{
    any::Any,
    fmt,
    hash::{BuildHasher, Hash},
    ops::Range,
    panic::Location,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use meridian_canvas::{Color, Contrast, DropShadow, Filter, Point, Sine};
use meridian_motion::Spring;
use meridian_style::Style;
use meridian_text::Font;
pub use xkbcommon::xkb::Keysym;

pub use crate::entry::Secret;
use crate::{
    access::Access,
    haptics::Haptic,
    image::{FrameSink, Image},
};

/// Names a view among its siblings, so that it keeps what it is shown
/// with while they come and go around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key(u64);

impl Key {
    /// Hashes `value` with deterministic fixed keys into a stable [`Key`].
    pub fn of(value: impl Hash) -> Self {
        // A hasher with fixed keys: the same value names the same view
        // each time it is described.
        Self(std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default().hash_one(value))
    }
}

/// What a press asks of the window a view is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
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
#[non_exhaustive]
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
    /// Across, to widen or narrow a column.
    ColumnResize,
    /// Down, to heighten or shorten a row.
    RowResize,
    /// All-direction scroll cursor.
    AllScroll,
    /// None: the pointer hidden while it rests over what is watched.
    Hidden,
}

#[derive(Default)]
struct CursorHandleInner {
    cursor: std::cell::Cell<Cursor>,
    on_change: std::cell::RefCell<Option<Rc<dyn Fn()>>>,
}

/// Handle to update a hovered widget's pointer cursor without rebuilding views.
#[derive(Clone, Default)]
pub struct CursorHandle(Rc<CursorHandleInner>);

impl fmt::Debug for CursorHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CursorHandle")
            .field("cursor", &self.get())
            .finish()
    }
}

impl CursorHandle {
    /// Creates a dynamic cursor handle initialized to `cursor`.
    pub fn new(cursor: Cursor) -> Self {
        Self(Rc::new(CursorHandleInner {
            cursor: std::cell::Cell::new(cursor),
            on_change: std::cell::RefCell::new(None),
        }))
    }

    /// Returns the currently active [`Cursor`] shape.
    pub fn get(&self) -> Cursor {
        self.0.cursor.get()
    }

    /// Updates the active [`Cursor`] shape and notifies the compositor when changed.
    pub fn set(&self, cursor: Cursor) {
        if self.0.cursor.replace(cursor) != cursor
            && let Some(notify) = self.0.on_change.borrow().clone()
        {
            notify();
        }
    }

    pub(crate) fn bind(&self, notify: Rc<dyn Fn()>) {
        *self.0.on_change.borrow_mut() = Some(notify);
    }
}

/// Across or down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Axis {
    Across,
    Down,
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
///
/// Pass a bare number to `margin(12)` or `padding(12)` for uniform sides, or
/// build asymmetric insets with [`Insets::xy`] and side setters:
///
/// ```
/// use meridian_toolkit::prelude::*;
///
/// let padded: View<()> = label("Hello").margin(12).into();
/// let wide = Insets::xy(16, 8);
/// let top_only = Insets::default().top(12);
/// assert_eq!((wide.left, top_only.top), (16.0, 12.0));
/// drop(padded);
/// ```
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

    /// `x` on the left and right, `y` above and below.
    pub fn xy(x: impl Into<Length>, y: impl Into<Length>) -> Self {
        let (x, y) = (x.into().0, y.into().0);
        Self {
            top: y,
            right: x,
            bottom: y,
            left: x,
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
    pub(crate) shrink_limit: Option<f32>,
    pub(crate) most: [Option<f32>; 2],
    pub(crate) fixed_width: bool,
    pub(crate) cut: Option<f32>,
    pub(crate) share: Option<f32>,
    /// The most it takes across, its margins aside, and the width from
    /// which it eases toward that, centered in what it is given unless
    /// aligned to its start.
    pub(crate) clamp: Option<(f32, f32)>,
    pub(crate) cell: Cell,
    /// It keeps a corner at a point of the room it is given, in place of
    /// being aligned in it.
    pub(crate) corner: Option<Corner>,
    pub(crate) gives_way: Option<u32>,
    pub(crate) for_left_out: bool,
    pub(crate) collapses: bool,
    pub(crate) leaves_out: bool,
    pub(crate) is_switcher: bool,
    pub(crate) aspect_fit: Option<(f32, f32)>,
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
#[non_exhaustive]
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
#[non_exhaustive]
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
    pub(crate) drop_fill: Option<Fill>,
    pub(crate) hovered_foreground: Option<Paint>,
    pub(crate) focused: Option<Fill>,
    pub(crate) focus_within: bool,
    pub(crate) ringless: bool,
    pub(crate) touched_only: bool,
    pub(crate) hover_scope: bool,
    pub(crate) reveal_on_hover: bool,
    pub(crate) radii: [f32; 4],
    pub(crate) corner_scale: Option<CornerScaling>,
    pub(crate) border: Option<(f32, Paint)>,
    pub(crate) drop_border: Option<(f32, Paint)>,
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
    pub(crate) offset_velocity: Option<Point>,
    pub(crate) drawn_at: Option<Point>,
    pub(crate) scale: f32,
    pub(crate) turn: f32,
    pub(crate) owned_turn: Option<(bool, f32)>,
    pub(crate) held_scale: Option<f32>,
    pub(crate) spring: Option<Spring>,
    pub(crate) held_instant: bool,
    pub(crate) transition: Option<(Spring, Key)>,
    pub(crate) recolor: Option<Spring>,
    pub(crate) refusals: u32,
    pub(crate) leap: Option<Leap>,
    pub(crate) wave: Option<Wave>,
    pub(crate) pulse: bool,
    pub(crate) pulse_phase: Option<f32>,
    pub(crate) attention: u32,
    pub(crate) arrival: Option<(Point, f32, Key)>,
    pub(crate) folds: bool,
    pub(crate) fade: Option<FadeTransition>,
    pub(crate) fade_on_load: Option<Spring>,
    pub(crate) held: Option<Point>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FadeTransition {
    pub(crate) spring: Spring,
    pub(crate) scale: Option<f32>,
    pub(crate) offset: Point,
    pub(crate) children_only: bool,
}

impl Look {
    const DEFAULT: Self = Self {
        foreground: None,
        fill: None,
        hovered: None,
        hovered_foreground: None,
        pressed: None,
        drop_fill: None,
        focused: None,
        focus_within: false,
        ringless: false,
        touched_only: false,
        hover_scope: false,
        reveal_on_hover: false,
        radii: [0.0; 4],
        corner_scale: None,
        border: None,
        drop_border: None,
        opacity: 1.0,
        glass: None,
        box_shadow: None,
        drop_shadows: Vec::new(),
        clip: false,
        filter: None,
        pressed_filter: None,
        sinks: false,
        sticky: false,
        offset: Point { x: 0.0, y: 0.0 },
        offset_velocity: None,
        drawn_at: None,
        scale: 1.0,
        turn: 0.0,
        owned_turn: None,
        held_scale: None,
        spring: None,
        held_instant: false,
        transition: None,
        recolor: None,
        refusals: 0,
        leap: None,
        wave: None,
        pulse: false,
        pulse_phase: None,
        attention: 0,
        folds: false,
        fade: None,
        fade_on_load: None,
        arrival: None,
        held: None,
    };
}

impl Default for Look {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct LookBox(Option<Box<Look>>);

impl LookBox {
    pub(crate) fn get_mut(&mut self) -> Option<&mut Look> {
        self.0.as_deref_mut()
    }

    pub(crate) fn get_or_insert(&mut self) -> &mut Look {
        self.0.get_or_insert_with(Box::default)
    }

    pub(crate) fn into_look(self) -> Look {
        self.0.map_or_else(Look::default, |look| *look)
    }
}

impl std::ops::Deref for LookBox {
    type Target = Look;

    fn deref(&self) -> &Look {
        static DEFAULT: Look = Look::DEFAULT;
        self.0.as_deref().unwrap_or(&DEFAULT)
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

/// Inline style override for a byte range of a [`crate::Label`].
#[derive(Debug, Clone, PartialEq)]
#[must_use]
#[non_exhaustive]
pub struct TextSpan {
    pub range: Range<usize>,
    pub color: Option<Paint>,
    pub weight: Option<meridian_text::Weight>,
    pub italic: bool,
    pub underline: bool,
    pub monospace: bool,
}

impl TextSpan {
    /// Creates an unstyled span covering UTF-8 byte `range`.
    pub const fn new(range: Range<usize>) -> Self {
        Self {
            range,
            color: None,
            weight: None,
            italic: false,
            underline: false,
            monospace: false,
        }
    }

    /// Sets the text color for this span.
    pub fn color(mut self, paint: impl Into<Paint>) -> Self {
        self.color = Some(paint.into());
        self
    }

    /// Sets the font weight for this span.
    pub const fn weight(mut self, weight: meridian_text::Weight) -> Self {
        self.weight = Some(weight);
        self
    }

    /// Sets [`meridian_text::Weight::BOLD`] on this span.
    pub const fn bold(self) -> Self {
        self.weight(meridian_text::Weight::BOLD)
    }

    /// Renders this span in italics.
    pub const fn italic(mut self) -> Self {
        self.italic = true;
        self
    }

    /// Draws an underline under this span.
    pub const fn underline(mut self) -> Self {
        self.underline = true;
        self
    }

    /// Renders this span in the monospace font family.
    pub const fn monospace(mut self) -> Self {
        self.monospace = true;
        self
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
    pub(crate) spans: Vec<TextSpan>,
    pub(crate) selectable: bool,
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
    pub(crate) fits: bool,
    pub(crate) owned: bool,
    pub(crate) size_to_active: bool,
    pub(crate) crossfade: Option<Spring>,
    pub(crate) slide: Option<(Spring, Axis)>,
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
    pub(crate) kept_width: bool,
    pub(crate) scroll_to: Option<(Key, ScrollTo)>,
    pub(crate) count: usize,
    pub(crate) cell: [f32; 2],
    pub(crate) spacing: [f32; 2],
    pub(crate) build: Rc<dyn Fn(usize) -> View<M>>,
    pub(crate) raised: Option<usize>,
}

pub(crate) struct LazyList<M> {
    pub(crate) count: usize,
    pub(crate) estimated: f32,
    pub(crate) spacing: f32,
    pub(crate) scroll_to: Option<(Key, ScrollTo)>,
    pub(crate) build: Rc<dyn Fn(usize) -> View<M>>,
}

pub(crate) struct Wrap<M> {
    pub(crate) spacing: [f32; 2],
    pub(crate) item_width: Option<(f32, f32)>,
    pub(crate) children: Vec<View<M>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum FormPart {
    Form { most: f32 },
    Row,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ScrollOffsetTarget {
    pub(crate) generation: Key,
    pub(crate) offset: f32,
    pub(crate) animate: bool,
}

pub(crate) struct Scroll<M> {
    pub(crate) axis: Axis,
    pub(crate) content: Box<View<M>>,
    pub(crate) pinned: Option<Box<View<M>>>,
    pub(crate) grows: Option<f32>,
    pub(crate) paged: Option<usize>,
    pub(crate) bar_ends: BarEnds,
    pub(crate) covered: f32,
    pub(crate) covered_bottom: f32,
    pub(crate) scroll_to: Option<ScrollOffsetTarget>,
    pub(crate) preserve_anchor: bool,
    pub(crate) hide_scrollbar: bool,
    pub(crate) cross_bleed: (f32, f32),
}

pub(crate) enum Kind<M> {
    Boxed(Boxed<M>),
    Form(FormPart, Vec<View<M>>),
    Overlay(Vec<View<M>>),
    Centred(Vec<View<M>>),
    Grid(Box<Grid<M>>),
    Columns(Box<Columns<M>>),
    Wrap(Box<Wrap<M>>),
    Stack(Box<Stack<M>>),
    Scroll(Box<Scroll<M>>),
    LazyGrid(Box<LazyGrid<M>>),
    LazyList(Box<LazyList<M>>),
    Label(Box<Label>),
    Icon(Box<Icon>),
    Picture(Pictured),
    Spinner,
    Path(Box<Path>),
    Levels(Box<crate::levels::LevelsSpec>),
    Marquee(Box<View<M>>, f32),
    Entry(Box<Entry>),
    Empty,
    Kept(Box<dyn Making<M>>),
    Styled(MadeInStyle<M>),
}

impl<M> Kind<M> {
    pub(crate) fn children_mut(&mut self) -> Option<&mut [View<M>]> {
        match self {
            Self::Boxed(Boxed { children, .. })
            | Self::Overlay(children)
            | Self::Centred(children)
            | Self::Form(_, children) => Some(children),
            Self::Grid(grid) => Some(&mut grid.children),
            Self::Columns(columns) => Some(&mut columns.children),
            Self::Wrap(wrap) => Some(&mut wrap.children),
            Self::Stack(stack) => Some(&mut stack.children),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) enum CornerClearance {
    #[default]
    None,
    Scaled(f32),
    Panel,
    Menu,
}

impl CornerClearance {
    fn in_style(self, style: &Style) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Scaled(base) => (base * style.corner_scale).max(0.0),
            Self::Panel => crate::app_window::panel_radius(style),
            Self::Menu => crate::menu::item_radius(style),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct BarEnds {
    pub(crate) start: f32,
    pub(crate) end: f32,
    pub(crate) start_corner: CornerClearance,
    pub(crate) end_corner: CornerClearance,
}

impl BarEnds {
    pub(crate) const fn fixed(start: f32, end: f32) -> Self {
        Self {
            start,
            end,
            start_corner: CornerClearance::None,
            end_corner: CornerClearance::None,
        }
    }

    pub(crate) const fn corners(start: CornerClearance, end: CornerClearance) -> Self {
        Self {
            start: 0.0,
            end: 0.0,
            start_corner: start,
            end_corner: end,
        }
    }

    pub(crate) fn resolve(&mut self, style: &Style) {
        self.start = self.start.max(self.start_corner.in_style(style));
        self.end = self.end.max(self.end_corner.in_style(style));
        self.start_corner = CornerClearance::None;
        self.end_corner = CornerClearance::None;
    }

    pub(crate) fn effective(mut self) -> (f32, f32) {
        if self.start_corner != CornerClearance::None || self.end_corner != CornerClearance::None {
            let style = Style::new(meridian_style::Choices::default());
            self.resolve(&style);
        }
        (self.start, self.end)
    }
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

struct KeptInStyle {
    inner: Box<dyn Any>,
    style: Style,
}

impl<M: 'static> Making<M> for InStyle<M> {
    fn same(&self, kept: &dyn Any) -> bool {
        kept.downcast_ref::<KeptInStyle>()
            .is_some_and(|kept| kept.style == self.style && self.making.same(&*kept.inner))
    }

    fn make(self: Box<Self>) -> (View<M>, Box<dyn Any>) {
        let (mut made, inner) = self.making.make();
        made.in_style(&self.style);
        (
            made,
            Box::new(KeptInStyle {
                inner,
                style: self.style,
            }),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum CornerScaling {
    Scaled {
        scale: f32,
        simple: bool,
    },
    /// Radii are already scaled concentrically against a parent or child, so
    /// they never snap into the semantic-circle path.
    Concentric {
        simple: bool,
    },
    /// Radii are already resolved in logical pixels and must not be scaled
    /// again by the session corner scale.
    Exact,
}

impl Look {
    fn in_style(&mut self, style: &Style) {
        self.foreground = self.foreground.map(|paint| paint.in_style(style));
        self.hovered_foreground = self.hovered_foreground.map(|paint| paint.in_style(style));
        for fill in [
            &mut self.fill,
            &mut self.hovered,
            &mut self.pressed,
            &mut self.drop_fill,
            &mut self.focused,
        ] {
            *fill = fill.map(|fill| fill.in_style(style));
        }
        self.border = self
            .border
            .map(|(width, paint)| (width, paint.in_style(style)));
        self.drop_border = self
            .drop_border
            .map(|(width, paint)| (width, paint.in_style(style)));
        self.corner_scale.get_or_insert(CornerScaling::Scaled {
            scale: style.corner_scale,
            simple: style.simple_corners,
        });
    }
}

impl Look {
    pub(crate) fn drawn_radii(&self, width: f32, height: f32) -> [f32; 4] {
        let Some(scaling) = self.corner_scale else {
            return self.radii;
        };
        let half = width.min(height) / 2.0;
        let cap = |radius: f32, simple: bool| {
            if half <= 0.0 {
                radius
            } else if simple {
                radius.min(half)
            } else {
                radius.min(half / meridian_style::CONTINUOUS)
            }
        };
        match scaling {
            CornerScaling::Exact => self.radii,
            CornerScaling::Concentric { simple } => self.radii.map(|radius| cap(radius, simple)),
            CornerScaling::Scaled { scale, simple } => {
                let circle = (width - height).abs() < 0.5;
                self.radii.map(|radius| {
                    if half > 0.0 && radius >= half - 0.01 {
                        if circle {
                            radius
                        } else {
                            half * scale.min(1.0)
                        }
                    } else {
                        cap(radius * scale, simple)
                    }
                })
            }
        }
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
            styling(&mut self.layout, self.look.get_or_insert(), style);
        }
        if let Some(look) = self.look.get_mut() {
            look.in_style(style);
        }
        if let Some(alternate) = &mut self.alternate {
            for styling in std::mem::take(&mut alternate.styling) {
                styling(&mut alternate.layout, &mut alternate.look, style);
            }
            alternate.look.in_style(style);
        }
        self.in_style_kind(style);
        self.in_style_handlers(style);
    }

    fn in_style_kind(&mut self, style: &Style) {
        let style = *style;
        if let Some(children) = self.kind.children_mut() {
            for child in children {
                child.in_style(&style);
            }
            return;
        }
        let paint = |paint: &mut Option<Paint>| *paint = paint.map(|paint| paint.in_style(&style));
        match &mut self.kind {
            Kind::Scroll(scroll) => {
                scroll.bar_ends.resolve(&style);
                scroll.content.in_style(&style);
                if let Some(pinned) = &mut scroll.pinned {
                    pinned.in_style(&style);
                }
            }
            Kind::Marquee(content, _) => content.in_style(&style),
            Kind::LazyGrid(grid) => {
                let build = Rc::clone(&grid.build);
                grid.build = Rc::new(move |at| {
                    let mut cell = build(at);
                    cell.in_style(&style);
                    cell
                });
            }
            Kind::LazyList(list) => {
                let build = Rc::clone(&list.build);
                list.build = Rc::new(move |at| {
                    let mut row = build(at);
                    row.in_style(&style);
                    row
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
            Kind::Label(label) => {
                paint(&mut label.color);
                for span in &mut label.spans {
                    paint(&mut span.color);
                }
            }
            Kind::Icon(icon) => paint(&mut icon.color),
            Kind::Entry(entry) => {
                paint(&mut entry.color);
                for span in &mut entry.spans {
                    paint(&mut span.color);
                }
            }
            Kind::Path(path) => {
                path.trace = match path.trace {
                    Trace::Fill(fill) => Trace::Fill(fill.in_style(&style)),
                    Trace::Line(width, line) => Trace::Line(width, line.in_style(&style)),
                };
            }
            Kind::Levels(spec) => spec.in_style(&style),
            Kind::Picture(_) | Kind::Spinner | Kind::Empty => {}
            Kind::Boxed(_)
            | Kind::Overlay(_)
            | Kind::Centred(_)
            | Kind::Form(_, _)
            | Kind::Grid(_)
            | Kind::Columns(_)
            | Kind::Wrap(_)
            | Kind::Stack(_) => unreachable!("container children handled above"),
            Kind::Styled(_) => unreachable!("a view made in the style is made first"),
        }
    }

    fn in_style_handlers(&mut self, style: &Style) {
        let style = *style;
        if let Some(popover) = &mut self.popover {
            popover.root.in_style(&style);
        }
        if let Some(carries) = self.handlers.get_mut().and_then(|h| h.carries.as_mut()) {
            let icon = Rc::clone(&carries.icon);
            carries.icon = Rc::new(move |lifting| {
                let mut made = icon(lifting);
                made.in_style(&style);
                made
            });
        }
        if let Some(menu) = self
            .handlers
            .get_mut()
            .and_then(|h| h.context_menu.as_mut())
        {
            let build = Rc::clone(menu);
            *menu = Rc::new(move || {
                let mut view = build();
                view.in_style(&style);
                view
            });
        }
        if let Some(lazy) = self
            .handlers
            .get_mut()
            .and_then(|h| h.lazy_popover.as_mut())
        {
            let build = Rc::clone(&lazy.build);
            lazy.build = Rc::new(move || {
                let mut view = build();
                view.in_style(&style);
                view
            });
        }
    }
}

/// A segment of a vector path. Coordinates are normalized shares of the
/// view's width and height (`0.0..=1.0`) for [`crate::path`], or logical
/// pixels for [`crate::pixel_path`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Segment {
    Move(f32, f32),
    Line(f32, f32),
    /// Quadratic Bezier curve through control point `(cx, cy)` to `(x, y)`.
    Quad(f32, f32, f32, f32),
    /// Cubic Bezier curve through control points `(c1x, c1y)` and `(c2x, c2y)` to `(x, y)`.
    Cubic(f32, f32, f32, f32, f32, f32),
    Close,
}

/// How a path is drawn: filled, or along it, as a line this wide with
/// round ends and joins (customizable via [`crate::Path`] builders).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Trace {
    Fill(Paint),
    Line(f32, Paint),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Path {
    pub(crate) segments: Vec<Segment>,
    pub(crate) trace: Trace,
    pub(crate) pixels: bool,
    pub(crate) fill_rule: meridian_canvas::FillRule,
    pub(crate) cap: meridian_canvas::Cap,
    pub(crate) join: meridian_canvas::Join,
    pub(crate) miter_limit: f32,
    pub(crate) dashes: Vec<f32>,
    pub(crate) dash_offset: f32,
}

#[derive(Debug, Clone)]
pub(crate) enum Pictured {
    File(PathBuf),
    Whole(PathBuf),
    /// Off-thread bounded-concurrency thumbnail scaled within `max_side`.
    Thumbnail {
        path: PathBuf,
        max_side: u32,
    },
    Bytes {
        bytes: std::sync::Arc<[u8]>,
        fitted: bool,
        intrinsic: Option<(u32, u32)>,
    },
    Held {
        image: Image,
        part: Option<(f32, f32, f32, f32)>,
        blocks: u8,
        fitted: bool,
    },
    Live {
        sink: FrameSink,
        fit: FrameFit,
        transform: meridian_canvas::Transform,
        measured: Option<(u32, u32)>,
    },
}

impl Pictured {
    pub(crate) fn intrinsic_size(&self) -> Option<(u32, u32)> {
        match self {
            Self::Bytes { intrinsic, .. } => *intrinsic,
            Self::Held { image, part, .. } => Some(part.map_or_else(
                || image.size(),
                |(_, _, w, h)| (w.max(0.0).round() as u32, h.max(0.0).round() as u32),
            )),
            Self::Live {
                sink, transform, ..
            } => sink.size().map(|(w, h)| {
                if transform.swaps_axes() {
                    (h, w)
                } else {
                    (w, h)
                }
            }),
            Self::File(_) | Self::Whole(_) | Self::Thumbnail { .. } => None,
        }
    }
}

impl PartialEq for Pictured {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::File(a), Self::File(b)) | (Self::Whole(a), Self::Whole(b)) => a == b,
            (
                Self::Thumbnail {
                    path: a,
                    max_side: sa,
                },
                Self::Thumbnail {
                    path: b,
                    max_side: sb,
                },
            ) => a == b && sa == sb,
            (
                Self::Bytes {
                    bytes: a,
                    fitted: fa,
                    ..
                },
                Self::Bytes {
                    bytes: b,
                    fitted: fb,
                    ..
                },
            ) => fa == fb && (std::sync::Arc::ptr_eq(a, b) || a == b),
            (
                Self::Held {
                    image: a,
                    part: pa,
                    blocks: ba,
                    fitted: fa,
                },
                Self::Held {
                    image: b,
                    part: pb,
                    blocks: bb,
                    fitted: fb,
                },
            ) => a == b && pa == pb && ba == bb && fa == fb,
            (
                Self::Live {
                    sink: a,
                    fit: fa,
                    transform: ta,
                    ..
                },
                Self::Live {
                    sink: b,
                    fit: fb,
                    transform: tb,
                    ..
                },
            ) => a == b && fa == fb && ta == tb,
            _ => false,
        }
    }
}

/// Viewport, content length, and offset of a scroll view along its axis.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct ScrollBounds {
    pub offset: f32,
    pub viewport: f32,
    pub content: f32,
    pub max_offset: f32,
    pub at_end: bool,
}

impl ScrollBounds {
    #[must_use]
    pub fn new(offset: f32, viewport: f32, content: f32) -> Self {
        let max_offset = (content - viewport).max(0.0);
        Self {
            offset,
            viewport,
            content,
            max_offset,
            at_end: offset >= max_offset - 0.5,
        }
    }

    #[must_use]
    pub fn offset(mut self, offset: f32) -> Self {
        self.offset = offset;
        self
    }

    #[must_use]
    pub fn viewport(mut self, viewport: f32) -> Self {
        self.viewport = viewport;
        self
    }

    #[must_use]
    pub fn content(mut self, content: f32) -> Self {
        self.content = content;
        self
    }

    #[must_use]
    pub fn max_offset(mut self, max_offset: f32) -> Self {
        self.max_offset = max_offset;
        self
    }

    #[must_use]
    pub fn at_end(mut self, at_end: bool) -> Self {
        self.at_end = at_end;
        self
    }
}

/// How a [`FrameSink`] maps its buffer onto the widget bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum FrameFit {
    #[default]
    Cover,
    /// Aspect-fits the whole frame centered inside the widget bounds without cropping.
    Contain,
    /// Maps 1:1 in physical device pixels without stretching.
    Exact,
}

pub(crate) struct Entry {
    pub(crate) text: Secret,
    pub(crate) secret: bool,
    pub(crate) revealed: bool,
    pub(crate) owned_reveal: bool,
    pub(crate) read_only: bool,
    pub(crate) natural_width: bool,
    pub(crate) placeholder: String,
    pub(crate) digits: bool,
    pub(crate) font: Font,
    pub(crate) color: Option<Paint>,
    pub(crate) centred: bool,
    pub(crate) lines: bool,
    pub(crate) submit_on_enter: bool,
    pub(crate) kept: bool,
    pub(crate) completion: String,
    pub(crate) focus_selects: Option<Range<usize>>,
    pub(crate) line_numbers: bool,
    pub(crate) highlights: Vec<Range<usize>>,
    pub(crate) active_highlight: Option<usize>,
    pub(crate) spans: Vec<TextSpan>,
}

pub(crate) type MakesIcon<M> = Rc<dyn Fn(&DragPreview) -> View<M>>;

pub(crate) type Steps<M> = (Option<usize>, Rc<dyn Fn(usize, Modifiers) -> M>);

pub(crate) struct Carries<M> {
    pub(crate) carried: DropData,
    pub(crate) icon: MakesIcon<M>,
    pub(crate) thrown_away: bool,
    pub(crate) detach: Option<M>,
}

/// Which side of a view its popover goes on, as there is room for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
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
#[derive(Debug, Clone, Copy, Default, PartialEq)]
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
    pub(crate) submenu: bool,
    pub(crate) pointer: bool,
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
            submenu: false,
            pointer: false,
        }
    }
}

pub(crate) type KeyReader<M> = Rc<dyn Fn(&Keystroke) -> Option<M>>;

pub(crate) type Edited<M> = Rc<dyn Fn(&str) -> M>;

pub(crate) type Read<M> = Rc<dyn Fn(&str) -> Option<M>>;

pub(crate) type Focused<M> = Rc<dyn Fn(bool) -> M>;

pub(crate) type Pointed<M> = Rc<dyn Fn(Option<(f32, f32)>) -> M>;

pub(crate) type Rested<M> = Rc<dyn Fn(&DragData) -> Option<M>>;
pub(crate) type FeltTouch = Rc<dyn Fn(&Touch) -> Option<Haptic>>;

#[derive(Default)]
pub(crate) struct RunHandlers {
    pub(crate) press: Option<Rc<dyn Fn()>>,
    pub(crate) picked: Option<Rc<dyn Fn()>>,
    pub(crate) drag: Option<Rc<dyn Fn(Drag)>>,
    pub(crate) link: Option<Rc<dyn Fn(usize)>>,
    pub(crate) shortcuts: Vec<(String, Rc<dyn Fn()>)>,
    pub(crate) sized: Option<Rc<dyn Fn(f32, f32)>>,
    pub(crate) placed: Option<Rc<dyn Fn(Placed)>>,
    pub(crate) left_out: Option<Rc<dyn Fn(Vec<usize>)>>,
    pub(crate) middle_fit: Option<Rc<dyn Fn(f32, f32)>>,
    pub(crate) expires: Option<(Duration, Rc<dyn Fn()>)>,
}

pub(crate) struct LazyPopover<M> {
    pub(crate) side: Side,
    pub(crate) build: Rc<dyn Fn() -> View<M>>,
    pub(crate) dismissed: Option<M>,
}

pub(crate) enum Sink<M> {
    Tell(M),
    Run(Rc<dyn Fn()>),
}

impl<M: Clone> Clone for Sink<M> {
    fn clone(&self) -> Self {
        match self {
            Self::Tell(message) => Self::Tell(message.clone()),
            Self::Run(run) => Self::Run(Rc::clone(run)),
        }
    }
}

impl<M> Sink<M> {
    pub(crate) fn attach_press(self, mut view: View<M>) -> View<M> {
        match self {
            Self::Tell(message) => view.handlers_mut().press = Some(message),
            Self::Run(run) => view.run_mut().press = Some(run),
        }
        view
    }

    pub(crate) fn attach_shortcut(self, mut view: View<M>, accelerator: &str) -> View<M> {
        let key = accelerator.to_owned();
        match self {
            Self::Tell(message) => view.handlers_mut().shortcuts.push((key, message)),
            Self::Run(run) => view.run_mut().shortcuts.push((key, run)),
        }
        view
    }

    pub(crate) fn attach_picked(self, mut view: View<M>) -> View<M> {
        match self {
            Self::Tell(message) => view.handlers_mut().picked = Some(message),
            Self::Run(run) => view.run_mut().picked = Some(run),
        }
        view
    }

    pub(crate) fn attach_expires(self, mut view: View<M>, after: Duration) -> View<M> {
        match self {
            Self::Tell(message) => view.handlers_mut().expires = Some((after, message)),
            Self::Run(run) => view.run_mut().expires = Some((after, run)),
        }
        view
    }
}

#[derive(Clone)]
pub(crate) struct DirectIme {
    pub(crate) purpose: TextPurpose,
    pub(crate) handle: ImeHandle,
    pub(crate) on_ime: Rc<dyn Fn(ImeEvent)>,
}

pub(crate) type DirectKey = Rc<dyn Fn(&Keystroke) -> bool>;

#[derive(Default)]
pub(crate) struct DirectHandlers {
    pub(crate) key: Option<DirectKey>,
    pub(crate) pointer: Option<Rc<dyn Fn(PointerEvent) -> bool>>,
    pub(crate) scroll: Option<Rc<dyn Fn(ScrollDelta) -> bool>>,
    pub(crate) scroll_end: Option<Rc<dyn Fn()>>,
    pub(crate) ime: Option<DirectIme>,
}

pub(crate) struct Handlers<M> {
    pub(crate) press: Option<M>,
    pub(crate) finger_press: Option<M>,
    pub(crate) tap: Option<M>,
    pub(crate) double_tap: Option<M>,
    pub(crate) double_click: Option<M>,
    pub(crate) link: Option<Rc<dyn Fn(usize) -> M>>,
    pub(crate) holds_presses: bool,
    pub(crate) press_within: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) picked: Option<M>,
    pub(crate) solid: bool,
    pub(crate) long_press: Option<M>,
    pub(crate) held_by_fingers: bool,
    pub(crate) secondary: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) finger_menu: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) middle: Option<M>,
    pub(crate) press_with: Option<Rc<dyn Fn(Modifiers) -> M>>,
    pub(crate) wheel: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) zoom: Option<Rc<dyn Fn(f32) -> M>>,
    pub(crate) scroll: Option<Rc<dyn Fn(ScrollDelta) -> M>>,
    pub(crate) pinch: Option<Rc<dyn Fn(Pinch) -> M>>,
    pub(crate) drag: Option<Rc<dyn Fn(Drag) -> M>>,
    pub(crate) band: Option<Rc<dyn Fn(Band) -> M>>,
    pub(crate) step: Option<Steps<M>>,
    pub(crate) drag_along: Option<Axis>,
    pub(crate) drag_edge: Option<f32>,
    pub(crate) dragged_by_handle: bool,
    pub(crate) drag_handle: bool,
    pub(crate) carries: Option<Carries<M>>,
    pub(crate) carried: Option<Rc<dyn Fn(DropEvent) -> Option<M>>>,
    pub(crate) spring_loaded: Option<Rested<M>>,
    pub(crate) drop_action: Option<DropAction>,
    pub(crate) touch: Option<Rc<dyn Fn(Touch) -> Option<M>>>,
    pub(crate) feel: Option<Haptic>,
    pub(crate) touch_feel: Option<FeltTouch>,
    pub(crate) pointer: Option<Pointed<M>>,
    pub(crate) hover: Option<Rc<dyn Fn(bool) -> M>>,
    pub(crate) context_menu: Option<Rc<dyn Fn() -> View<M>>>,
    pub(crate) lazy_popover: Option<LazyPopover<M>>,
    pub(crate) switch_page: Option<Key>,
    pub(crate) key_switch: Vec<(Keysym, Key)>,
    pub(crate) toggle_reveal: bool,
    pub(crate) toggle_expand: bool,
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
    pub(crate) focus: Option<Focused<M>>,
    pub(crate) scrolled: Option<Rc<dyn Fn(f32) -> M>>,
    pub(crate) scrolled_bounds: Option<Rc<dyn Fn(ScrollBounds) -> M>>,
    pub(crate) pulled: Option<Box<(f32, M)>>,
    pub(crate) turned: Option<Rc<dyn Fn(usize) -> M>>,
    pub(crate) sized: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) placed: Option<Rc<dyn Fn(Placed) -> M>>,
    pub(crate) left_out: Option<Rc<dyn Fn(Vec<usize>) -> M>>,
    pub(crate) middle_fit: Option<Rc<dyn Fn(f32, f32) -> M>>,
    pub(crate) insensitive: bool,
    pub(crate) spills: bool,
    pub(crate) whole_window: bool,
    pub(crate) inert: bool,
    pub(crate) tooltip: Option<String>,
    pub(crate) opens_menu: bool,
    pub(crate) opens_popover: bool,
    pub(crate) keeps_popover: bool,
    pub(crate) opened_by: Option<String>,
    pub(crate) expires: Option<(Duration, M)>,
    pub(crate) cursor: Option<Cursor>,
    pub(crate) dynamic_cursor: Option<CursorHandle>,
    pub(crate) direct: Option<Box<DirectHandlers>>,
    pub(crate) moves_window: bool,
    pub(crate) backdrop: bool,
    pub(crate) reach: Insets,
    pub(crate) window: Option<WindowControl>,
    pub(crate) access: Option<Box<Access<M>>>,
    pub(crate) settled: Option<M>,
    pub(crate) run: Option<Box<RunHandlers>>,
}

impl<M> Default for Handlers<M> {
    fn default() -> Self {
        Self {
            press: None,
            finger_press: None,
            tap: None,
            double_tap: None,
            double_click: None,
            link: None,
            holds_presses: false,
            press_within: None,
            picked: None,
            solid: false,
            long_press: None,
            held_by_fingers: false,
            secondary: None,
            finger_menu: None,
            middle: None,
            press_with: None,
            wheel: None,
            zoom: None,
            scroll: None,
            pinch: None,
            drag: None,
            band: None,
            step: None,
            drag_along: None,
            drag_edge: None,
            dragged_by_handle: false,
            drag_handle: false,
            carries: None,
            carried: None,
            spring_loaded: None,
            drop_action: None,
            touch: None,
            feel: None,
            touch_feel: None,
            pointer: None,
            hover: None,
            context_menu: None,
            lazy_popover: None,
            switch_page: None,
            key_switch: Vec::new(),
            toggle_reveal: false,
            toggle_expand: false,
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
            focus: None,
            scrolled: None,
            scrolled_bounds: None,
            pulled: None,
            turned: None,
            sized: None,
            placed: None,
            left_out: None,
            middle_fit: None,
            insensitive: false,
            spills: false,
            whole_window: false,
            inert: false,
            tooltip: None,
            opens_menu: false,
            opens_popover: false,
            keeps_popover: false,
            opened_by: None,
            expires: None,
            cursor: None,
            dynamic_cursor: None,
            direct: None,
            moves_window: false,
            backdrop: false,
            reach: Insets::default(),
            window: None,
            access: None,
            settled: None,
            run: None,
        }
    }
}

impl<M> Handlers<M> {
    pub(crate) fn pressable(&self) -> bool {
        self.press.is_some()
            || self.opens_popover
            || self.switch_page.is_some()
            || self.toggle_reveal
            || self.toggle_expand
            || self.run.as_deref().is_some_and(|r| r.press.is_some())
    }

    pub(crate) fn gestures(&self) -> bool {
        self.pressable()
            || self.tap.is_some()
            || self.double_tap.is_some()
            || self.double_click.is_some()
            || self.holds_presses
            || self.long_press.is_some()
            || ((self.drag.is_some() || self.run.as_deref().is_some_and(|r| r.drag.is_some()))
                && self.drag_edge.is_none())
            || self.carries.is_some()
            || self.moves_window
            || self.window.is_some()
    }
}

pub(crate) struct HandlerBox<M>(Option<Box<Handlers<M>>>);

impl<M> Default for HandlerBox<M> {
    fn default() -> Self {
        Self(None)
    }
}

impl<M> HandlerBox<M> {
    pub(crate) fn get(&self) -> Option<&Handlers<M>> {
        self.0.as_deref()
    }

    pub(crate) fn get_mut(&mut self) -> Option<&mut Handlers<M>> {
        self.0.as_deref_mut()
    }

    pub(crate) fn get_or_insert(&mut self) -> &mut Handlers<M> {
        self.0.get_or_insert_with(Box::default)
    }

    pub(crate) fn map<N>(self, map: impl FnOnce(Handlers<M>) -> Handlers<N>) -> HandlerBox<N> {
        HandlerBox(self.0.map(|handlers| Box::new(map(*handlers))))
    }

    pub(crate) fn pressable(&self) -> bool {
        self.get().is_some_and(Handlers::pressable)
    }

    pub(crate) fn gestures(&self) -> bool {
        self.get().is_some_and(Handlers::gestures)
    }

    pub(crate) fn insensitive(&self) -> bool {
        self.get().is_some_and(|h| h.insensitive)
    }

    pub(crate) fn inert(&self) -> bool {
        self.get().is_some_and(|h| h.inert)
    }

    pub(crate) fn spills(&self) -> bool {
        self.get().is_some_and(|h| h.spills)
    }

    pub(crate) fn solid(&self) -> bool {
        self.get().is_some_and(|h| h.solid)
    }

    pub(crate) fn backdrop(&self) -> bool {
        self.get().is_some_and(|h| h.backdrop)
    }

    pub(crate) fn opens_popover(&self) -> bool {
        self.get().is_some_and(|h| h.opens_popover)
    }

    pub(crate) fn keeps_popover(&self) -> bool {
        self.get().is_some_and(|h| h.keeps_popover)
    }

    pub(crate) fn modal(&self) -> bool {
        self.get().is_some_and(|h| h.modal)
    }

    pub(crate) fn arrows(&self) -> bool {
        self.get().is_some_and(|h| h.arrows)
    }

    pub(crate) fn autofocus(&self) -> bool {
        self.get().is_some_and(|h| h.autofocus)
    }

    pub(crate) fn take_focus(&self) -> bool {
        self.get().is_some_and(|h| h.take_focus)
    }

    pub(crate) fn whole_window(&self) -> bool {
        self.get().is_some_and(|h| h.whole_window)
    }

    #[cfg(any(test, feature = "testing"))]
    pub(crate) fn drop_action(&self) -> Option<DropAction> {
        self.get().and_then(|h| h.drop_action)
    }

    pub(crate) fn focusable(&self) -> Option<bool> {
        self.get().and_then(|h| h.focusable)
    }

    pub(crate) fn access_mut(&mut self) -> &mut Access<M> {
        self.get_or_insert().access.get_or_insert_with(Box::default)
    }

    pub(crate) fn tooltip(&self) -> Option<&str> {
        self.get().and_then(|h| h.tooltip.as_deref())
    }

    pub(crate) fn expires_after(&self) -> Option<Duration> {
        let handlers = self.get()?;
        handlers
            .expires
            .as_ref()
            .map(|(after, _)| *after)
            .or_else(|| {
                handlers
                    .run
                    .as_deref()?
                    .expires
                    .as_ref()
                    .map(|(after, _)| *after)
            })
    }
}

/// A view: what it shows, how it is laid out and painted. `M` is what
/// the component is told of when it is used.
#[must_use]
pub struct View<M> {
    pub(crate) key: Option<Key>,
    pub(crate) site: &'static Location<'static>,
    pub(crate) styling: Vec<Styling>,
    pub(crate) kind: Kind<M>,
    pub(crate) layout: Layout,
    pub(crate) look: LookBox,
    pub(crate) handlers: HandlerBox<M>,
    pub(crate) popover: Option<Popover<M>>,
    pub(crate) popover_options: Option<Box<PopoverOptions<M>>>,
    pub(crate) alternate: Option<Box<Alternate>>,
}

pub(crate) type Styling = Box<dyn FnOnce(&mut Layout, &mut Look, &Style)>;

impl<M> View<M> {
    pub(crate) fn look_mut(&mut self) -> &mut Look {
        self.look.get_or_insert()
    }

    pub(crate) fn handlers_mut(&mut self) -> &mut Handlers<M> {
        self.handlers.get_or_insert()
    }

    pub(crate) fn run_mut(&mut self) -> &mut RunHandlers {
        self.handlers_mut().run.get_or_insert_with(Box::default)
    }

    pub(crate) fn popover_options_mut(&mut self) -> &mut PopoverOptions<M> {
        self.popover_options.get_or_insert_with(Box::default)
    }
    /// Its look set as `set` sets it: at once, or after the styling it
    /// waits on, so that what is said of it later still wins.
    fn looks(mut self, set: impl FnOnce(&mut Look) + 'static) -> Self {
        if self.styling.is_empty() {
            set(self.look_mut());
        } else {
            self.styling.push(Box::new(move |_, look, _| set(look)));
        }
        self
    }

    pub(crate) fn styled(mut self, styling: impl FnOnce(&mut Look, &Style) + 'static) -> Self {
        self.styling
            .push(Box::new(move |_, look, style| styling(look, style)));
        self
    }

    pub(crate) fn styled_layout(
        mut self,
        styling: impl FnOnce(&mut Layout, &mut Look, &Style) + 'static,
    ) -> Self {
        self.styling.push(Box::new(styling));
        self
    }

    pub(crate) fn spacing(mut self, spacing: f32) -> Self {
        match &mut self.kind {
            Kind::Boxed(boxed) => boxed.spacing = spacing,
            Kind::Grid(grid) => grid.spacing = [spacing; 2],
            Kind::Columns(columns) => columns.spacing = [spacing; 2],
            Kind::Wrap(wrap) => wrap.spacing = [spacing; 2],
            Kind::LazyGrid(grid) => grid.spacing = [spacing; 2],
            Kind::LazyList(list) => list.spacing = spacing,
            _ => {}
        }
        self
    }

    pub(crate) fn grid_spacing(mut self, columns: f32, rows: f32) -> Self {
        match &mut self.kind {
            Kind::Grid(grid) => grid.spacing = [columns, rows],
            Kind::Columns(shown) => shown.spacing = [columns, rows],
            Kind::Wrap(wrap) => wrap.spacing = [columns, rows],
            Kind::LazyGrid(grid) => grid.spacing = [columns, rows],
            _ => {}
        }
        self
    }

    pub(crate) fn item_width(mut self, min: f32, max: f32) -> Self {
        if let Kind::Wrap(wrap) = &mut self.kind {
            wrap.item_width = Some((min.max(1.0), max.max(min.max(1.0))));
        }
        self
    }

    pub(crate) fn fit_columns(mut self, least: usize, most: usize) -> Self {
        if let Kind::LazyGrid(grid) = &mut self.kind {
            grid.fit = Some((least.max(1), most.max(least).max(1)));
        }
        self
    }

    pub(crate) fn keep_cell_width(mut self) -> Self {
        if let Kind::LazyGrid(grid) = &mut self.kind {
            grid.kept_width = true;
        }
        self
    }

    pub(crate) fn raised(mut self, at: Option<usize>) -> Self {
        if let Kind::LazyGrid(grid) = &mut self.kind {
            grid.raised = at;
        }
        self
    }

    pub(crate) fn scrolled_to(mut self, index: usize, generation: impl Hash) -> Self {
        match &mut self.kind {
            Kind::LazyGrid(grid) => {
                grid.scroll_to = Some((Key::of(generation), ScrollTo::Start(index)));
            }
            Kind::LazyList(list) => {
                list.scroll_to = Some((Key::of(generation), ScrollTo::Start(index)));
            }
            _ => {}
        }
        self
    }

    pub(crate) fn brought_into_sight(
        mut self,
        first: usize,
        last: usize,
        generation: impl Hash,
    ) -> Self {
        match &mut self.kind {
            Kind::LazyGrid(grid) => {
                grid.scroll_to = Some((Key::of(generation), ScrollTo::Sight(first, last)));
            }
            Kind::LazyList(rows) => {
                rows.scroll_to = Some((Key::of(generation), ScrollTo::Sight(first, last)));
            }
            _ => {}
        }
        self
    }

    pub(crate) fn grows_to(mut self, most: f32) -> Self {
        if let Kind::Scroll(scroll) = &mut self.kind {
            scroll.grows = Some(most);
        }
        self
    }

    pub(crate) fn scroll_offset(
        mut self,
        offset: f32,
        generation: impl Hash,
        animate: bool,
    ) -> Self {
        if let Kind::Scroll(scroll) = &mut self.kind {
            scroll.scroll_to = Some(ScrollOffsetTarget {
                generation: Key::of(generation),
                offset,
                animate,
            });
        }
        self
    }

    pub(crate) fn preserve_anchor(mut self) -> Self {
        if let Kind::Scroll(scroll) = &mut self.kind {
            scroll.preserve_anchor = true;
        }
        self
    }

    pub(crate) fn hide_scrollbar(mut self) -> Self {
        if let Kind::Scroll(scroll) = &mut self.kind {
            scroll.hide_scrollbar = true;
        }
        self
    }

    pub(crate) fn scroll_cross_bleed(mut self, start: f32, end: f32) -> Self {
        if let Kind::Scroll(scroll) = &mut self.kind {
            scroll.cross_bleed = (start.max(0.0), end.max(0.0));
        }
        self
    }

    pub(crate) fn hover_scope(mut self) -> Self {
        self.look_mut().hover_scope = true;
        self
    }

    pub(crate) fn reveal_on_hover(mut self) -> Self {
        self.look_mut().reveal_on_hover = true;
        self
    }

    /// Pins `header` below the scroll view's top clearance (`covered`),
    /// offsetting scrolled content below it so nothing is overlapped.
    pub(crate) fn pinned_header(mut self, header: View<M>) -> Self {
        if let Kind::Scroll(scroll) = &mut self.kind {
            scroll.pinned = Some(Box::new(header));
        }
        self
    }

    #[cfg(test)]
    pub(crate) fn bar_ends(mut self, start: f32, end: f32) -> Self {
        if let Kind::Scroll(scroll) = &mut self.kind {
            scroll.bar_ends = BarEnds::fixed(start, end);
        }
        self
    }

    pub(crate) fn bar_ends_with_corners(
        mut self,
        start: (f32, CornerClearance),
        end: (f32, CornerClearance),
    ) -> Self {
        if let Kind::Scroll(scroll) = &mut self.kind {
            scroll.bar_ends = BarEnds {
                start: start.0,
                end: end.0,
                start_corner: start.1,
                end_corner: end.1,
            };
        }
        self
    }

    pub(crate) fn covered(mut self, covered: f32) -> Self {
        if let Kind::Scroll(scroll) = &mut self.kind {
            scroll.covered = covered;
        }
        self
    }

    pub(crate) fn covered_bottom(mut self, covered: f32) -> Self {
        if let Kind::Scroll(scroll) = &mut self.kind {
            scroll.covered_bottom = covered;
        }
        self
    }

    pub(crate) fn showing(mut self, index: usize) -> Self {
        if let Kind::Scroll(scroll) = &mut self.kind
            && let Some(showing) = &mut scroll.paged
        {
            *showing = index;
        }
        self
    }

    pub(crate) fn on_turned(mut self, turned: impl Fn(usize) -> M + 'static) -> Self {
        self.handlers_mut().turned = Some(Rc::new(turned));
        self
    }

    pub(crate) fn homogeneous(mut self) -> Self {
        match &mut self.kind {
            Kind::Boxed(boxed) => boxed.homogeneous = true,
            Kind::Grid(grid) => grid.homogeneous = [true; 2],
            _ => {}
        }
        self
    }

    pub(crate) fn grid_homogeneous(mut self, columns: bool, rows: bool) -> Self {
        if let Kind::Grid(grid) = &mut self.kind {
            grid.homogeneous = [columns, rows];
        }
        self
    }

    pub(crate) fn on_input(mut self, edited: impl Fn(String) -> M + 'static) -> Self {
        self.handlers_mut().input = Some(Rc::new(move |text: &str| edited(text.to_owned())));
        self
    }

    pub(crate) fn on_secret_input(mut self, edited: impl Fn(Secret) -> M + 'static) -> Self {
        self.handlers_mut().input = Some(Rc::new(move |text: &str| edited(Secret::from(text))));
        self
    }

    pub(crate) fn on_placed_run(mut self, placed: impl Fn(Placed) + 'static) -> Self {
        self.run_mut().placed = Some(Rc::new(placed));
        self
    }

    pub(crate) fn owned_popover(self, side: Side, content: Self, closed: Option<M>) -> Self {
        let mut view = self.popover(side, content);
        let options = view.popover_options_mut();
        options.owned = true;
        options.dismissed = closed;
        view
    }

    pub(crate) fn held_scale(mut self, scale: f32) -> Self {
        self.look_mut().held_scale = Some(scale);
        self
    }

    pub(crate) fn on_read(mut self, read: impl Fn(&str) -> Option<M> + 'static) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.kept = true;
        }
        self.handlers_mut().read = Some(Rc::new(read));
        self
    }

    pub(crate) fn on_submit(mut self, message: M) -> Self {
        self.handlers_mut().submit = Some(message);
        self
    }

    pub(crate) fn revealed(mut self, revealed: bool) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.revealed = revealed;
        }
        self
    }

    pub(crate) fn multiline(mut self) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.lines = true;
        }
        self
    }

    pub(crate) fn submit_on_enter(mut self) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.submit_on_enter = true;
        }
        self
    }

    pub(crate) fn read_only(mut self) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.read_only = true;
        }
        self
    }

    pub(crate) fn line_numbers(mut self) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.line_numbers = true;
        }
        self
    }

    pub(crate) fn highlights(mut self, ranges: Vec<Range<usize>>, active: Option<usize>) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.highlights = ranges;
            entry.active_highlight = active;
        }
        self
    }

    pub(crate) fn spans(mut self, spans: Vec<TextSpan>) -> Self {
        match &mut self.kind {
            Kind::Label(label) => label.spans = spans,
            Kind::Entry(entry) => entry.spans = spans,
            _ => {}
        }
        self
    }

    /// A text field asking for digits, which input methods are told, so
    /// that on-screen keys show a number pad.
    pub(crate) fn digits(mut self) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.digits = true;
        }
        self
    }

    pub(crate) fn placeholder(mut self, text: impl Into<String>) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.placeholder = text.into();
        }
        self
    }

    pub(crate) fn completion(mut self, suffix: impl Into<String>) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.completion = suffix.into();
        }
        self
    }

    pub(crate) fn focus_selects(mut self, range: Range<usize>) -> Self {
        if let Kind::Entry(entry) = &mut self.kind {
            entry.focus_selects = Some(range);
        }
        self
    }

    fn access(&mut self) -> &mut Access<M> {
        self.handlers.access_mut()
    }

    pub(crate) fn on_scrolled(mut self, scrolled: impl Fn(f32) -> M + 'static) -> Self {
        self.handlers_mut().scrolled = Some(Rc::new(scrolled));
        self
    }

    pub(crate) fn on_scrolled_bounds(
        mut self,
        scrolled: impl Fn(ScrollBounds) -> M + 'static,
    ) -> Self {
        self.handlers_mut().scrolled_bounds = Some(Rc::new(scrolled));
        self
    }

    pub(crate) fn on_band(mut self, banded: impl Fn(Band) -> M + 'static) -> Self {
        self.handlers_mut().band = Some(Rc::new(banded));
        self
    }

    pub(crate) fn on_step(
        mut self,
        at: Option<usize>,
        stepped: impl Fn(usize, Modifiers) -> M + 'static,
    ) -> Self {
        let handlers = self.handlers_mut();
        handlers.step = Some((at, Rc::new(stepped)));
        handlers.focusable = Some(true);
        self.styled(|look, _| look.ringless = true)
    }

    pub(crate) fn on_pulled(mut self, at: f32, pulled: M) -> Self {
        self.handlers_mut().pulled = Some(Box::new((at, pulled)));
        self
    }

    pub(crate) fn crossfade(mut self, spring: Spring) -> Self {
        if let Kind::Stack(stack) = &mut self.kind {
            stack.crossfade = Some(spring);
        }
        self
    }

    pub(crate) fn slide(mut self, spring: Spring, axis: Axis) -> Self {
        if let Kind::Stack(stack) = &mut self.kind {
            stack.slide = Some((spring, axis));
        }
        self
    }

    pub(crate) fn font(mut self, font: Font) -> Self {
        match &mut self.kind {
            Kind::Label(label) => label.font = font,
            Kind::Entry(entry) => entry.font = font,
            _ => {}
        }
        self
    }

    pub(crate) fn links(
        mut self,
        ranges: Vec<Range<usize>>,
        pressed: impl Fn(usize) -> M + 'static,
    ) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.links = ranges;
            self.handlers_mut().link = Some(Rc::new(pressed));
        }
        self
    }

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
    pub(crate) fn ellipsize(mut self) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.ellipsize = true;
        }
        self
    }

    pub(crate) fn ellipsize_in_middle(mut self) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.ellipsize = true;
            label.in_middle = true;
        }
        self
    }

    pub(crate) fn wrap(mut self) -> Self {
        match &mut self.kind {
            Kind::Label(label) => label.wrap = true,
            Kind::Entry(entry) => entry.lines = true,
            _ => {}
        }
        self
    }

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

    pub(crate) fn fitting(mut self, largest: f32) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.fitting = Some(largest);
        }
        self
    }

    pub(crate) fn at_most(mut self, width: f32) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.widest = Some(width);
        }
        self
    }

    pub(crate) fn whole_words(mut self) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.wrap = true;
            label.whole_words = true;
        }
        self
    }

    pub(crate) fn lines(mut self, most: usize) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.wrap = true;
            label.lines = Some(most.max(1));
        }
        self
    }
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use std::mem::size_of;

    use super::*;

    #[test]
    fn view_and_kind_sizes_stay_compact() {
        let view_size = size_of::<View<()>>();
        let kind_size = size_of::<Kind<()>>();
        let look_box_size = size_of::<LookBox>();
        assert!(
            kind_size <= 40,
            "Kind<()> grew to {kind_size} bytes (expected <= 40)"
        );
        assert_eq!(
            look_box_size, 8,
            "LookBox grew to {look_box_size} bytes (expected 8)"
        );
        assert!(
            view_size <= 320,
            "View<()> grew to {view_size} bytes (expected <= 320; Layout={}, Kind={}, LookBox={})",
            size_of::<Layout>(),
            kind_size,
            look_box_size,
        );
    }
}
