//! The titlebar's shapes, painted by the GPU at the output's resolution:
//! the bar, its top corners and its buttons, whose icons come from the icon
//! theme and are colored there too.

use std::{cell::RefCell, collections::HashMap, path::Path};

use gdk_pixbuf::Pixbuf;
use meridian_vulkan::{Renderer, Texture};
use smithay::{
    backend::allocator::Fourcc,
    utils::{Logical, Physical, Rectangle, Scale, Size, Transform},
};
use tracing::warn;

use super::{OutputElement, rounded::unit_space};
use crate::{
    icons::IconTheme,
    renderer::programs::{symbolic, titlebar},
    scene::{Draw, Element, Id, Input, Sampled},
    titlebar::Paint,
};

/// The size symbolic icons are drawn at, in logical pixels.
pub const ICON_SIZE: f64 = 16.0;

/// The icons of the theme last asked for, each on the GPU once it was.
#[derive(Debug, Default)]
pub struct ButtonIcons {
    icons: RefCell<Loaded>,
}

#[derive(Debug, Default)]
struct Loaded {
    theme: Option<(String, IconTheme)>,
    textures: HashMap<(&'static str, u32), Option<Texture>>,
}

impl ButtonIcons {
    /// The icon `name` of `theme`, `pixels` square, if the theme has it.
    pub fn icon(
        &self,
        renderer: &mut Renderer,
        theme: &str,
        name: &'static str,
        pixels: u32,
    ) -> Option<Texture> {
        let mut icons = self.icons.borrow_mut();
        if icons
            .theme
            .as_ref()
            .is_none_or(|(loaded, _)| loaded != theme)
        {
            icons.theme = Some((theme.to_owned(), IconTheme::load(theme)));
            icons.textures.clear();
        }
        let Loaded { theme, textures } = &mut *icons;
        let (_, found) = theme.as_ref()?;
        textures
            .entry((name, pixels))
            .or_insert_with(|| {
                let scale = pixels.div_ceil(ICON_SIZE as u32).max(1);
                let file = found.find(name, ICON_SIZE as u32, scale)?;
                upload(renderer, &file, pixels)
                    .inspect_err(|error| warn!("icon {}: {error:#}", file.display()))
                    .ok()
            })
            .clone()
    }
}

fn upload(renderer: &mut Renderer, file: &Path, pixels: u32) -> anyhow::Result<Texture> {
    let side = i32::try_from(pixels)?;
    let pixbuf = Pixbuf::from_file_at_scale(file, side, side, false)?;
    anyhow::ensure!(
        pixbuf.has_alpha(),
        "no alpha channel to take its shape from"
    );
    let (width, height) = (pixbuf.width(), pixbuf.height());
    let rowstride = usize::try_from(pixbuf.rowstride())?;
    let row_length = usize::try_from(width)? * usize::try_from(pixbuf.n_channels())?;
    let bytes = pixbuf.read_pixel_bytes();
    // The last row can stop short of the stride.
    let pixels: Vec<u8> = bytes
        .chunks(rowstride.max(1))
        .flat_map(|row| &row[..row_length.min(row.len())])
        .copied()
        .collect();
    Ok(renderer.import_memory(
        &pixels,
        Fourcc::Abgr8888 as u32,
        (u32::try_from(width)?, u32::try_from(height)?),
        row_length,
        false,
    )?)
}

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
        foreground: paint.foreground,
        close: center(paint.close),
        maximize: center(paint.maximize),
        minimize: center(paint.minimize),
        maximized: if paint.maximized { 1.0 } else { 0.0 },
        glyphs: glyphs.map(|glyph| f32::from(u8::from(glyph))),
        discs: paint.discs,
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
