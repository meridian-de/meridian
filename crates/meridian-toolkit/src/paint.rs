//! The style's paints, by what they are for: each is worked out from the
//! style of the surface a view shows on, so that a view painted with one
//! follows light and dark, glass and the accent without being described
//! again.

use meridian_style::Tier;

use crate::view::Paint;

/// A window's background, and a dialog's where there is no glass.
pub const WINDOW: Paint = Paint::styled(|style| Paint::Color(style.dialog.background));
/// What is drawn on a window.
pub const ON_WINDOW: Paint = Paint::styled(|style| Paint::Color(style.dialog.foreground));
/// A window's and a dialog's rim.
pub const WINDOW_RIM: Paint = Paint::styled(|style| Paint::Color(style.dialog.rim));

/// A card's background, as the parts of the desktop are where there is no
/// glass.
pub const CARD: Paint = Paint::styled(|style| Paint::Color(style.card.background));
pub const ON_CARD: Paint = Paint::styled(|style| Paint::Color(style.card.foreground));
pub const CARD_RIM: Paint = Paint::styled(|style| Paint::Color(style.card.rim));

/// A window's sidebar.
pub const SIDEBAR: Paint = Paint::styled(|style| Paint::Color(style.sidebar.background));
pub const ON_SIDEBAR: Paint = Paint::styled(|style| Paint::Color(style.sidebar.foreground));
/// The line along a sidebar's side.
pub const SIDEBAR_RIM: Paint = Paint::styled(|style| Paint::Color(style.sidebar.rim));

/// A card list's rows, and the line between two.
pub const LIST: Paint = Paint::styled(|style| Paint::Color(style.list.background));
pub const ON_LIST: Paint = Paint::styled(|style| Paint::Color(style.list.foreground));
pub const LIST_SEPARATOR: Paint = Paint::styled(|style| Paint::Color(style.list.separator));

/// Behind the desktop's parts where there is no glass.
pub const BACKDROP: Paint = Paint::styled(|style| Paint::Color(style.backdrop.background));

/// The accent filling what is chosen or suggested, what is drawn on it,
/// and the accent as it reads on its own, for text and symbols.
pub const ACCENT: Paint = Paint::styled(|style| Paint::Color(style.accent.background));
pub const ON_ACCENT: Paint = Paint::styled(|style| Paint::Color(style.accent.foreground));
pub const ACCENT_TEXT: Paint = Paint::styled(|style| Paint::Color(style.accent.color));
pub const ACCENT_SOFT: Paint = Paint::styled(|style| Paint::Color(style.accent.soft));

/// What destroys what it is for.
pub const DESTRUCTIVE: Paint = Paint::styled(|style| Paint::Color(style.destructive.background));
pub const ON_DESTRUCTIVE: Paint = Paint::styled(|style| Paint::Color(style.destructive.foreground));
pub const DESTRUCTIVE_TEXT: Paint = Paint::styled(|style| Paint::Color(style.destructive.color));
pub const DESTRUCTIVE_SOFT: Paint =
    Paint::styled(|style| Paint::Color(style.destructive.soft));

/// What went well.
pub const SUCCESS: Paint = Paint::styled(|style| Paint::Color(style.success.background));
pub const ON_SUCCESS: Paint = Paint::styled(|style| Paint::Color(style.success.foreground));
pub const SUCCESS_TEXT: Paint = Paint::styled(|style| Paint::Color(style.success.color));

/// What to look out for.
pub const WARNING: Paint = Paint::styled(|style| Paint::Color(style.warning.background));
pub const ON_WARNING: Paint = Paint::styled(|style| Paint::Color(style.warning.foreground));
pub const WARNING_TEXT: Paint = Paint::styled(|style| Paint::Color(style.warning.color));

/// What went wrong.
pub const ERROR: Paint = Paint::styled(|style| Paint::Color(style.error.background));
pub const ON_ERROR: Paint = Paint::styled(|style| Paint::Color(style.error.foreground));
pub const ERROR_TEXT: Paint = Paint::styled(|style| Paint::Color(style.error.color));

/// A control's fill, under the pointer, and pressed, as shares of the
/// color drawn on it.
pub const CONTROL: Paint = Paint::styled(|style| Paint::Foreground(style.controls(false).fill));
pub const CONTROL_HOVER: Paint =
    Paint::styled(|style| Paint::Foreground(style.controls(false).hover));
pub const CONTROL_PRESSED: Paint =
    Paint::styled(|style| Paint::Foreground(style.controls(false).pressed));

/// The same of a control on glass, lighter where the style has glass for
/// the glass to show through.
pub const GLASS_CONTROL: Paint =
    Paint::styled(|style| Paint::Foreground(style.controls(style.glass).fill));
pub const GLASS_CONTROL_HOVER: Paint =
    Paint::styled(|style| Paint::Foreground(style.controls(style.glass).hover));
pub const GLASS_CONTROL_PRESSED: Paint =
    Paint::styled(|style| Paint::Foreground(style.controls(style.glass).pressed));

/// A row of a list under the pointer.
pub const ROW_HOVER: Paint = Paint::styled(|style| Paint::Foreground(style.row_hover()));
/// A row of a card list that does something, under the pointer and
/// pressed.
pub const LIST_ROW_HOVER: Paint = Paint::styled(|style| Paint::Foreground(style.list_row().hover));
pub const LIST_ROW_PRESSED: Paint =
    Paint::styled(|style| Paint::Foreground(style.list_row().pressed));

/// A switch's and a slider's knob.
pub const KNOB: Paint = Paint::styled(|style| Paint::Color(style.knob()));

/// The rim of a well set into what is around it.
pub const INSET_RIM: Paint = Paint::styled(|style| Paint::Color(style.inset().rim));

/// What selected text is drawn over.
pub const SELECTION: Paint = Paint::styled(|style| Paint::Color(style.selection()));

/// The accent and the destructive color tinting a card's glass, or
/// filling plainly where there is no glass.
pub const GLASS_ACCENT: Paint = Paint::styled(|style| {
    Paint::Color(if style.glass {
        style.glass(Tier::Card).accent
    } else {
        style.accent.background
    })
});
pub const GLASS_DESTRUCTIVE: Paint = Paint::styled(|style| {
    Paint::Color(if style.glass {
        style.glass(Tier::Card).destructive
    } else {
        style.destructive.background
    })
});
