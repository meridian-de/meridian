//! What a view is told of the pointer, fingers, keys and drags.

use std::{cell::RefCell, fmt, ops::Range, rc::Rc};

use xkbcommon::xkb::Keysym;

use super::Placed;

/// What points at a view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Finger {
    /// The pointer, with its first button.
    Pointer,
    /// A finger on a touchscreen, by the number the seat gives it.
    Touch(i32),
}

/// A key pressed or let go of on a surface that has the keyboard.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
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
    /// Evdev keycode for hardware-key shortcuts.
    pub keycode: u32,
    /// Base Latin keysym at layout group 0, level 0, for layout-independent shortcuts.
    pub latin_keysym: Option<Keysym>,
}

/// The modifiers held as a key is pressed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub logo: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
    pub altgr: bool,
}

/// A pointer button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PointerButton {
    Primary,
    Secondary,
    Middle,
    Back,
    Forward,
    Extra(u32),
}

/// Pointer event delivered directly to custom widgets without rebuilding views.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum PointerEvent {
    Enter {
        x: f32,
        y: f32,
        modifiers: Modifiers,
    },
    Motion {
        x: f32,
        y: f32,
        modifiers: Modifiers,
    },
    Leave,
    Down {
        x: f32,
        y: f32,
        button: PointerButton,
        clicks: u8,
        modifiers: Modifiers,
    },
    Up {
        x: f32,
        y: f32,
        button: PointerButton,
        modifiers: Modifiers,
    },
}

/// Input source for a scroll event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum ScrollSource {
    #[default]
    Wheel,
    Finger,
    Continuous,
    WheelTilt,
}

/// Where a finger is on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Down,
    Moved,
    Up,
    /// Taken by the compositor, as for a gesture of its own.
    Canceled,
}

/// A finger on a view that reads fingers, at a point in the view's
/// logical pixels, where on the view it came down, and how large the view
/// is.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Touch {
    pub finger: Finger,
    pub phase: Phase,
    pub x: f32,
    pub y: f32,
    pub from_x: f32,
    pub from_y: f32,
    pub width: f32,
    pub height: f32,
    /// For a view set between two ends, as a slider is, how far from the
    /// lower to the upper it was set as the finger came down.
    pub set_from: Option<f32>,
    pub modifiers: Modifiers,
    pub clicks: u8,
}

impl Touch {
    /// Whether it moves the view set between two ends it is on by as far
    /// incrementally like a touchscreen drag, instead of jumping straight
    /// to the pressed position like a pointer click.
    pub fn slides_along(&self) -> bool {
        matches!(self.finger, Finger::Touch(_)) && self.set_from.is_some()
    }
}

/// Fingers pinching over a view, on a touchpad or two on the screen:
/// how many times as far apart as they came down they are, and where on
/// the surface their middle is, or the pointer is for a touchpad's.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Pinch {
    pub phase: Phase,
    pub scale: f32,
    pub x: f32,
    pub y: f32,
}

/// The wheel or a touchpad scrolling over a view, rightward and down: by
/// notches of a wheel, else by logical pixels, with the modifiers held,
/// and where on the surface the pointer is.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct ScrollDelta {
    pub dx: f32,
    pub dy: f32,
    pub notches: bool,
    pub keys: Modifiers,
    pub x: f32,
    pub y: f32,
    pub source: ScrollSource,
}

/// Where a drag is on its way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragPhase {
    Began,
    Moved,
    Ended,
    /// Let go of before the compositor took up what the view carries, or
    /// canceled before it was let go of, as Escape cancels it: what it
    /// carries went nowhere.
    Refused,
}

/// The cells of a lazy grid a band the pointer draws over it covers, the
/// modifiers held as its press came down, and whether it was let go of.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Band {
    pub cells: Vec<usize>,
    pub keys: Modifiers,
    pub ended: bool,
}

/// A view dragged, by which finger, how far from where it came down on
/// the surface, where on the surface it is now, its current velocity in
/// logical pixels per second, and the modifiers held as it came down.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Drag {
    pub finger: Finger,
    pub phase: DragPhase,
    pub dx: f32,
    pub dy: f32,
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub keys: Modifiers,
}

/// Text or files carried by a drag over a view that takes them, from
/// wherever: what they are, what happens to them there, and where on the
/// view's surface.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct DropEvent {
    pub carried: DragData,
    pub phase: DropPhase,
    /// What becomes of it where it is let go of, as the keys held or the
    /// view under it chose.
    pub action: DropAction,
    pub x: f32,
    pub y: f32,
    /// Where the view it is carried over is on its surface, to tell where
    /// in the view it is.
    pub place: Placed,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Carry {
    pub(crate) carried: DragData,
    pub(crate) phase: DropPhase,
    pub(crate) action: DropAction,
    pub(crate) x: f32,
    pub(crate) y: f32,
}

/// What a drop does with what it carries. Copy and move are for the
/// view to do; asked, it offers the choice once it is let go of, and its
/// source is told it was copied, so that one moving it leaves it be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum DropAction {
    #[default]
    Copy,
    Move,
    Ask,
}

/// What a drag carries.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DragData {
    /// Text, known on the way when the drag is of a view of this program's.
    Text(Option<String>),
    /// Files, their names as text too.
    Files,
    /// Text a view of this program's carries for its own views alone,
    /// known on the way: no other program is offered it.
    Internal(String),
}

/// Stage of a drag-and-drop operation over a target view.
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
#[non_exhaustive]
pub enum DropData {
    Text(String),
    /// The files' URIs.
    Files(Vec<String>),
    Internal(String),
}

/// What a drag's icon is made as: whether what is under it takes it, where on
/// the view it carries off the drag took it, how large that view is, and
/// whether a touch finger started it (`by_touch`). Dragged off a cell of a
/// lazy grid, or a view in one, it is told that cell, and the other cells
/// drawn that say they are selected, as chosen files go along with the one
/// dragged.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct DragPreview {
    pub taken: bool,
    pub from: (f32, f32),
    pub size: (f32, f32),
    pub cell: Option<usize>,
    pub fellows: Vec<Fellow>,
    /// Whether this drag was initiated by touch input.
    pub by_touch: bool,
}

/// A selected cell of the lazy grid a drag began in, and how far its
/// corner is across and down from the corner of the cell dragged.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fellow {
    pub cell: usize,
    pub x: f32,
    pub y: f32,
}

/// Content purpose reported to the compositor's input method (`zwp_text_input_v3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum TextPurpose {
    #[default]
    Normal,
    Terminal,
    Password,
    Pin,
    Digits,
}

/// Input method event delivered directly to a custom widget without view rebuilds.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ImeEvent {
    Preedit {
        text: String,
        cursor: Option<Range<usize>>,
    },
    Commit(String),
    DeleteSurrounding {
        before: usize,
        after: usize,
    },
    Disabled,
}

#[derive(Default)]
struct ImeHandleInner {
    cursor_rect: Option<(f32, f32, f32, f32)>,
    on_change: Option<Rc<dyn Fn()>>,
}

/// Shared handle allowing a custom widget to update its IME cursor rectangle
/// without rebuilding views.
#[derive(Clone, Default)]
pub struct ImeHandle(Rc<RefCell<ImeHandleInner>>);

impl fmt::Debug for ImeHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImeHandle")
            .field("cursor_rect", &self.cursor_rect())
            .finish()
    }
}

impl ImeHandle {
    /// Creates an unbound [`ImeHandle`] with no caret rectangle set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates the caret rectangle in widget-local logical coordinates.
    pub fn set_cursor_rect(&self, x: f32, y: f32, width: f32, height: f32) {
        let notify = {
            let mut inner = self.0.borrow_mut();
            let rect = (x, y, width, height);
            if inner.cursor_rect == Some(rect) {
                None
            } else {
                inner.cursor_rect = Some(rect);
                inner.on_change.clone()
            }
        };
        if let Some(notify) = notify {
            notify();
        }
    }

    pub(crate) fn bind(&self, notify: Rc<dyn Fn()>) {
        self.0.borrow_mut().on_change = Some(notify);
    }

    pub(crate) fn cursor_rect(&self) -> Option<(f32, f32, f32, f32)> {
        self.0.borrow().cursor_rect
    }
}
