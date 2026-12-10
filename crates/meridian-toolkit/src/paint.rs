//! Theme-reactive semantic [`Paint`] tokens resolved from the active surface
//! style, so views automatically follow light and dark schemes, glass, and
//! accent color changes without rebuilding.
//!
//! ```
//! use meridian_toolkit::{paint, prelude::*};
//!
//! let warning: View<()> = label("Connection lost")
//!     .color(paint::ERROR_TEXT)
//!     .background(paint::CARD)
//!     .into();
//! drop(warning);
//! ```

use meridian_style::Tier;

use crate::view::Paint;

/// A window's background, and a dialog's where there is no glass.
pub const WINDOW: Paint = Paint::styled(|style| Paint::Color(style.dialog.background));
/// Foreground ink drawn on [`WINDOW`].
pub const ON_WINDOW: Paint = Paint::styled(|style| Paint::Color(style.dialog.foreground));
/// Border rim around a window or dialog.
pub const WINDOW_RIM: Paint = Paint::styled(|style| Paint::Color(style.dialog.rim));

/// A card's background where there is no glass.
pub const CARD: Paint = Paint::styled(|style| Paint::Color(style.card.background));
/// Foreground ink drawn on [`CARD`].
pub const ON_CARD: Paint = Paint::styled(|style| Paint::Color(style.card.foreground));
/// Border rim around a card.
pub const CARD_RIM: Paint = Paint::styled(|style| Paint::Color(style.card.rim));

/// A window's sidebar background.
pub const SIDEBAR: Paint = Paint::styled(|style| Paint::Color(style.sidebar.background));
/// Foreground ink drawn on [`SIDEBAR`].
pub const ON_SIDEBAR: Paint = Paint::styled(|style| Paint::Color(style.sidebar.foreground));
/// Divider line along a sidebar's inner edge.
pub const SIDEBAR_RIM: Paint = Paint::styled(|style| Paint::Color(style.sidebar.rim));

/// Background fill of card-list rows.
pub const LIST: Paint = Paint::styled(|style| Paint::Color(style.list.background));
/// Foreground ink drawn on [`LIST`].
pub const ON_LIST: Paint = Paint::styled(|style| Paint::Color(style.list.foreground));
/// Hairline separator between adjacent card-list rows.
pub const LIST_SEPARATOR: Paint = Paint::styled(|style| Paint::Color(style.list.separator));

/// Backdrop fill behind shell surfaces where there is no glass.
pub const BACKDROP: Paint = Paint::styled(|style| Paint::Color(style.backdrop.background));

/// Solid accent background fill for selected or suggested elements.
pub const ACCENT: Paint = Paint::styled(|style| Paint::Color(style.accent.background));
/// Contrasting foreground ink drawn on [`ACCENT`].
pub const ON_ACCENT: Paint = Paint::styled(|style| Paint::Color(style.accent.foreground));
/// Accent color tuned for legible text and symbolic icons.
pub const ACCENT_TEXT: Paint = Paint::styled(|style| Paint::Color(style.accent.color));
/// Soft translucent accent tint for washes and selected items.
pub const ACCENT_SOFT: Paint = Paint::styled(|style| Paint::Color(style.accent.soft));

/// Solid destructive background fill for irreversible actions.
pub const DESTRUCTIVE: Paint = Paint::styled(|style| Paint::Color(style.destructive.background));
/// Contrasting foreground ink drawn on [`DESTRUCTIVE`].
pub const ON_DESTRUCTIVE: Paint = Paint::styled(|style| Paint::Color(style.destructive.foreground));
/// Destructive color tuned for legible text and symbolic icons.
pub const DESTRUCTIVE_TEXT: Paint = Paint::styled(|style| Paint::Color(style.destructive.color));
/// Soft translucent destructive tint for washes and warnings.
pub const DESTRUCTIVE_SOFT: Paint = Paint::styled(|style| Paint::Color(style.destructive.soft));

/// Solid success background fill.
pub const SUCCESS: Paint = Paint::styled(|style| Paint::Color(style.success.background));
/// Contrasting foreground ink drawn on [`SUCCESS`].
pub const ON_SUCCESS: Paint = Paint::styled(|style| Paint::Color(style.success.foreground));
/// Success color tuned for legible text and symbolic icons.
pub const SUCCESS_TEXT: Paint = Paint::styled(|style| Paint::Color(style.success.color));

/// Solid warning background fill.
pub const WARNING: Paint = Paint::styled(|style| Paint::Color(style.warning.background));
/// Contrasting foreground ink drawn on [`WARNING`].
pub const ON_WARNING: Paint = Paint::styled(|style| Paint::Color(style.warning.foreground));
/// Warning color tuned for legible text and symbolic icons.
pub const WARNING_TEXT: Paint = Paint::styled(|style| Paint::Color(style.warning.color));

/// Solid error background fill.
pub const ERROR: Paint = Paint::styled(|style| Paint::Color(style.error.background));
/// Contrasting foreground ink drawn on [`ERROR`].
pub const ON_ERROR: Paint = Paint::styled(|style| Paint::Color(style.error.foreground));
/// Error color tuned for legible text and symbolic icons.
pub const ERROR_TEXT: Paint = Paint::styled(|style| Paint::Color(style.error.color));

/// Resting fill of a plain control on an opaque surface.
pub const CONTROL: Paint = Paint::styled(|style| Paint::Foreground(style.controls(false).fill));
/// Hovered fill of a plain control on an opaque surface.
pub const CONTROL_HOVER: Paint =
    Paint::styled(|style| Paint::Foreground(style.controls(false).hover));
/// Pressed fill of a plain control on an opaque surface.
pub const CONTROL_PRESSED: Paint =
    Paint::styled(|style| Paint::Foreground(style.controls(false).pressed));

/// Resting fill of a control on glass, letting the backdrop show through.
pub const GLASS_CONTROL: Paint =
    Paint::styled(|style| Paint::Foreground(style.controls(style.glass).fill));
/// Hovered fill of a control on glass.
pub const GLASS_CONTROL_HOVER: Paint =
    Paint::styled(|style| Paint::Foreground(style.controls(style.glass).hover));
/// Pressed fill of a control on glass.
pub const GLASS_CONTROL_PRESSED: Paint =
    Paint::styled(|style| Paint::Foreground(style.controls(style.glass).pressed));

/// Hover fill for a generic list row.
pub const ROW_HOVER: Paint = Paint::styled(|style| Paint::Foreground(style.row_hover()));
/// Hover fill for an interactive card-list row.
pub const LIST_ROW_HOVER: Paint = Paint::styled(|style| Paint::Foreground(style.list_row().hover));
/// Pressed fill for an interactive card-list row.
pub const LIST_ROW_PRESSED: Paint =
    Paint::styled(|style| Paint::Foreground(style.list_row().pressed));

/// Knob fill for switches and sliders.
pub const KNOB: Paint = Paint::styled(|style| Paint::Color(style.knob()));

/// Rim color of an inset well.
pub const INSET_RIM: Paint = Paint::styled(|style| Paint::Color(style.inset().rim));

/// Background highlight behind selected text.
pub const SELECTION: Paint = Paint::styled(|style| Paint::Color(style.selection()));

/// Accent tint for a glass card, falling back to [`ACCENT`] when glass is off.
pub const GLASS_ACCENT: Paint = Paint::styled(|style| {
    Paint::Color(if style.glass {
        style.glass(Tier::Card).accent
    } else {
        style.accent.background
    })
});
/// Destructive tint for a glass card, falling back to [`DESTRUCTIVE`] when glass is off.
pub const GLASS_DESTRUCTIVE: Paint = Paint::styled(|style| {
    Paint::Color(if style.glass {
        style.glass(Tier::Card).destructive
    } else {
        style.destructive.background
    })
});
