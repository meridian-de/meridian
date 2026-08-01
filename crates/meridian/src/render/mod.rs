//! What an output shows, as render elements, topmost first.

pub mod rounded;
pub mod shadow;

use anyhow::Context;
use smithay::{
    backend::renderer::{
        element::{
            Element, Kind,
            memory::MemoryRenderBufferRenderElement,
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            texture::TextureRenderElement,
            utils::{CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement},
        },
        gles::{GlesRenderer, GlesTexture},
    },
    desktop::{PopupManager, WindowSurfaceType},
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Physical, Point, Rectangle, Scale, Size},
};

use self::{
    rounded::{Radii, RoundedRect, RoundedSurface, Shaders},
    shadow::Shadows,
};
use crate::{
    config::Look,
    state::Shell,
    titlebar,
    window::{CORNER_RADIUS, Window},
};

const DIM: f32 = 0.3;

/// A surface moved and stretched along with the window it belongs to.
pub type Posed<E> = RelocateRenderElement<RescaleRenderElement<E>>;

smithay::backend::renderer::element::render_elements! {
    pub OutputElement<=GlesRenderer>;
    Surface = Posed<WaylandSurfaceRenderElement<GlesRenderer>>,
    Content = Posed<RoundedSurface>,
    Clipped = CropRenderElement<Posed<RoundedSurface>>,
    Titlebar = MemoryRenderBufferRenderElement<GlesRenderer>,
    Texture = TextureRenderElement<GlesTexture>,
    Shape = RoundedRect,
}

/// What drawing windows takes besides the renderer.
#[derive(Debug)]
pub struct Assets {
    pub shaders: Shaders,
    pub shadows: Shadows,
}

impl Assets {
    /// # Errors
    /// When the renderer refuses a shader or an image.
    pub fn new(renderer: &mut GlesRenderer) -> anyhow::Result<Self> {
        Ok(Self {
            shaders: Shaders::compile(renderer).context("compiling the shaders")?,
            shadows: Shadows::new(renderer).context("baking the shadows")?,
        })
    }
}

/// Where and how a window shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// The frame, titlebar included, in the layout.
    pub frame: Rectangle<f64, Logical>,
    pub alpha: f32,
    /// Scaled as a picture of itself, titlebar, corners and shadow along;
    /// otherwise only what is under the titlebar stretches.
    pub whole: bool,
}

impl Pose {
    /// Where the window is, as it is.
    pub fn at(frame: Rectangle<i32, Logical>) -> Self {
        Self {
            frame: frame.to_f64(),
            alpha: 1.0,
            whole: true,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Place {
    origin: Point<i32, Logical>,
    scale: Scale<f64>,
}

impl Place {
    fn physical(&self, point: Point<f64, Logical>) -> Point<f64, Physical> {
        (point - self.origin.to_f64()).to_physical(self.scale)
    }

    fn physical_rect(&self, rect: Rectangle<f64, Logical>) -> Rectangle<f64, Physical> {
        Rectangle::new(self.physical(rect.loc), rect.size.to_physical(self.scale))
    }
}

pub fn output_elements(
    renderer: &mut GlesRenderer,
    assets: &Assets,
    output: &Output,
    shell: &mut Shell,
) -> Vec<OutputElement> {
    let blocked: Vec<bool> = shell
        .windows
        .iter()
        .map(|window| shell.modal_child(window.id).is_some())
        .collect();
    let mut painter = Painter {
        renderer,
        assets,
        look: &shell.look,
        place: Place {
            origin: output.current_location(),
            scale: Scale::from(output.current_scale().fractional_scale()),
        },
        elements: Vec::new(),
    };
    for (window, blocked) in shell.windows.iter_mut().zip(blocked).rev() {
        if window.shown() {
            let pose = Pose::at(window.frame());
            painter.window(window, pose, blocked);
        }
    }
    painter.elements
}

struct Painter<'a> {
    renderer: &'a mut GlesRenderer,
    assets: &'a Assets,
    look: &'a Look,
    place: Place,
    elements: Vec<OutputElement>,
}

struct Framing {
    pose: Pose,
    decor: f64,
    titlebar: f64,
    content: Rectangle<f64, Logical>,
    real_content: Rectangle<i32, Logical>,
    surface_offset: Point<i32, Logical>,
}

impl Framing {
    fn new(window: &Window, pose: Pose) -> Self {
        let real = window.frame();
        let decor = if pose.whole && real.size.w > 0 {
            pose.frame.size.w / f64::from(real.size.w)
        } else {
            1.0
        };
        let titlebar = f64::from(window.titlebar_height()) * decor;
        let geometry = window.surface.geometry();
        Self {
            pose,
            decor,
            titlebar,
            content: Rectangle::new(
                pose.frame.loc + Point::from((0.0, titlebar)),
                (pose.frame.size.w, pose.frame.size.h - titlebar).into(),
            ),
            real_content: Rectangle::new(window.content_origin(), geometry.size),
            surface_offset: Point::default() - geometry.loc,
        }
    }

    fn radius(&self) -> f64 {
        f64::from(CORNER_RADIUS) * self.decor
    }
}

impl Painter<'_> {
    fn window(&mut self, window: &mut Window, pose: Pose, blocked: bool) {
        let framing = Framing::new(window, pose);
        if blocked {
            self.dim(window, &framing);
        }
        self.surfaces(window, &framing);
        if window.decorated && !window.fills() {
            self.elements.extend(
                self.assets
                    .shadows
                    .elements(
                        self.renderer,
                        &window.ids.shadow,
                        window.activated,
                        pose.frame,
                        framing.decor,
                        (self.place.origin, self.place.scale),
                        pose.alpha,
                    )
                    .into_iter()
                    .map(OutputElement::Texture),
            );
        }
    }

    fn dim(&mut self, window: &Window, framing: &Framing) {
        let rounded = (window.decorated || window.client_rounded()) && !window.fills();
        let frame = framing.pose.frame;
        self.elements.push(OutputElement::Shape(RoundedRect::new(
            window.ids.dim.clone(),
            &self.assets.shaders,
            Rectangle::new(frame.loc - self.place.origin.to_f64(), frame.size),
            [0.0, 0.0, 0.0, DIM],
            Radii::all(if rounded { framing.radius() } else { 0.0 }),
            framing.pose.alpha,
        )));
    }

    fn surfaces(&mut self, window: &mut Window, framing: &Framing) {
        let place = self.place;
        let alpha = framing.pose.alpha;
        // Surfaces are drawn where the window really is, then moved and
        // stretched to where it shows.
        let real_origin = place
            .physical(framing.real_content.loc.to_f64())
            .to_i32_round::<i32>();
        let size = framing.real_content.size;
        let stretch = Scale::from((
            framing.content.size.w / f64::from(size.w.max(1)),
            framing.content.size.h / f64::from(size.h.max(1)),
        ));
        let moved = place.physical(framing.content.loc).to_i32_round::<i32>() - real_origin;
        let surface_origin = |offset: Point<i32, Logical>| {
            (framing.real_content.loc - place.origin + offset)
                .to_physical_precise_round(place.scale)
        };

        for (popup, offset) in PopupManager::popups_for_surface(window.wl_surface()) {
            let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
                render_elements_from_surface_tree(
                    self.renderer,
                    popup.wl_surface(),
                    surface_origin(offset - popup.geometry().loc),
                    place.scale,
                    alpha,
                    Kind::Unspecified,
                );
            self.elements.extend(surfaces.into_iter().map(|element| {
                OutputElement::Surface(posed(element, real_origin, stretch, moved))
            }));
        }

        self.titlebar(window, framing);

        let shape = place.physical_rect(framing.content);
        let radii = if window.decorated && !window.fills() {
            Radii::bottom(framing.radius()).scaled(place.scale.x)
        } else {
            Radii::default()
        };
        let surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
            render_elements_from_surface_tree(
                self.renderer,
                window.wl_surface(),
                surface_origin(framing.surface_offset),
                place.scale,
                alpha,
                Kind::Unspecified,
            );
        let shaders = &self.assets.shaders;
        let surfaces = surfaces.into_iter().map(|element| {
            posed(
                RoundedSurface::new(element, shaders, shape, radii),
                real_origin,
                stretch,
                moved,
            )
        });
        if window.decorated {
            // What a decorated client draws outside its geometry is not shown.
            let clip = shape.to_i32_round();
            self.elements.extend(
                surfaces
                    .filter_map(|element| {
                        CropRenderElement::from_element(element, place.scale, clip)
                    })
                    .map(OutputElement::Clipped),
            );
        } else {
            self.elements.extend(surfaces.map(OutputElement::Content));
        }
    }

    fn titlebar(&mut self, window: &mut Window, framing: &Framing) {
        if window.titlebar_height() == 0 {
            return;
        }
        let drawn = titlebar::Content {
            width: framing.real_content.size.w,
            title: window.title(),
            active: window.activated,
            maximized: window.maximized(),
            rounded: !window.fills(),
        };
        let frame = framing.pose.frame;
        let size = (frame != window.frame().to_f64())
            .then(|| Size::<f64, Logical>::from((frame.size.w, framing.titlebar)).to_i32_round());
        let buffer = window.titlebar.buffer(self.look, drawn);
        if let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
            self.renderer,
            self.place.physical(frame.loc),
            buffer,
            Some(framing.pose.alpha),
            None,
            size,
            Kind::Unspecified,
        ) {
            self.elements.push(OutputElement::Titlebar(element));
        }
    }
}

fn posed<E: Element>(
    element: E,
    origin: Point<i32, Physical>,
    stretch: Scale<f64>,
    moved: Point<i32, Physical>,
) -> Posed<E> {
    RelocateRenderElement::from_element(
        RescaleRenderElement::from_element(element, origin, stretch),
        moved,
        Relocate::Relative,
    )
}

/// A surface and where its origin is in the layout.
pub type SurfaceHit = (WlSurface, Point<f64, Logical>);

/// Whether a point in the layout falls on one of the window's surfaces, and
/// where in it.
pub fn surface_under(window: &Window, point: Point<f64, Logical>) -> Option<SurfaceHit> {
    let geometry = window.surface.geometry();
    let origin = (window.content_origin() - geometry.loc).to_f64();
    let within = point - origin;
    if window.decorated
        && !Rectangle::new(geometry.loc, geometry.size)
            .to_f64()
            .contains(within)
    {
        return None;
    }
    window
        .surface
        .surface_under(within, WindowSurfaceType::ALL)
        .map(|(surface, location)| (surface, origin + location.to_f64()))
}
