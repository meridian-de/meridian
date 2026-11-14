//! The window's own buttons: small round ones in a row, each showing its
//! symbol dimly until the pointer is over it.

use crate::Widget;
use crate::i18n::gettext;
use crate::paint;
use crate::preferences::WindowButton;
use crate::surface::WindowState;
use crate::view::{Align, Paint, Sides, View, WindowControl, icon, row};

pub(crate) const CIRCLE: f32 = 14.0;
pub(crate) const SYMBOL: f32 = 8.0;
pub(crate) const SPACING: f32 = 9.0;
pub(crate) const REACH_ACROSS: f32 = SPACING / 2.0;
pub(crate) const ROW: f32 = 28.0;
pub(crate) const AT_REST: f32 = 0.55;
pub(crate) const UNFOCUSED: f32 = 0.3;
pub(crate) const FILL: f32 = 0.2;
pub(crate) const RIM: f32 = 0.15;

/// The window's `buttons` in a row as the session orders them, closing it
/// telling `close`. Maximize shows restoring while the window is
/// maximized, and is left out where the compositor offers no maximizing.
pub fn window_buttons<M: Clone>(
    buttons: &[WindowButton],
    state: WindowState,
    close: &M,
) -> View<M> {
    let shown = buttons
        .iter()
        .filter(|&&button| button != WindowButton::Maximize || !state.no_maximize);
    let at_rest = if state.active { AT_REST } else { UNFOCUSED };
    let circles = shown.map(|&button| {
        let (name, called) = match button {
            WindowButton::Minimize => ("window-minimize-symbolic", gettext("Minimize")),
            WindowButton::Maximize if state.maximized => {
                ("window-restore-symbolic", gettext("Restore"))
            }
            WindowButton::Maximize => ("window-maximize-symbolic", gettext("Maximize")),
            WindowButton::Close => ("window-close-symbolic", gettext("Close")),
        };
        let circle = crate::overlay![icon(name, SYMBOL).align(Align::Center, Align::Center)]
            .least(CIRCLE, CIRCLE)
            .radius(CIRCLE / 2.0)
            .foreground(Paint::Current(at_rest))
            .hovered_foreground(Paint::Current(1.0))
            .fill(Paint::Current(FILL))
            .border(1.0, Paint::Current(RIM))
            .reach(Sides {
                top: (ROW - CIRCLE) / 2.0,
                right: REACH_ACROSS,
                bottom: (ROW - CIRCLE) / 2.0,
                left: REACH_ACROSS,
            })
            .accessible_name(called)
            .align(Align::Center, Align::Center)
            .key(name);
        match button {
            WindowButton::Minimize => circle.on_press_window(WindowControl::Minimize),
            WindowButton::Maximize => circle.on_press_window(WindowControl::Maximize),
            WindowButton::Close => circle
                .hovered_fill(paint::DESTRUCTIVE)
                .pressed_fill(paint::DESTRUCTIVE)
                .hovered_foreground(paint::ON_DESTRUCTIVE)
                .on_press(close.clone()),
        }
    });
    row(circles)
        .spacing(SPACING)
        .spills()
        .least(0.0, ROW)
        .into()
}
