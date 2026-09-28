//! A window or a menu as it last showed, drawn into a texture, for what
//! plays once it is gone.

use std::time::Instant;

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, Frame, Offscreen, Renderer,
            element::{
                Id, Kind, RenderElement,
                surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
                texture::TextureRenderElement,
            },
            gles::{GlesError, GlesRenderer, GlesTexture},
            utils::draw_render_elements,
        },
    },
    desktop::utils::bbox_from_surface_tree,
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Physical, Point, Rectangle, Scale, Size, Transform},
};

use super::{Assets, Painter, Place, whole};
use crate::{
    animation::Pose,
    settings::Look,
    shell::output_area,
    state::Shell,
    window::{Window, WindowId},
    workspaces::WorkspaceId,
};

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
        Ok(Self {
            id: Id::new(),
            texture: draw(renderer, size, scale, &elements)?,
            pose,
            area: Rectangle::new(area.loc - frame.loc, area.size),
        })
    }

    /// Draws a surface with what is on it, the surface at `origin` in the
    /// layout, at the output scale given.
    ///
    /// # Errors
    /// When the renderer cannot make or draw into the texture.
    pub fn of_surface(
        renderer: &mut GlesRenderer,
        surface: &WlSurface,
        origin: Point<i32, Logical>,
        scale: f64,
    ) -> Result<Self, GlesError> {
        let area = bbox_from_surface_tree(surface, origin);
        let size: Size<i32, Physical> = area.size.to_f64().to_physical(scale).to_i32_ceil();
        let elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                renderer,
                surface,
                (origin - area.loc).to_physical_precise_round(scale),
                scale,
                1.0,
                Kind::Unspecified,
            );
        Ok(Self {
            id: Id::new(),
            texture: draw(renderer, size, scale, &elements)?,
            pose: Pose::at(area, false),
            area: Rectangle::from_size(area.size),
        })
    }

    /// How the window showed when it was taken.
    pub fn pose(&self) -> Pose {
        self.pose
    }

    /// The element it is drawn as.
    pub fn id(&self) -> &Id {
        &self.id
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
            Some(whole(&self.texture)),
            Some(area.size.to_i32_round()),
            None,
            Kind::Unspecified,
        )
    }
}

fn draw<E: RenderElement<GlesRenderer>>(
    renderer: &mut GlesRenderer,
    size: Size<i32, Physical>,
    scale: f64,
    elements: &[E],
) -> Result<GlesTexture, GlesError> {
    let mut texture = renderer.create_buffer(Fourcc::Abgr8888, (size.w, size.h).into())?;
    {
        let mut target = renderer.bind(&mut texture)?;
        let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
        let whole = [Rectangle::from_size(size)];
        frame.clear(Color32F::TRANSPARENT, &whole)?;
        draw_render_elements::<GlesRenderer, _, _>(&mut frame, scale, elements, &whole)?;
        // Only ever drawn from on this same context, which keeps the order.
        let _ = frame.finish()?;
    }
    Ok(texture)
}

/// The window drawn whole, titlebar and all, scaled to fill `size`, with
/// nothing around it, into `target`.
///
/// # Errors
/// When the renderer cannot draw into the target.
pub fn picture<T>(
    renderer: &mut GlesRenderer,
    assets: &Assets,
    look: &Look,
    window: &mut Window,
    blocked: bool,
    size: Size<i32, Logical>,
    target: &mut T,
) -> Result<(), GlesError>
where
    GlesRenderer: Bind<T>,
{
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
    let mut framebuffer = renderer.bind(target)?;
    let mut frame = renderer.render(&mut framebuffer, size, Transform::Normal)?;
    let whole = [Rectangle::from_size(size)];
    frame.clear(Color32F::TRANSPARENT, &whole)?;
    draw_render_elements::<GlesRenderer, _, _>(&mut frame, 1.0, &elements, &whole)?;
    let _ = frame.finish()?;
    Ok(())
}

/// The windows of a workspace as they are at rest on an output, but those
/// `hidden`, over its wallpaper, scaled to fill `size`, into `target`.
///
/// # Errors
/// When the renderer cannot draw into the target.
#[allow(clippy::too_many_arguments)]
pub fn workspace<T>(
    renderer: &mut GlesRenderer,
    assets: &Assets,
    shell: &mut Shell,
    output: &Output,
    workspace: WorkspaceId,
    hidden: &[WindowId],
    size: Size<i32, Physical>,
    target: &mut T,
) -> Result<(), GlesError>
where
    GlesRenderer: Bind<T>,
{
    let area = output_area(output);
    let scale = Scale::from(f64::from(size.w) / f64::from(area.size.w.max(1)));
    let blocked: Vec<bool> = shell
        .windows
        .iter()
        .map(|window| shell.modal_child(window.id).is_some())
        .collect();
    let bounds = shell
        .outputs
        .iter()
        .map(output_area)
        .reduce(Rectangle::merge)
        .unwrap_or_default();
    let mut painter = Painter {
        renderer,
        assets,
        look: &shell.desktop.look,
        place: Place {
            origin: area.loc,
            scale,
        },
        now: Instant::now(),
        elements: Vec::new(),
    };
    for (window, blocked) in shell.windows.iter_mut().zip(blocked).rev() {
        if shell.workspaces.holds(window, workspace)
            && window.shown()
            && window.frame().overlaps(area)
            && !hidden.contains(&window.id)
        {
            let pose = window.rest_pose();
            painter.window(window, pose, blocked);
        }
    }
    painter.wallpaper(output, shell, bounds);
    let elements = painter.elements;
    let mut framebuffer = renderer.bind(target)?;
    let mut frame = renderer.render(&mut framebuffer, size, Transform::Normal)?;
    let whole = [Rectangle::from_size(size)];
    frame.clear(Color32F::TRANSPARENT, &whole)?;
    draw_render_elements::<GlesRenderer, _, _>(&mut frame, scale, &elements, &whole)?;
    let _ = frame.finish()?;
    Ok(())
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
