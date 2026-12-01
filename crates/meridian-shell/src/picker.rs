//! What the clipboard history, the emoji picker and the color picked share:
//! a layer over all of a display, taking every key, with a card on it that
//! opens with a corner at the pointer and closes on a press anywhere else.
//! The card is there at once, and fades out as one with what is on it.

use meridian_toolkit::{
    Align, Anchor, Component, Insets, KeyboardInteractivity, Keysym, Layer, LayerOptions, Running,
    Spring, Surface, View, WidgetInput, WidgetLayout, WidgetLook, WidgetMaterial, layer, overlay,
    style::Tier,
};

use crate::session;

const EDGE: f32 = 12.0;
const MARGIN: f32 = 8.0;
const PADDING: f32 = 12.0;
const RADIUS: f32 = 18.5;
const ROW_RADIUS: f32 = 10.0;
const ROW_ENDS: f32 = 10.0;
const ROW_SIDES: f32 = 12.0;
const ROW_GAP: f32 = 2.0;

/// The display a picker opens on and the point on it, as far as known.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct At {
    pub output: Option<String>,
    pub point: Option<(i32, i32)>,
}

/// Where the pointer is, as meridian says.
pub async fn pointer() -> At {
    session::pointer_place().await.map_or_else(
        |_| At::default(),
        |(output, point)| At {
            output: Some(output),
            point,
        },
    )
}

/// Closes a picker card when open, or fetches the pointer location and opens it.
pub fn toggle<C: Component + 'static>(
    app: &Running<C>,
    is_open: impl FnOnce(&C) -> bool,
    close: C::Message,
    open: impl FnOnce(At) -> C::Message + 'static,
) where
    C::Message: 'static,
{
    if app.with(is_open) {
        app.sender().send(close);
        return;
    }
    let sender = app.sender();
    meridian_loop::spawn(async move {
        sender.send(open(pointer().await));
    });
}

/// `content` on a card `width` wide with the room around it for its
/// shadow, wider only where what is on it cannot take less.
pub fn card<M>(width: f32, content: View<M>) -> View<M> {
    overlay![content.margin(Insets::all(PADDING))]
        .min_size(width - 2.0 * MARGIN, 0.0)
        .max_width(width - 2.0 * MARGIN)
        .radius(RADIUS)
        .part(Tier::Card)
        .absorbs_presses()
        .margin(Insets::all(MARGIN))
        .into()
}

/// A row of a list on a card, in the accent while `chosen`.
pub fn row<M>(content: View<M>, chosen: bool) -> View<M> {
    overlay![content.margin(Insets {
        top: ROW_ENDS,
        right: ROW_SIDES,
        bottom: ROW_ENDS,
        left: ROW_SIDES,
    })]
    .radius(ROW_RADIUS)
    .list_item(chosen)
    .margin(Insets {
        bottom: ROW_GAP,
        ..Insets::default()
    })
    .into()
}

/// The layer named `namespace` over all of the display `at` names, `card`
/// on it with a corner at its point, or in its middle; a press beside the
/// card or Escape tells `close`. A new `key` is a new layer.
pub fn surface<M: Clone + 'static>(
    namespace: &str,
    key: u64,
    at: &At,
    card: View<M>,
    close: M,
) -> Surface<M> {
    let card = match at.point {
        Some((x, y)) => card.anchor(x as f32, y as f32, EDGE),
        None => card.align(Align::Center, Align::Center),
    };
    let escape = close.clone();
    let under = overlay![card].on_press(close).on_key(move |keystroke| {
        (keystroke.pressed && keystroke.keysym == Keysym::Escape).then(|| escape.clone())
    });
    layer(
        key,
        LayerOptions {
            layer: Layer::Overlay,
            anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
            exclusive_zone: -1,
            keyboard: KeyboardInteractivity::Exclusive,
            output: at.output.clone(),
            namespace: namespace.to_owned(),
            ..LayerOptions::default()
        },
        under,
    )
    .fading_out(Spring::SWIFT)
}
