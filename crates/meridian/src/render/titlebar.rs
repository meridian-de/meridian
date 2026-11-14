//! The titlebar's shapes, painted by the GPU at the output's resolution:
//! the bar, its top corners and its buttons, whose icons come from the icon
//! theme and are colored there too.

use meridian_style::window_buttons::CIRCLE;
use meridian_vulkan::Texture;

use super::{OutputElement, rounded::unit_space};
use crate::{
    geometry::{Logical, Physical, Rectangle, Scale, Size, Transform},
    renderer::programs::{symbolic, titlebar},
    scene::{Draw, Element, Id, Input, Sampled},
    titlebar::{Paint, SYMBOL},
};

/// The size symbolic icons are drawn at, in logical pixels.
pub const ICON_SIZE: f64 = 16.0;

/// A titlebar laid out `bar` wide and high, drawn over `area`, relative to
/// an output at `scale`, in `paint`; `glyphs` say which buttons, close,
/// maximize and minimize, have no icon from the theme and get a glyph of
/// the shader's own.
pub fn titlebar(
    id: Id,
    (area, scale): (Rectangle<f64, Logical>, Scale<f64>),
    bar: Size<f64, Logical>,
    paint: &Paint,
    glyphs: [bool; 3],
    alpha: f32,
) -> OutputElement {
    let dst: Rectangle<i32, Physical> = area.to_physical_precise_round(scale);
    let pixel = (bar.w / f64::from(dst.size.w.max(1))) as f32;
    let center = |button: Option<f32>| button.unwrap_or(-1.0);
    let params = titlebar::Params {
        bar_size: [bar.w as f32, bar.h as f32],
        pixel,
        radius: paint.radius,
        background: paint.background,
        close: center(paint.close),
        maximize: center(paint.maximize),
        minimize: center(paint.minimize),
        maximized: if paint.maximized { 1.0 } else { 0.0 },
        glyphs: glyphs.map(|glyph| f32::from(u8::from(glyph))),
        circle: CIRCLE,
        symbol: SYMBOL as f32,
        fills: paint.fills,
        rims: paint.rims,
        symbols: paint.symbols,
    };
    let mut element = Element::new(
        id,
        dst,
        Draw::effect(&titlebar::SHADER, &params, unit_space()),
    );
    element.alpha = alpha;
    element
}

/// A symbolic icon in `color`, over `area` relative to an output at
/// `scale`.
pub fn icon(
    id: Id,
    texture: Texture,
    (area, scale): (Rectangle<f64, Logical>, Scale<f64>),
    color: [f32; 4],
    alpha: f32,
) -> OutputElement {
    let (width, height) = texture.size();
    let input = Input::Texture(Sampled {
        image: texture,
        src: Rectangle::from_size((f64::from(width), f64::from(height)).into()),
        transform: Transform::Normal,
        content: None,
    });
    let mut element = Element::new(
        id,
        area.to_physical_precise_round(scale),
        Draw::effect(&symbolic::SHADER, &symbolic::Params { color }, input),
    );
    element.alpha = alpha;
    element
}
