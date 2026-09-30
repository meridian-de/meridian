//! A window or a menu as it last showed, drawn into a texture, for what
//! plays as it changes or once it is gone.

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

use super::{Assets, Framing, Painter, Place, whole};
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
        Self::drawn(renderer, assets, look, window, blocked, scale, false)
    }

    /// As [`Self::take`], with a shadow of Meridian's around a window
    /// that has none, neither of Meridian's nor drawn by its client.
    ///
    /// # Errors
    /// When the renderer cannot make or draw into the texture.
    pub fn shadowed(
        renderer: &mut GlesRenderer,
        assets: &Assets,
        look: &Look,
        window: &mut Window,
        scale: f64,
    ) -> Result<Self, GlesError> {
        let shadowless = !window.decorated && window.surface.geometry().loc == Point::default();
        Self::drawn(renderer, assets, look, window, false, scale, shadowless)
    }

    fn drawn(
        renderer: &mut GlesRenderer,
        assets: &Assets,
        look: &Look,
        window: &mut Window,
        blocked: bool,
        scale: f64,
        shadow: bool,
    ) -> Result<Self, GlesError> {
        let pose = window.rest_pose();
        let frame = window.frame();
        let mut area = drawn_area(window, assets);
        if shadow {
            let margin = assets.shadows.margin();
            area = area.merge(Rectangle::new(
                frame.loc - Point::from((margin, margin)),
                frame.size + Size::from((2 * margin, 2 * margin)),
            ));
        }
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
        painter.window(window, pose, f32::from(u8::from(blocked)));
        if shadow {
            painter.shadow(window, &Framing::new(window, pose));
        }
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

    pub(crate) fn texture(&self) -> &GlesTexture {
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

/// A window as it showed before it was reshaped, drawn as the window is while
/// it reshapes: its titlebar keeps its height, and only what is under it
/// stretches.
#[derive(Debug)]
pub struct Reshaped {
    snapshot: Snapshot,
    titlebar: i32,
    under: Id,
}

impl Reshaped {
    pub fn new(snapshot: Snapshot, titlebar: i32) -> Self {
        Self {
            snapshot,
            titlebar,
            under: Id::new(),
        }
    }

    pub(super) fn elements(
        &self,
        renderer: &GlesRenderer,
        place: Place,
        pose: Pose,
        share: f32,
    ) -> [TextureRenderElement<GlesTexture>; 2] {
        let snapshot = &self.snapshot;
        let from = snapshot.pose.frame.size;
        let area = snapshot.area.to_f64();
        let titlebar = f64::from(self.titlebar);
        let stretch = |to: f64, from: f64| {
            if from > 0.0 {
                (to / from).max(0.0)
            } else {
                1.0
            }
        };
        let wide = stretch(pose.frame.size.w, from.w);
        let high = stretch(pose.frame.size.h - titlebar, from.h - titlebar);
        // From the top of the area down to the foot of the titlebar.
        let top = titlebar - area.loc.y;
        let x = pose.frame.loc.x + area.loc.x * wide;
        let width = area.size.w * wide;
        let texture = whole(&snapshot.texture);
        let texels = texture.size.h / area.size.h;
        let part = |id: &Id, loc: Point<f64, Logical>, size: Size<f64, Logical>, src| {
            TextureRenderElement::from_static_texture(
                id.clone(),
                renderer.context_id(),
                place.physical(loc),
                snapshot.texture.clone(),
                1,
                Transform::Normal,
                Some(pose.alpha * share),
                Some(src),
                Some(size.to_i32_round()),
                None,
                Kind::Unspecified,
            )
        };
        [
            part(
                &snapshot.id,
                (x, pose.frame.loc.y + area.loc.y).into(),
                (width, top).into(),
                Rectangle::from_size((texture.size.w, top * texels).into()),
            ),
            part(
                &self.under,
                (x, pose.frame.loc.y + titlebar).into(),
                (width, (area.size.h - top) * high).into(),
                Rectangle::new(
                    (0.0, top * texels).into(),
                    (texture.size.w, texture.size.h - top * texels).into(),
                ),
            ),
        ]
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
    painter.window(window, pose, f32::from(u8::from(blocked)));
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
            painter.window(window, pose, f32::from(u8::from(blocked)));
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
