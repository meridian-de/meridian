//! What a component shows, described anew from its state each time it
//! changes: boxes of other views, labels, and how each is laid out and
//! painted.

use std::hash::{BuildHasher, Hash};

use meridian_canvas::Color;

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

/// Across or down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    /// All of it.
    #[default]
    Fill,
    Start,
    Center,
    End,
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
    pub(crate) expand: [bool; 2],
    pub(crate) least: [f32; 2],
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Look {
    pub(crate) fill: Option<Color>,
    pub(crate) hovered: Option<Color>,
    pub(crate) pressed: Option<Color>,
    pub(crate) radii: [f32; 4],
    pub(crate) border: Option<(f32, Color)>,
    pub(crate) opacity: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            fill: None,
            hovered: None,
            pressed: None,
            radii: [0.0; 4],
            border: None,
            opacity: 1.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Label {
    pub(crate) text: String,
    pub(crate) font: String,
    pub(crate) color: Color,
    pub(crate) ellipsize: bool,
}

pub(crate) struct Boxed<M> {
    pub(crate) axis: Axis,
    pub(crate) spacing: f32,
    pub(crate) homogeneous: bool,
    pub(crate) children: Vec<View<M>>,
}

pub(crate) enum Kind<M> {
    Boxed(Boxed<M>),
    Overlay(Vec<View<M>>),
    Label(Label),
    Empty,
}

/// A view: what it shows, how it is laid out and painted. `M` is what
/// the component is told of when it is used.
pub struct View<M> {
    pub(crate) key: Option<Key>,
    pub(crate) kind: Kind<M>,
    pub(crate) layout: Layout,
    pub(crate) look: Look,
    pub(crate) on_press: Option<M>,
}

/// The font views' text is set in when none is given.
pub const DEFAULT_FONT: &str = "Adwaita Sans 11";

fn view<M>(kind: Kind<M>) -> View<M> {
    View {
        key: None,
        kind,
        layout: Layout::default(),
        look: Look::default(),
        on_press: None,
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

/// `children` over each other, the last on top.
pub fn overlay<M>(children: impl IntoIterator<Item = View<M>>) -> View<M> {
    view(Kind::Overlay(children.into_iter().collect()))
}

/// A line of `text`, black in the default font.
pub fn label<M>(text: impl Into<String>) -> View<M> {
    view(Kind::Label(Label {
        text: text.into(),
        font: DEFAULT_FONT.to_owned(),
        color: [0.0, 0.0, 0.0, 1.0],
        ellipsize: false,
    }))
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

    /// Room between a box's children.
    #[must_use]
    pub fn spacing(mut self, spacing: f32) -> Self {
        if let Kind::Boxed(boxed) = &mut self.kind {
            boxed.spacing = spacing;
        }
        self
    }

    /// A box's children each as large as the largest along it.
    #[must_use]
    pub fn homogeneous(mut self) -> Self {
        if let Kind::Boxed(boxed) = &mut self.kind {
            boxed.homogeneous = true;
        }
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

    /// Takes room left over by its siblings, each way it says.
    #[must_use]
    pub fn expand(mut self, across: bool, down: bool) -> Self {
        self.layout.expand = [across, down];
        self
    }

    /// Takes at least this much room, its margins aside.
    #[must_use]
    pub fn least(mut self, width: f32, height: f32) -> Self {
        self.layout.least = [width, height];
        self
    }

    #[must_use]
    pub fn fill(mut self, color: Color) -> Self {
        self.look.fill = Some(color);
        self
    }

    /// Its fill while the pointer is over it.
    #[must_use]
    pub fn hovered_fill(mut self, color: Color) -> Self {
        self.look.hovered = Some(color);
        self
    }

    /// Its fill while it is pressed.
    #[must_use]
    pub fn pressed_fill(mut self, color: Color) -> Self {
        self.look.pressed = Some(color);
        self
    }

    /// Has the component told `message` when it is pressed, by a finger or
    /// the pointer's first button, and let go of over it.
    #[must_use]
    pub fn on_press(mut self, message: M) -> Self {
        self.on_press = Some(message);
        self
    }

    #[must_use]
    pub fn radius(mut self, radius: f32) -> Self {
        self.look.radii = [radius; 4];
        self
    }

    /// Drawn inside its edge, over its fill.
    #[must_use]
    pub fn border(mut self, width: f32, color: Color) -> Self {
        self.look.border = Some((width, color));
        self
    }

    #[must_use]
    pub fn opacity(mut self, opacity: f32) -> Self {
        self.look.opacity = opacity;
        self
    }

    /// A label's font, as the session's settings describe fonts.
    #[must_use]
    pub fn font(mut self, font: impl Into<String>) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.font = font.into();
        }
        self
    }

    /// A label's color.
    #[must_use]
    pub fn color(mut self, color: Color) -> Self {
        if let Kind::Label(label) = &mut self.kind {
            label.color = color;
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
}
