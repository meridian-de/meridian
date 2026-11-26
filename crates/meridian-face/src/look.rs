//! How the lock screen and the login screen look: white on the backdrop,
//! and the cards and menus on it, frosted lighter.

use meridian_toolkit::{
    Align, BoxShadow, Insets, Spring, View, WidgetLayout, WidgetLook, WidgetMotion,
    canvas::{Color, Point},
    column, empty, overlay,
};

pub use meridian_toolkit::style::LOGIN_BACKDROP as BACKDROP;

pub const WHITE: Color = [1.0; 4];
/// How much of its color text that matters less is drawn in.
pub const DIM: f32 = 0.55;
const CARD_RADIUS: f32 = 18.0;
const CARD_WIDTH: f32 = 320.0;
const ROW_RADIUS: f32 = 12.0;

pub const fn white(alpha: f32) -> Color {
    [1.0, 1.0, 1.0, alpha]
}

/// A shadow `y` below what casts it, `blur` wide, black at `alpha`.
pub fn shadow(y: f32, blur: f32, alpha: f32) -> BoxShadow {
    BoxShadow {
        offset: Point { x: 0.0, y },
        blur,
        spread: 0.0,
        color: [0.0, 0.0, 0.0, alpha],
        inset: false,
    }
}

/// The light along the top edge inside a pill or a card `radius` round,
/// white at `alpha`: put first in an overlay over its fill.
pub fn highlight<M>(radius: f32, alpha: f32) -> View<M> {
    empty().radius(radius).box_shadow(BoxShadow {
        offset: Point { x: 0.0, y: 1.0 },
        blur: 0.0,
        spread: 0.0,
        color: white(alpha),
        inset: true,
    })
}

/// `content` on a frosted card, as what is playing and the notifications
/// waiting show under the date.
pub fn card<M>(content: View<M>) -> View<M> {
    overlay![
        highlight(CARD_RADIUS, 0.18),
        content.margin(Insets {
            top: 10.0,
            right: 12.0,
            bottom: 10.0,
            left: 12.0,
        }),
    ]
    .min_size(CARD_WIDTH + 24.0, 0.0)
    .radius(CARD_RADIUS)
    .background(white(0.12))
    .box_shadow(shadow(8.0, 24.0, 0.16))
    .align(Align::Center, Align::Start)
    .margin(Insets {
        top: 24.0,
        ..Insets::default()
    })
    .into()
}

/// `rows` in a menu on the screen, there at once and fading out as it
/// closes, as the desktop's are.
pub fn menu<M>(rows: Vec<View<M>>) -> View<M> {
    overlay![
        highlight(CARD_RADIUS, 0.18),
        column(rows).margin(Insets::all(6.0)),
    ]
    .radius(CARD_RADIUS)
    .background(white(0.12))
    .box_shadow(shadow(8.0, 24.0, 0.16))
    .animate(Spring::SWIFT)
    .into()
}

/// `content` as a row of a menu, to fill as a flat control.
pub fn menu_row<M>(content: View<M>) -> View<M> {
    overlay![content.margin(Insets {
        top: 6.0,
        right: 12.0,
        bottom: 6.0,
        left: 12.0,
    })]
    .radius(ROW_RADIUS)
    .into()
}
