//! The window's own buttons: small round ones in a row, each showing its
//! symbol dimly until the pointer is over it.

use crate::i18n::tr;
use meridian_motion::Spring;
use meridian_style::Color;
use meridian_style::window_buttons::{AT_REST, FILL, REACH_ACROSS, RIM, ROW, SYMBOL, UNFOCUSED};
pub(crate) use meridian_style::window_buttons::{CIRCLE, SPACING};

const MIN_INK_CONTRAST: f32 = 4.5;
const LIGHT_INK: Color = [1.0; 4];
const DARK_INK: Color = [0.14, 0.14, 0.14, 1.0];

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
    window_buttons_sink(buttons, state, &Sink::Tell(close.clone()), None)
}

#[track_caller]
pub(crate) fn window_buttons_sink<M: Clone>(
    buttons: &[WindowButton],
    state: WindowState,
    close: &Sink<M>,
    backdrop: Option<Color>,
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
    let buttons: View<M> = row(circles)
        .spacing(SPACING)
        .input_overflow()
        .min_size(0.0, ROW)
        .into();
    match backdrop {
        Some(bg) => buttons.styled(move |look, style| {
            look.foreground = contrast_ink_on(bg, style).map(Paint::Color);
        }),
        None => buttons,
    }
}

fn contrast_ink_on(backdrop: Color, style: &meridian_style::Style) -> Option<Color> {
    let alpha = backdrop[3].clamp(0.0, 1.0);
    if alpha <= 0.0 {
        return None;
    }
    let base = style.dialog.background;
    let effective = [
        backdrop[0] * alpha + base[0] * (1.0 - alpha),
        backdrop[1] * alpha + base[1] * (1.0 - alpha),
        backdrop[2] * alpha + base[2] * (1.0 - alpha),
        1.0,
    ];
    let current = meridian_style::contrast_ratio(style.dialog.foreground, effective);
    if current >= MIN_INK_CONTRAST {
        return None;
    }
    let light_ratio = meridian_style::contrast_ratio(LIGHT_INK, effective);
    let dark_ratio = meridian_style::contrast_ratio(DARK_INK, effective);
    let (alternate, best) = if light_ratio >= dark_ratio {
        (LIGHT_INK, light_ratio)
    } else {
        (DARK_INK, dark_ratio)
    };
    (best > current).then_some(alternate)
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
