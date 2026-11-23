//! A window or a menu as it last showed, drawn into a texture, for what
//! plays as it changes or once it is gone.

use std::time::Instant;

use meridian_renderer::glass::pane::Optics;
use meridian_vulkan::{Renderer, Texture, VulkanError};
use wayland_server::protocol::wl_surface::WlSurface;

use super::{Assets, OutputElement, Painter, Place, edges, shadow::Shadows, target::Target, whole};
use crate::{
    animation::Pose,
    geometry::{Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    outputs::Output,
    renderer,
    scene::{self, Draw, Element, Id},
    settings::Look,
    shell::output_area,
    state::Shell,
    typeset::Typesetter,
    window::{Window, WindowId},
    workspaces::WorkspaceId,
};

const CLEAR: [f32; 4] = [0.0; 4];

#[derive(Debug)]
pub struct Snapshot {
    id: Id,
    texture: Texture,
    pose: Pose,
    area: Rectangle<i32, Logical>,
}

impl Snapshot {
    /// Draws the window as it is, at the output scale given.
    ///
    /// # Errors
    /// When the renderer cannot make or draw into the texture.
    pub fn take(
        renderer: &mut Renderer,
        assets: &Assets,
        look: (&Look, &Typesetter),
        window: &mut Window,
        blocked: bool,
        scale: f64,
    ) -> Result<Self, VulkanError> {
        Self::glazed(renderer, assets, look, window, blocked, scale, |_, _, _| {})
    }

    /// As [`Snapshot::take`], its glass showing what the window draws under
    /// it among `glass`'s surfaces with glass and canvases, blurred as clear
    /// as `glass` says.
    ///
    /// # Errors
    /// When the renderer cannot make or draw into the texture.
    pub fn alone(
        renderer: &mut Renderer,
        assets: &Assets,
        look: (&Look, &Typesetter),
        window: &mut Window,
        blocked: bool,
        scale: f64,
        glass: (&[WlSurface], &[WlSurface], Optics),
    ) -> Result<Self, VulkanError> {
        let (glazed, canvases, optics) = glass;
        Self::glazed(
            renderer,
            assets,
            look,
            window,
            blocked,
            scale,
            |renderer, size, elements| {
                super::glass::frost_alone(
                    renderer,
                    &Target::SDR,
                    size,
                    (glazed, canvases),
                    optics,
                    elements,
                );
            },
        )
    }

    fn glazed(
        renderer: &mut Renderer,
        assets: &Assets,
        look: (&Look, &Typesetter),
        window: &mut Window,
        blocked: bool,
        scale: f64,
        glaze: impl FnOnce(&mut Renderer, Size<i32, Physical>, &mut Vec<OutputElement>),
    ) -> Result<Self, VulkanError> {
        let pose = window.rest_pose();
        let frame = window.frame();
        let area = drawn_area(window);
        let size: Size<i32, Physical> = area.size.to_f64().to_physical(scale).to_i32_ceil();
        let place = Place {
            origin: area.loc,
            scale: Scale::from(scale),
            area: Some(Rectangle::from_size(size)),
        };
        let mut painter = Painter::new(renderer, assets, look, &Target::SDR, place, Instant::now());
        painter.window(window, pose, f32::from(u8::from(blocked)));
        let mut elements = painter.finished();
        glaze(renderer, size, &mut elements);
        Ok(Self {
            id: Id::new(),
            texture: draw(renderer, size, elements)?,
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
        renderer: &mut Renderer,
        assets: &super::Assets,
        surface: &WlSurface,
        origin: Point<i32, Logical>,
        scale: f64,
    ) -> Result<Self, VulkanError> {
        let area = scene::bbox(surface, origin);
        let size: Size<i32, Physical> = area.size.to_f64().to_physical(scale).to_i32_ceil();
        let elements = scene::surface_elements(
            renderer,
            surface,
            (origin - area.loc).to_f64().to_physical(scale),
            Scale::from(scale),
            1.0,
            super::canvas::Painting {
                now: std::time::Instant::now(),
                target: &super::target::Target::SDR,
                area: None,
                glyphs: &assets.glyphs,
                icons: &assets.theme_icons,
                raster: &assets.raster,
                shape: None,
                stretch: Scale::from(1.0),
                drives: meridian_canvas::Drives::default(),
                display: false,
            },
        );
        Ok(Self {
            id: Id::new(),
            texture: draw(renderer, size, elements)?,
            pose: Pose::at(area, false),
            area: Rectangle::from_size(area.size),
        })
    }

    /// How the window showed when it was taken.
    pub fn pose(&self) -> Pose {
        self.pose
    }

    /// The element it is drawn as.
    pub fn id(&self) -> Id {
        self.id
    }

    pub(crate) fn area(&self) -> Rectangle<i32, Logical> {
        self.area
    }

    pub(crate) fn texture(&self) -> &Texture {
        &self.texture
    }

    pub(super) fn element(&self, place: Place, pose: Pose) -> OutputElement {
        let scale = if self.pose.frame.size.w > 0.0 {
            pose.frame.size.w / self.pose.frame.size.w
        } else {
            1.0
        };
        let area = self.area.to_f64().upscale(scale);
        let shown = Rectangle::new(pose.frame.loc + area.loc, area.size);
        let mut element = Element::new(
            self.id,
            edges(place.physical_rect(shown)),
            Draw::Texture(whole(&self.texture)),
        );
        element.alpha = pose.alpha;
        element
    }
}

/// A window as it showed before it was reshaped, stretched to the frame
/// the window shows in on its way, fading out over it.
#[derive(Debug)]
pub struct Reshaped(Snapshot);

impl Reshaped {
    pub fn new(snapshot: Snapshot) -> Self {
        Self(snapshot)
    }

    pub(super) fn element(&self, place: Place, pose: Pose, share: f32) -> OutputElement {
        let Self(snapshot) = self;
        let from = snapshot.pose.frame.size;
        let stretch = |to: f64, from: f64| if from > 0.0 { to / from } else { 1.0 };
        let (wide, high) = (
            stretch(pose.frame.size.w, from.w),
            stretch(pose.frame.size.h, from.h),
        );
        let area = snapshot.area.to_f64();
        let shown = Rectangle::new(
            pose.frame.loc + Point::from((area.loc.x * wide, area.loc.y * high)),
            Size::from((area.size.w * wide, area.size.h * high)),
        );
        let mut element = Element::new(
            snapshot.id,
            edges(place.physical_rect(shown)),
            Draw::Texture(whole(&snapshot.texture)),
        );
        element.alpha = pose.alpha * share;
        element
    }
}

fn draw(
    renderer: &mut Renderer,
    size: Size<i32, Physical>,
    elements: Vec<OutputElement>,
) -> Result<Texture, VulkanError> {
    let texture = renderer::texture(renderer, "snapshot", (size.w, size.h))?;
    scene::draw_into(renderer, &texture, elements, size, Transform::Normal, CLEAR)?;
    Ok(texture)
}

/// The window drawn whole, titlebar and all, scaled to fill `size`, with
/// nothing around it, into `target`.
///
/// # Errors
/// When the renderer cannot draw into the target.
pub fn picture(
    renderer: &mut Renderer,
    assets: &Assets,
    look: (&Look, &Typesetter),
    window: &mut Window,
    blocked: bool,
    size: Size<i32, Logical>,
    target: &Texture,
) -> Result<(), VulkanError> {
    let frame = window.frame();
    let pose = Pose {
        frame: Rectangle::new(frame.loc.to_f64(), size.to_f64()),
        ..window.rest_pose()
    };
    let place = Place {
        origin: frame.loc,
        scale: Scale::from(1.0),
        area: None,
    };
    let mut painter = Painter::new(renderer, assets, look, &Target::SDR, place, Instant::now());
    painter.window(window, pose, f32::from(u8::from(blocked)));
    let elements = painter.finished();
    let size: Size<i32, Physical> = (size.w, size.h).into();
    scene::draw_into(renderer, target, elements, size, Transform::Normal, CLEAR)?;
    Ok(())
}

/// The windows of a workspace as they are at rest on an output, but those
/// `hidden`, over its wallpaper, scaled to fill `size`, into `target`.
///
/// # Errors
/// When the renderer cannot draw into the target.
#[expect(
    clippy::too_many_arguments,
    reason = "the renderer, the shell and the target a workspace is drawn into"
)]
pub fn workspace(
    renderer: &mut Renderer,
    assets: &Assets,
    shell: &mut Shell,
    output: &Output,
    workspace: WorkspaceId,
    hidden: &[WindowId],
    size: Size<i32, Physical>,
    target: &Texture,
) -> Result<(), VulkanError> {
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
    let place = Place {
        origin: area.loc,
        scale,
        area: None,
    };
    let look = (&shell.desktop.look, &shell.typesetter);
    let mut painter = Painter::new(renderer, assets, look, &Target::SDR, place, Instant::now());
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
    let elements = painter.finished();
    scene::draw_into(renderer, target, elements, size, Transform::Normal, CLEAR)?;
    Ok(())
}

fn drawn_area(window: &Window) -> Rectangle<i32, Logical> {
    let frame = window.frame();
    let geometry = window.geometry();
    let mut surfaces = window.bbox();
    surfaces.loc += window.content_origin() - geometry.loc;
    let framed = if window.gets_shadow() {
        let margin = Shadows::margin();
        Rectangle::new(
            frame.loc - Point::from((margin, margin)),
            frame.size + Size::from((2 * margin, 2 * margin)),
        )
    } else {
        frame
    };
    framed.merge(surfaces)
}
