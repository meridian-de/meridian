//! What an output shows, as render elements, topmost first.

use smithay::{
    backend::renderer::{
        ImportAll, ImportMem, Renderer,
        element::{
            Kind,
            memory::MemoryRenderBufferRenderElement,
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            utils::CropRenderElement,
        },
    },
    desktop::{PopupManager, WindowSurfaceType},
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Physical, Point, Rectangle, Scale},
};

use crate::{config::Look, titlebar, window::Window};

smithay::backend::renderer::element::render_elements! {
    pub OutputElement<R> where R: ImportAll + ImportMem;
    Surface = WaylandSurfaceRenderElement<R>,
    Clipped = CropRenderElement<WaylandSurfaceRenderElement<R>>,
    Titlebar = MemoryRenderBufferRenderElement<R>,
}

pub fn output_elements<R>(
    renderer: &mut R,
    output: &Output,
    windows: &mut [Window],
    look: &Look,
) -> Vec<OutputElement<R>>
where
    R: Renderer + ImportAll + ImportMem,
    R::TextureId: Send + Clone + 'static,
{
    let scale = Scale::from(output.current_scale().fractional_scale());
    let origin = output.current_location();
    let mut elements = Vec::new();
    for window in windows.iter_mut().rev().filter(|window| window.shown()) {
        let geometry = window.surface.geometry();
        let content = window.content_origin() - origin;
        let surface_location = (content - geometry.loc).to_physical_precise_round(scale);

        for (popup, offset) in PopupManager::popups_for_surface(window.wl_surface()) {
            let location =
                (content + offset - popup.geometry().loc).to_physical_precise_round(scale);
            elements.extend(
                render_elements_from_surface_tree(
                    renderer,
                    popup.wl_surface(),
                    location,
                    scale,
                    1.0,
                    Kind::Unspecified,
                )
                .into_iter()
                .map(OutputElement::Surface),
            );
        }

        let surfaces: Vec<WaylandSurfaceRenderElement<R>> = render_elements_from_surface_tree(
            renderer,
            window.wl_surface(),
            surface_location,
            scale,
            1.0,
            Kind::Unspecified,
        );
        if window.decorated {
            // What a decorated client draws outside its geometry is not shown.
            let clip: Rectangle<i32, Physical> =
                Rectangle::new(content, geometry.size).to_physical_precise_round(scale);
            elements.extend(
                surfaces
                    .into_iter()
                    .filter_map(|element| CropRenderElement::from_element(element, scale, clip))
                    .map(OutputElement::Clipped),
            );
        } else {
            elements.extend(surfaces.into_iter().map(OutputElement::Surface));
        }

        if window.titlebar_height() > 0 {
            let content = titlebar::Content {
                width: geometry.size.w,
                title: window.title(),
                active: window.activated,
                maximized: window.maximized(),
                rounded: !window.fills(),
            };
            let location: Point<f64, Physical> =
                (window.location - origin).to_f64().to_physical(scale);
            let buffer = window.titlebar.buffer(look, content);
            if let Ok(element) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                location,
                buffer,
                None,
                None,
                None,
                Kind::Unspecified,
            ) {
                elements.push(OutputElement::Titlebar(element));
            }
        }
    }
    elements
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
