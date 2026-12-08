//! The wallpaper, painted on the GPU once for each output's size and place
//! and drawn from there until any of it changes.

use std::{cell::RefCell, sync::Arc};

use meridian_kms::drm::buffer::DrmFourcc;
use meridian_vulkan::{Renderer, Texture, VulkanError};

use super::{OutputElement, whole};
use crate::{
    geometry::{Buffer, Logical, Physical, Rectangle, Scale, Size, Transform},
    outputs::Output,
    renderer::{
        self,
        programs::{wallpaper_colors, wallpaper_picture},
    },
    scene::{self, Draw, Element, Id, Input, Sampled},
    settings::{Placement, Shading, Wallpaper},
    user_data::ThreadBound,
    wallpaper::Picture,
};

/// The picture last put on the GPU, and where it is there: kept only while
/// outputs are painted from it, as large as it is, which for a picture of
/// 8K is more than a hundred MiB of graphics memory.
#[derive(Debug, Default)]
pub struct Uploaded(RefCell<Option<(Arc<Picture>, Texture)>>);

impl Uploaded {
    fn texture(
        &self,
        renderer: &mut Renderer,
        picture: &Arc<Picture>,
    ) -> Result<Texture, VulkanError> {
        if let Some((uploaded, texture)) = &*self.0.borrow()
            && Arc::ptr_eq(uploaded, picture)
            && texture.on(renderer.device())
        {
            return Ok(texture.clone());
        }
        let staged = picture
            .staged()
            .filter(|staged| staged.on(renderer.device()))
            .map(|staged| renderer.import_staged(staged, false))
            .and_then(|imported| {
                imported
                    .inspect_err(|error| {
                        if !error.is_device_lost() {
                            tracing::warn!("the wallpaper staged is not taken: {error}");
                        }
                    })
                    .ok()
            });
        let texture = match staged {
            Some(texture) => texture,
            None => renderer.import_memory(
                &picture.pixels,
                DrmFourcc::Abgr8888 as u32,
                picture.size(),
                picture.size().0 as usize * 4,
                false,
            )?,
        };
        *self.0.borrow_mut() = Some((picture.clone(), texture.clone()));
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
            && self.wallpaper.draws_as(&other.wallpaper)
            && self.area == other.area
            && self.bounds == other.bounds
            && self.size == other.size
    }
}

#[derive(Debug, Default)]
struct Drawn {
    now: Option<(Painted, Id, Texture)>,
    before: Option<(Id, Texture)>,
    backing: Option<Kept>,
}

type Kept = (Vec<Id>, Option<(Id, Texture)>);

/// An output's wallpaper as the overview shows it.
pub struct Backing {
    /// For the wallpaper in each card, new whenever it is painted again.
    pub cards: Vec<Id>,
    pub texture: Texture,
    /// Blurred, for behind the cards, when asked for.
    pub frosted: Option<(Id, Texture)>,
}

fn refresh(
    renderer: &mut Renderer,
    uploaded: &Uploaded,
    drawn: &mut Drawn,
    painted: Painted,
) -> Result<(), VulkanError> {
    if drawn
        .now
        .as_ref()
        .is_none_or(|(now, _, texture)| *now != painted || !texture.on(renderer.device()))
    {
        let texture = paint(renderer, uploaded, &painted)?;
        // A new id, for the whole output to be drawn again.
        let before = drawn.now.replace((painted, Id::new(), texture));
        drawn.before = before
            .filter(|(_, _, texture)| texture.on(renderer.device()))
            .map(|(_, id, texture)| (id, texture));
        drawn.backing = None;
    } else {
        uploaded.0.borrow_mut().take();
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
        // The canvas is laid out as the output shows it, turned or not.
        size: output
            .current_transform()
            .transform_size(output.current_mode()?.size),
    })
}

fn drawn_of(output: &Output) -> &RefCell<Drawn> {
    output
        .user_data()
        .get_or_insert(|| ThreadBound::new(RefCell::<Drawn>::default()))
}

/// Drops all cached wallpaper textures painted for `output`.
pub fn forget(output: &Output) {
    if let Some(drawn) = output.user_data().get::<ThreadBound<RefCell<Drawn>>>() {
        *drawn.borrow_mut() = Drawn::default();
    }
}

/// Whether `output` needs an idle frosted-wallpaper step under `frost`.
pub fn needs_frosted(renderer: &Renderer, output: &Output, frost: bool) -> bool {
    let Some(drawn) = output.user_data().get::<ThreadBound<RefCell<Drawn>>>() else {
        return false;
    };
    let drawn = drawn.borrow();
    if !frost {
        return drawn
            .backing
            .as_ref()
            .is_some_and(|(_, blurred)| blurred.is_some());
    }
    let painted = drawn
        .now
        .as_ref()
        .is_some_and(|(_, _, texture)| texture.on(renderer.device()));
    painted
        && drawn
            .backing
            .as_ref()
            .is_none_or(|(_, blurred)| blurred.is_none())
}

/// Precomputes the blurred overview wallpaper for `output` when `frost` is on
/// and its wallpaper is already painted on `renderer`'s device, or clears any
/// cached blur when `frost` is off. Returns whether a blur pass was recorded.
///
/// # Errors
/// When the GPU refuses to blur the wallpaper.
pub fn warm_frosted(
    renderer: &mut Renderer,
    output: &Output,
    frost: bool,
) -> Result<bool, VulkanError> {
    let mut drawn = drawn_of(output).borrow_mut();
    if !frost {
        if let Some((_, blurred)) = &mut drawn.backing {
            *blurred = None;
        }
        return Ok(false);
    }
    let Some(texture) = drawn
        .now
        .as_ref()
        .map(|(_, _, texture)| texture)
        .filter(|texture| texture.on(renderer.device()))
        .cloned()
    else {
        return Ok(false);
    };
    let (_, blurred) = drawn.backing.get_or_insert_with(|| (Vec::new(), None));
    if blurred.is_some() {
        return Ok(false);
    }
    *blurred = Some((Id::new(), super::glass::frosted(renderer, &texture)?));
    Ok(true)
}

/// An output's wallpaper as painted for its size and place in a layout
/// spanning `bounds`, shown at `scale`, and over it, while `fading` is
/// some, the wallpaper as it was that much.
#[expect(
    clippy::too_many_arguments,
    reason = "the renderer, the output and the wallpaper with its fade"
)]
pub fn elements(
    renderer: &mut Renderer,
    uploaded: &Uploaded,
    output: &Output,
    scale: Scale<f64>,
    wallpaper: &Wallpaper,
    picture: Option<&Arc<Picture>>,
    bounds: Rectangle<i32, Logical>,
    fading: Option<f32>,
) -> Result<Vec<OutputElement>, VulkanError> {
    let Some(painted) = painted(output, wallpaper, picture, bounds) else {
        return Ok(Vec::new());
    };
    let geometry =
        Rectangle::from_size(painted.area.size.to_f64().to_physical(scale).to_i32_round());
    let mut drawn = drawn_of(output).borrow_mut();
    refresh(renderer, uploaded, &mut drawn, painted)?;
    if fading.is_none() {
        drawn.before = None;
    }
    let element = |id: Id, texture: &Texture, alpha: Option<f32>| {
        let mut element = Element::new(id, geometry, Draw::Texture(whole(texture)));
        match alpha {
            Some(alpha) => element.alpha = alpha,
            None => element.opaque = vec![geometry],
        }
        element
    };
    let before = drawn
        .before
        .as_ref()
        .zip(fading)
        .map(|((id, texture), alpha)| element(*id, texture, Some(alpha)));
    let now = drawn
        .now
        .as_ref()
        .map(|(_, id, texture)| element(*id, texture, None));
    Ok(before.into_iter().chain(now).collect())
}

/// An output's wallpaper for the overview, for `cards` cards, blurred as
/// well when `frost`; kept until the wallpaper is painted again.
///
/// # Errors
/// When the GPU refuses to paint or blur it.
#[expect(
    clippy::too_many_arguments,
    reason = "the renderer, the output and the picture with its fit"
)]
pub fn backing(
    renderer: &mut Renderer,
    uploaded: &Uploaded,
    frost: bool,
    output: &Output,
    wallpaper: &Wallpaper,
    picture: Option<&Arc<Picture>>,
    bounds: Rectangle<i32, Logical>,
    cards: usize,
) -> Result<Option<Backing>, VulkanError> {
    let Some(painted) = painted(output, wallpaper, picture, bounds) else {
        return Ok(None);
    };
    let mut drawn = drawn_of(output).borrow_mut();
    refresh(renderer, uploaded, &mut drawn, painted)?;
    let Some(texture) = drawn.now.as_ref().map(|(_, _, texture)| texture.clone()) else {
        return Ok(None);
    };
    let (ids, blurred) = drawn.backing.get_or_insert_with(|| (Vec::new(), None));
    ids.resize_with(cards.max(ids.len()), Id::new);
    if blurred.is_none() && frost {
        *blurred = Some((Id::new(), super::glass::frosted(renderer, &texture)?));
    }
    if !frost {
        *blurred = None;
    }
    Ok(Some(Backing {
        cards: ids.clone(),
        texture,
        frosted: blurred.clone(),
    }))
}

fn paint(
    renderer: &mut Renderer,
    uploaded: &Uploaded,
    painted: &Painted,
) -> Result<Texture, VulkanError> {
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
        .map(|picture| uploaded.texture(renderer, picture))
        .transpose()?;
    let canvas = renderer::texture(renderer, "wallpaper", (size.w, size.h))?;
    let whole = Rectangle::from_size(size);
    let opaque = |[r, g, b, _]: [f32; 4]| [r, g, b, 1.0];
    // Topmost first.
    let mut elements = Vec::new();
    if let Some(texture) = picture {
        elements.push(picture_element(wallpaper, texture, size, *area, *bounds));
    }
    if wallpaper.shading != Shading::Solid {
        let params = wallpaper_colors::Params {
            primary: opaque(wallpaper.primary),
            secondary: opaque(wallpaper.secondary),
            vertical: if wallpaper.shading == Shading::Vertical {
                1.0
            } else {
                0.0
            },
        };
        let space = Input::Space {
            src: Rectangle::from_size((f64::from(size.w), f64::from(size.h)).into()),
            size: Size::from((size.w, size.h)),
        };
        let mut colors = Element::new(
            Id::new(),
            whole,
            Draw::effect(&wallpaper_colors::SHADER, &params, space),
        );
        colors.opaque = vec![whole];
        elements.push(colors);
    }
    scene::draw_into(
        renderer,
        &canvas,
        elements,
        size,
        Transform::Normal,
        opaque(wallpaper.primary),
    )?;
    Ok(canvas)
}

fn picture_element(
    wallpaper: &Wallpaper,
    texture: Texture,
    size: Size<i32, Physical>,
    area: Rectangle<i32, Logical>,
    bounds: Rectangle<i32, Logical>,
) -> OutputElement {
    let whole = Rectangle::from_size(size);
    let (width, height) = texture.size();
    let texture_size = Size::<i32, Buffer>::from((width.cast_signed(), height.cast_signed()));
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
    let (src, dest) = placed(wallpaper.placement, texture_size, target);
    let dest: Rectangle<i32, Physical> = dest.to_i32_round();
    let texel = [1.0 / width as f32, 1.0 / height as f32];
    let footprint = [
        (src.size.w / f64::from(dest.size.w.max(1))) as f32,
        (src.size.h / f64::from(dest.size.h.max(1))) as f32,
    ];
    let tiled = if wallpaper.placement == Placement::Tiled {
        1.0
    } else {
        0.0
    };
    let input = Input::Texture(Sampled {
        image: texture,
        src,
        transform: Transform::Normal,
        content: None,
    });
    Element::new(
        Id::new(),
        dest,
        Draw::effect(
            &wallpaper_picture::SHADER,
            &wallpaper_picture::Params {
                texel,
                footprint,
                tiled,
            },
            input,
        ),
    )
}

fn placed(
    placement: Placement,
    size: Size<i32, Buffer>,
    target: Rectangle<f64, Physical>,
) -> (Rectangle<f64, Buffer>, Rectangle<f64, Physical>) {
    let (width, height) = (f64::from(size.w), f64::from(size.h));
    let fit = (target.size.w / width, target.size.h / height);
    let zoomed = (fit.0.max(fit.1), fit.0.max(fit.1));
    // A display turned the other way from the picture, as a tablet held
    // upright shows a landscape picture, would squeeze it to half its shape
    // or worse: stretched there, it is zoomed.
    let turned = (width - height) * (target.size.w - target.size.h) < 0.0;
    let (scale_x, scale_y) = match placement {
        Placement::Scaled => (fit.0.min(fit.1), fit.0.min(fit.1)),
        Placement::Zoomed | Placement::Spanned => zoomed,
        Placement::Stretched if turned => zoomed,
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
    fn a_stretched_picture_is_zoomed_on_a_display_turned_the_other_way() {
        let (_, dest) = placed(Placement::Stretched, (100, 50).into(), target(400.0, 300.0));
        assert_eq!(dest, target(400.0, 300.0), "stretched, turned alike");
        let (_, dest) = placed(Placement::Stretched, (100, 50).into(), target(400.0, 800.0));
        assert_eq!(
            dest,
            Rectangle::new((-600.0, 0.0).into(), (1600.0, 800.0).into())
        );
        let (_, dest) = placed(
            Placement::Stretched,
            (100, 100).into(),
            target(400.0, 800.0),
        );
        assert_eq!(
            dest,
            target(400.0, 800.0),
            "a square picture is turned neither way"
        );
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

    #[test]
    fn warm_frosted_blurs_once_reuses_in_backing_and_clears_when_off() {
        use crate::outputs::{Mode, PhysicalProperties, Subpixel};

        let mut renderer = renderer::open(None, false).expect("software Vulkan renderer");
        let output = Output::new(
            "TEST-WARM".to_owned(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: String::new(),
                model: String::new(),
                serial_number: String::new(),
            },
        );
        let mode = Mode {
            size: (64, 48).into(),
            refresh: 60_000,
        };
        output.add_mode(mode);
        output.set_preferred(mode);
        output.change_current_state(Some(mode), Some(Transform::Normal), None, None);

        assert!(!needs_frosted(&renderer, &output, true));
        assert!(!warm_frosted(&mut renderer, &output, true).expect("unpainted warm"));

        let uploaded = Uploaded::default();
        let wallpaper = Wallpaper::default();
        let bounds = Rectangle::from_size((64, 48).into());
        let painted_elements = elements(
            &mut renderer,
            &uploaded,
            &output,
            Scale::from(1.0),
            &wallpaper,
            None,
            bounds,
            None,
        )
        .expect("paint wallpaper");
        assert_eq!(painted_elements.len(), 1);
        assert!(needs_frosted(&renderer, &output, true));

        assert!(warm_frosted(&mut renderer, &output, true).expect("first warm"));
        renderer.flush().expect("flush warmed blur");
        assert!(!needs_frosted(&renderer, &output, true));
        assert!(!warm_frosted(&mut renderer, &output, true).expect("second warm idempotent"));

        let warmed = backing(
            &mut renderer,
            &uploaded,
            true,
            &output,
            &wallpaper,
            None,
            bounds,
            2,
        )
        .expect("backing after warm")
        .expect("backing present");
        let frosted_id = warmed.frosted.expect("frosted texture present").0;
        let repeated = backing(
            &mut renderer,
            &uploaded,
            true,
            &output,
            &wallpaper,
            None,
            bounds,
            2,
        )
        .expect("repeated backing")
        .expect("backing present");
        assert_eq!(repeated.frosted.expect("frosted kept").0, frosted_id);

        assert!(needs_frosted(&renderer, &output, false));
        assert!(!warm_frosted(&mut renderer, &output, false).expect("clear blur"));
        assert!(!needs_frosted(&renderer, &output, false));
        assert!(needs_frosted(&renderer, &output, true));
        assert!(warm_frosted(&mut renderer, &output, true).expect("re-warm after clear"));
        renderer.flush().expect("flush re-warmed blur");
    }
}
