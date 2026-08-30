//! A window as it last showed, drawn into a texture, for what plays once the
//! window itself is gone.

use std::time::Instant;

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, Frame, Offscreen, Renderer,
            element::{Id, Kind, texture::TextureRenderElement},
            gles::{GlesError, GlesRenderer, GlesTexture},
            utils::draw_render_elements,
        },
    },
    utils::{Logical, Physical, Point, Rectangle, Scale, Size, Transform},
};

use super::{Assets, Painter, Place};
use crate::{animation::Pose, settings::Look, window::Window};

#[derive(Debug)]
pub struct Snapshot {
    id: Id,
    texture: GlesTexture,
    pose: Pose,
    area: Rectangle<i32, Logical>,
}

impl Snapshot {
    /// Draws the window as it is, at the output scale given.
    ///
    /// # Errors
    /// When the renderer cannot make or draw into the texture.
    pub fn take(
        renderer: &mut GlesRenderer,
        assets: &Assets,
        look: &Look,
        window: &mut Window,
        blocked: bool,
        scale: f64,
    ) -> Result<Self, GlesError> {
        let pose = window.rest_pose();
        let frame = window.frame();
        let area = drawn_area(window, assets);
        let size: Size<i32, Physical> = area.size.to_f64().to_physical(scale).to_i32_ceil();

        let mut painter = Painter {
            renderer,
            assets,
            look,
            place: Place {
                origin: area.loc,
                scale: Scale::from(scale),
            },
            now: Instant::now(),
            elements: Vec::new(),
        };
        painter.window(window, pose, blocked);
        let elements = painter.elements;

        let mut texture = renderer.create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())?;
        {
            let mut target = renderer.bind(&mut texture)?;
            let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
            let whole = [Rectangle::from_size(size)];
            frame.clear(Color32F::TRANSPARENT, &whole)?;
            draw_render_elements::<GlesRenderer, _, _>(&mut frame, scale, &elements, &whole)?;
            // Only ever drawn from on this same context, which keeps the order.
            let _ = frame.finish()?;
        }
        Ok(Self {
            id: Id::new(),
            texture,
            pose,
            area: Rectangle::new(area.loc - frame.loc, area.size),
        })
    }

    /// How the window showed when it was taken.
    pub fn pose(&self) -> Pose {
        self.pose
    }

    pub(super) fn area(&self) -> Rectangle<i32, Logical> {
        self.area
    }

    pub(super) fn texture(&self) -> &GlesTexture {
        &self.texture
    }

    pub(super) fn element(
        &self,
        renderer: &GlesRenderer,
        place: Place,
        pose: Pose,
    ) -> TextureRenderElement<GlesTexture> {
        let scale = if self.pose.frame.size.w > 0.0 {
            pose.frame.size.w / self.pose.frame.size.w
        } else {
            1.0
        };
        let area = self.area.to_f64().upscale(scale);
        TextureRenderElement::from_static_texture(
            self.id.clone(),
            renderer.context_id(),
            place.physical(pose.frame.loc + area.loc),
            self.texture.clone(),
            1,
            Transform::Normal,
            Some(pose.alpha),
            None,
            Some(area.size.to_i32_round()),
            None,
            Kind::Unspecified,
        )
    }
}

/// The window drawn whole, titlebar and all, scaled to fill `size`, with
/// nothing around it.
///
/// # Errors
/// When the renderer cannot make or draw into the texture.
pub fn picture(
    renderer: &mut GlesRenderer,
    assets: &Assets,
    look: &Look,
    window: &mut Window,
    blocked: bool,
    size: Size<i32, Logical>,
) -> Result<GlesTexture, GlesError> {
    let frame = window.frame();
    let pose = Pose {
        frame: Rectangle::new(frame.loc.to_f64(), size.to_f64()),
        ..window.rest_pose()
    };
    let mut painter = Painter {
        renderer,
        assets,
        look,
        place: Place {
            origin: frame.loc,
            scale: Scale::from(1.0),
        },
        now: Instant::now(),
        elements: Vec::new(),
    };
    painter.window(window, pose, blocked);
    let elements = painter.elements;
    let size: Size<i32, Physical> = (size.w, size.h).into();
    let mut texture = renderer.create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())?;
    {
        let mut target = renderer.bind(&mut texture)?;
        let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
        let whole = [Rectangle::from_size(size)];
        frame.clear(Color32F::TRANSPARENT, &whole)?;
        draw_render_elements::<GlesRenderer, _, _>(&mut frame, 1.0, &elements, &whole)?;
        let _ = frame.finish()?;
    }
    Ok(texture)
}

fn drawn_area(window: &Window, assets: &Assets) -> Rectangle<i32, Logical> {
    let frame = window.frame();
    let geometry = window.surface.geometry();
    let mut surfaces = window.surface.bbox();
    surfaces.loc += window.content_origin() - geometry.loc;
    let framed = if window.decorated {
        let margin = assets.shadows.margin();
        Rectangle::new(
            frame.loc - Point::from((margin, margin)),
            frame.size + Size::from((2 * margin, 2 * margin)),
        )
    } else {
        frame
    };
    framed.merge(surfaces)
}
