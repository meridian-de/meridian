//! The wallpaper, painted on the GPU once for each output's size and place
//! and drawn from there until any of it changes.

use std::{cell::RefCell, sync::Arc};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, Frame, ImportMem, Offscreen, Renderer, Texture,
            element::{Id, Kind, texture::TextureRenderElement},
        },
    },
    output::Output,
    utils::{Buffer, Logical, Physical, Rectangle, Size, Transform},
};

use super::glass::GlassShaders;
use crate::{
    renderer::{
        GpuRenderer, GpuTexture, Program, RenderError, program,
        programs::{premultiply, wallpaper_colors, wallpaper_picture},
    },
    settings::{Placement, Shading, Wallpaper},
    wallpaper::Picture,
};

#[derive(Debug)]
pub struct WallpaperShaders {
    colors: Program<wallpaper_colors::Params>,
    premultiply: Program<premultiply::Params>,
    picture: Program<wallpaper_picture::Params>,
    uploaded: RefCell<Option<(Arc<Picture>, GpuTexture)>>,
}

impl WallpaperShaders {
    /// # Errors
    /// When the GPU driver refuses a shader.
    pub fn compile(renderer: &mut GpuRenderer) -> Result<Self, RenderError> {
        Ok(Self {
            colors: program!(renderer, wallpaper_colors)?,
            premultiply: program!(renderer, premultiply)?,
            picture: program!(renderer, wallpaper_picture)?,
            uploaded: RefCell::new(None),
        })
    }

    fn texture(
        &self,
        renderer: &mut GpuRenderer,
        picture: &Arc<Picture>,
    ) -> Result<GpuTexture, RenderError> {
        if let Some((uploaded, texture)) = &*self.uploaded.borrow()
            && Arc::ptr_eq(uploaded, picture)
        {
            return Ok(texture.clone());
        }
        let size: Size<i32, Buffer> = (picture.width, picture.height).into();
        let straight = renderer.import_memory(&picture.pixels, Fourcc::Abgr8888, size, false)?;
        let mut texture: GpuTexture = renderer.create_buffer(Fourcc::Abgr8888, size)?;
        {
            let whole = Rectangle::from_size((size.w, size.h).into());
            let mut target = renderer.bind(&mut texture)?;
            let mut frame = renderer.render(&mut target, whole.size, Transform::Normal)?;
            frame.render_texture_with(
                &straight,
                Rectangle::from_size(size.to_f64()),
                whole,
                &[Rectangle::from_size(whole.size)],
                &[],
                Transform::Normal,
                1.0,
                &self.premultiply,
                &premultiply::Params {},
            )?;
            let _ = frame.finish()?;
        }
        *self.uploaded.borrow_mut() = Some((picture.clone(), texture.clone()));
        Ok(texture)
    }
}

#[derive(Debug)]
struct Painted {
    wallpaper: Wallpaper,
    picture: Option<Arc<Picture>>,
    area: Rectangle<i32, Logical>,
    bounds: Rectangle<i32, Logical>,
    size: Size<i32, Physical>,
}

impl PartialEq for Painted {
    fn eq(&self, other: &Self) -> bool {
        let same_picture = match (&self.picture, &other.picture) {
            (Some(one), Some(other)) => Arc::ptr_eq(one, other),
            (one, other) => one.is_none() && other.is_none(),
        };
        same_picture
            && self.wallpaper == other.wallpaper
            && self.area == other.area
            && self.bounds == other.bounds
            && self.size == other.size
    }
}

#[derive(Debug, Default)]
struct Drawn {
    now: Option<(Painted, Id, GpuTexture)>,
    before: Option<(Id, GpuTexture)>,
    backing: Option<Kept>,
}

type Kept = (Vec<Id>, Option<(Id, GpuTexture)>);

/// An output's wallpaper as the overview shows it.
pub struct Backing {
    /// For the wallpaper in each card, new whenever it is painted again.
    pub cards: Vec<Id>,
    pub texture: GpuTexture,
    /// Blurred, for behind the cards, when asked for.
    pub frosted: Option<(Id, GpuTexture)>,
}

fn refresh(
    renderer: &mut GpuRenderer,
    shaders: &WallpaperShaders,
    drawn: &mut Drawn,
    painted: Painted,
) -> Result<(), RenderError> {
    if drawn.now.as_ref().is_none_or(|(now, _, _)| *now != painted) {
        let texture = paint(renderer, shaders, &painted)?;
        // A new id, for the whole output to be drawn again.
        let before = drawn.now.replace((painted, Id::new(), texture));
        drawn.before = before.map(|(_, id, texture)| (id, texture));
        drawn.backing = None;
    } else {
        shaders.uploaded.borrow_mut().take();
    }
    Ok(())
}

fn painted(
    output: &Output,
    wallpaper: &Wallpaper,
    picture: Option<&Arc<Picture>>,
    bounds: Rectangle<i32, Logical>,
) -> Option<Painted> {
    Some(Painted {
        wallpaper: wallpaper.clone(),
        picture: picture.cloned(),
        area: crate::shell::output_area(output),
        bounds,
        size: output.current_mode()?.size,
    })
}

fn drawn_of(output: &Output) -> &RefCell<Drawn> {
    output
        .user_data()
        .insert_if_missing(RefCell::<Drawn>::default);
    output
        .user_data()
        .get::<RefCell<Drawn>>()
        .expect("inserted above")
}

/// An output's wallpaper as painted for its size and place in a layout
/// spanning `bounds`, and over it, while `fading` is some, the wallpaper
/// as it was that much.
pub fn elements(
    renderer: &mut GpuRenderer,
    shaders: &WallpaperShaders,
    output: &Output,
    wallpaper: &Wallpaper,
    picture: Option<&Arc<Picture>>,
    bounds: Rectangle<i32, Logical>,
    fading: Option<f32>,
) -> Result<Vec<TextureRenderElement<GpuTexture>>, RenderError> {
    let Some(painted) = painted(output, wallpaper, picture, bounds) else {
        return Ok(Vec::new());
    };
    let area = painted.area;
    let mut drawn = drawn_of(output).borrow_mut();
    refresh(renderer, shaders, &mut drawn, painted)?;
    if fading.is_none() {
        drawn.before = None;
    }
    let element = |id: &Id, texture: &GpuTexture, alpha: Option<f32>| {
        TextureRenderElement::from_static_texture(
            id.clone(),
            renderer.context_id(),
            (0.0, 0.0),
            texture.clone(),
            1,
            Transform::Normal,
            alpha,
            Some(super::whole(texture)),
            Some(area.size),
            alpha
                .is_none()
                .then(|| vec![Rectangle::from_size(texture.size())]),
            Kind::Unspecified,
        )
    };
    let before = drawn
        .before
        .as_ref()
        .zip(fading)
        .map(|((id, texture), alpha)| element(id, texture, Some(alpha)));
    let now = drawn
        .now
        .as_ref()
        .map(|(_, id, texture)| element(id, texture, None));
    Ok(before.into_iter().chain(now).collect())
}

/// An output's wallpaper for the overview, for `cards` cards, blurred as
/// well when `frost` is some; kept until the wallpaper is painted again.
///
/// # Errors
/// When the GPU refuses to paint or blur it.
#[expect(
    clippy::too_many_arguments,
    reason = "the renderer, the shaders and the picture with its fit"
)]
pub fn backing(
    renderer: &mut GpuRenderer,
    shaders: &WallpaperShaders,
    frost: Option<&GlassShaders>,
    output: &Output,
    wallpaper: &Wallpaper,
    picture: Option<&Arc<Picture>>,
    bounds: Rectangle<i32, Logical>,
    cards: usize,
) -> Result<Option<Backing>, RenderError> {
    let Some(painted) = painted(output, wallpaper, picture, bounds) else {
        return Ok(None);
    };
    let mut drawn = drawn_of(output).borrow_mut();
    refresh(renderer, shaders, &mut drawn, painted)?;
    let Some(texture) = drawn.now.as_ref().map(|(_, _, texture)| texture.clone()) else {
        return Ok(None);
    };
    let (ids, blurred) = drawn.backing.get_or_insert_with(|| (Vec::new(), None));
    ids.resize_with(cards.max(ids.len()), Id::new);
    if blurred.is_none()
        && let Some(glass) = frost
    {
        *blurred = Some((Id::new(), super::glass::frosted(renderer, glass, &texture)?));
    }
    if frost.is_none() {
        *blurred = None;
    }
    Ok(Some(Backing {
        cards: ids.clone(),
        texture,
        frosted: blurred.clone(),
    }))
}

fn paint(
    renderer: &mut GpuRenderer,
    shaders: &WallpaperShaders,
    painted: &Painted,
) -> Result<GpuTexture, RenderError> {
    let Painted {
        wallpaper,
        picture,
        area,
        bounds,
        size,
    } = painted;
    let size: Size<i32, Physical> = (size.w.max(1), size.h.max(1)).into();
    let picture = picture
        .as_ref()
        .map(|picture| shaders.texture(renderer, picture))
        .transpose()?;
    let mut canvas: GpuTexture =
        renderer.create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())?;
    let whole = Rectangle::from_size(size);
    let mut target = renderer.bind(&mut canvas)?;
    let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
    let color = |[r, g, b, _]: [f32; 4]| Color32F::new(r, g, b, 1.0);
    match wallpaper.shading {
        Shading::Solid => frame.clear(color(wallpaper.primary), &[whole])?,
        shading => frame.render_shape(
            &shaders.colors,
            Rectangle::from_size((f64::from(size.w), f64::from(size.h)).into()),
            whole,
            (size.w, size.h).into(),
            None,
            1.0,
            &wallpaper_colors::Params {
                primary: color(wallpaper.primary).components(),
                secondary: color(wallpaper.secondary).components(),
                vertical: if shading == Shading::Vertical {
                    1.0
                } else {
                    0.0
                },
            },
        )?,
    }
    if let Some(texture) = picture {
        let scale = (
            f64::from(size.w) / f64::from(area.size.w.max(1)),
            f64::from(size.h) / f64::from(area.size.h.max(1)),
        );
        // For a spanned picture, the whole layout as this output sees it.
        let target = if wallpaper.placement == Placement::Spanned {
            Rectangle::new(
                (
                    f64::from(bounds.loc.x - area.loc.x) * scale.0,
                    f64::from(bounds.loc.y - area.loc.y) * scale.1,
                )
                    .into(),
                (
                    f64::from(bounds.size.w) * scale.0,
                    f64::from(bounds.size.h) * scale.1,
                )
                    .into(),
            )
        } else {
            whole.to_f64()
        };
        let (src, dest) = placed(wallpaper.placement, texture.size(), target);
        let dest: Rectangle<i32, Physical> = dest.to_i32_round();
        let texel = [1.0 / texture.size().w as f32, 1.0 / texture.size().h as f32];
        let footprint = [
            (src.size.w / f64::from(dest.size.w.max(1))) as f32,
            (src.size.h / f64::from(dest.size.h.max(1))) as f32,
        ];
        let tiled = if wallpaper.placement == Placement::Tiled {
            1.0
        } else {
            0.0
        };
        frame.render_texture_with(
            &texture,
            src,
            dest,
            &[Rectangle::from_size(dest.size)],
            &[],
            Transform::Normal,
            1.0,
            &shaders.picture,
            &wallpaper_picture::Params {
                texel,
                footprint,
                tiled,
            },
        )?;
    }
    let _ = frame.finish()?;
    drop(target);
    Ok(canvas)
}

fn placed(
    placement: Placement,
    size: Size<i32, Buffer>,
    target: Rectangle<f64, Physical>,
) -> (Rectangle<f64, Buffer>, Rectangle<f64, Physical>) {
    let (width, height) = (f64::from(size.w), f64::from(size.h));
    let fit = (target.size.w / width, target.size.h / height);
    let (scale_x, scale_y) = match placement {
        Placement::Scaled => (fit.0.min(fit.1), fit.0.min(fit.1)),
        Placement::Zoomed | Placement::Spanned => (fit.0.max(fit.1), fit.0.max(fit.1)),
        Placement::Stretched => fit,
        Placement::None | Placement::Tiled | Placement::Centered => (1.0, 1.0),
    };
    if placement == Placement::Tiled {
        // Tiles start at the output's corner, as many as cover the target.
        let src = Rectangle::new(
            (target.loc.x, target.loc.y).into(),
            (target.size.w, target.size.h).into(),
        );
        return (src, target);
    }
    let drawn: Size<f64, Physical> = (width * scale_x, height * scale_y).into();
    let dest = Rectangle::new(
        (
            target.loc.x + (target.size.w - drawn.w) / 2.0,
            target.loc.y + (target.size.h - drawn.h) / 2.0,
        )
            .into(),
        drawn,
    );
    (Rectangle::from_size(size.to_f64()), dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(width: f64, height: f64) -> Rectangle<f64, Physical> {
        Rectangle::from_size((width, height).into())
    }

    #[test]
    fn a_zoomed_picture_covers_the_output_and_stays_centred() {
        let (src, dest) = placed(Placement::Zoomed, (100, 50).into(), target(400.0, 400.0));
        assert_eq!(src, Rectangle::from_size((100.0, 50.0).into()));
        assert_eq!(
            dest,
            Rectangle::new((-200.0, 0.0).into(), (800.0, 400.0).into())
        );
    }

    #[test]
    fn a_scaled_picture_fits_inside_the_output() {
        let (_, dest) = placed(Placement::Scaled, (100, 50).into(), target(400.0, 400.0));
        assert_eq!(
            dest,
            Rectangle::new((0.0, 100.0).into(), (400.0, 200.0).into())
        );
    }

    #[test]
    fn tiles_repeat_from_the_corner_at_their_own_size() {
        let (src, dest) = placed(Placement::Tiled, (100, 50).into(), target(400.0, 300.0));
        assert_eq!(src, Rectangle::from_size((400.0, 300.0).into()));
        assert_eq!(dest, target(400.0, 300.0));
    }
}
