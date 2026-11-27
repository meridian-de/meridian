//! The window's own buttons: small round ones in a row, each showing its
//! symbol dimly until the pointer is over it.

use crate::i18n::tr;
use meridian_motion::Spring;
use meridian_style::window_buttons::{AT_REST, FILL, REACH_ACROSS, RIM, ROW, SYMBOL, UNFOCUSED};
pub(crate) use meridian_style::window_buttons::{CIRCLE, SPACING};

use crate::Widget;
use crate::paint;
use crate::preferences::WindowButton;
use crate::surface::WindowState;
use crate::view::{
    Align, Insets, Paint, Sink, View, WidgetAccess, WidgetInput, WidgetLayout, WidgetLook,
    WidgetMotion, WindowControl, icon, row,
};

/// The window's `buttons` in a row as the session orders them, closing it
/// telling `close`. Maximize shows restoring while the window is
/// maximized, and is left out where the compositor offers no maximizing.
#[track_caller]
pub fn window_buttons<M: Clone>(
    buttons: &[WindowButton],
    state: WindowState,
    close: &M,
) -> View<M> {
    window_buttons_sink(buttons, state, &Sink::Tell(close.clone()))
}

#[track_caller]
pub(crate) fn window_buttons_sink<M: Clone>(
    buttons: &[WindowButton],
    state: WindowState,
    close: &Sink<M>,
) -> View<M> {
    let shown = buttons
        .iter()
        .filter(|&&button| button != WindowButton::Maximize || !state.no_maximize);
    let at_rest = if state.active { AT_REST } else { UNFOCUSED };
    let circles = shown.map(|&button| {
        let (name, called) = match button {
            WindowButton::Minimize => ("window-minimize-symbolic", tr!("minimize")),
            WindowButton::Maximize if state.maximized => {
                ("window-restore-symbolic", tr!("restore"))
            }
            WindowButton::Maximize => ("window-maximize-symbolic", tr!("maximize")),
            WindowButton::Close => ("window-close-symbolic", tr!("close")),
        };
        let circle = circle(name, called, at_rest);
        match button {
            WindowButton::Minimize => circle.on_press_window(WindowControl::Minimize),
            WindowButton::Maximize => circle.on_press_window(WindowControl::Maximize),
            WindowButton::Close => closing(circle, close.clone()),
        }
    });
    row(circles)
        .spacing(SPACING)
        .input_overflow()
        .min_size(0.0, ROW)
        .into()
}

#[track_caller]
pub(crate) fn close_button_sink<M: Clone>(close: Sink<M>) -> View<M> {
    closing(
        circle("window-close-symbolic", tr!("close"), AT_REST),
        close,
    )
}

#[track_caller]
fn circle<M>(name: &'static str, called: String, at_rest: f32) -> View<M> {
    crate::overlay![icon(name, SYMBOL).align(Align::Center, Align::Center)]
        .min_size(CIRCLE, CIRCLE)
        .radius(CIRCLE / 2.0)
        .foreground(Paint::Foreground(at_rest))
        .hover_foreground(Paint::Foreground(1.0))
        .background(Paint::Foreground(FILL))
        .border(1.0, Paint::Foreground(RIM))
        .color_transition(Spring::QUICK)
        .press_scale()
        .hit_slop(Insets {
            top: (ROW - CIRCLE) / 2.0,
            right: REACH_ACROSS,
            bottom: (ROW - CIRCLE) / 2.0,
            left: REACH_ACROSS,
        })
        .accessible_name(called)
        .align(Align::Center, Align::Center)
        .key(name)
        .into()
}

fn closing<M: Clone>(circle: View<M>, close: Sink<M>) -> View<M> {
    close.attach_press(
        circle
            .hover_background(paint::DESTRUCTIVE)
            .pressed_background(paint::DESTRUCTIVE)
            .hover_foreground(paint::ON_DESTRUCTIVE),
    )
}
