//! Glass: what is behind a surface's glass is drawn again on its own, as
//! far out as the blur reaches, blurred, and shown under the surface cut to
//! each shape it asked for. The overview's blurred wallpaper goes through
//! the same blur.

mod backdrop;
mod chain;
mod pane;

use std::{collections::HashMap, time::Instant};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, Frame, Offscreen, Renderer, Texture,
            element::{Element, Id},
            gles::{
                GlesError, GlesRenderer, GlesTexProgram, GlesTexture, UniformName, UniformType,
            },
            utils::with_renderer_surface_state,
        },
    },
    desktop::{WindowSurfaceType, layer_map_for_output},
    output::Output,
    reexports::wayland_server::{Resource, protocol::wl_surface::WlSurface},
    utils::{Logical, Physical, Point, Rectangle, Scale, Size, Transform},
};

pub use self::pane::GlassElement;
use self::{
    backdrop::Backdrop,
    chain::Chain,
    pane::{Placed, pane_uniforms},
};
use super::{OutputElement, bounded::Bounded, spliced};
use crate::glass::{CardGlass, Contrast, Glass, glass_of};

/// What is behind is drawn this much further out than the blur reaches, so
/// that glass growing a little, as a dock does while its icons grow, keeps
/// what it has.
const SLACK: i32 = 32;
const WALLPAPER_FROST: u32 = 5;
const CLEAREST: f64 = 1.5;

/// The programs glass is drawn with, compiled once per renderer.
#[derive(Debug, Clone)]
pub struct GlassShaders {
    first: GlesTexProgram,
    down: GlesTexProgram,
    up: GlesTexProgram,
    pane: GlesTexProgram,
}

impl GlassShaders {
    /// # Errors
    /// When the GPU driver refuses a shader.
    pub fn compile(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let texel = [
            UniformName::new("texel", UniformType::_2f),
            UniformName::new("spread", UniformType::_1f),
        ];
        let down = |first: &str| {
            spliced(include_str!("shaders/blur_down.frag")).replace("//_FIRST_", first)
        };
        Ok(Self {
            first: renderer.compile_custom_texture_shader(down("#define FIRST"), &texel)?,
            down: renderer.compile_custom_texture_shader(down(""), &texel)?,
            up: renderer.compile_custom_texture_shader(
                spliced(include_str!("shaders/blur_up.frag")),
                &texel,
            )?,
            pane: renderer.compile_custom_texture_shader(
                spliced(include_str!("shaders/glass.frag")),
                &[
                    UniformName::new("blur_size", UniformType::_2f),
                    UniformName::new("shape_origin", UniformType::_2f),
                    UniformName::new("shape_size", UniformType::_2f),
                    UniformName::new("radii", UniformType::_4f),
                    UniformName::new("contrast", UniformType::_1f),
                    UniformName::new("clarity", UniformType::_1f),
                    UniformName::new("white", UniformType::_1f),
                ],
            )?,
        })
    }
}

/// What an output keeps of the glass on it from frame to frame, by the
/// element of the surface it is under.
#[derive(Debug, Default)]
pub struct Panes {
    surfaces: HashMap<Id, Glazed>,
}

#[derive(Debug)]
struct Glazed {
    backdrop: Backdrop,
    ids: Vec<Id>,
    shown: Vec<Placed>,
    contrast: Contrast,
}

/// A panel Meridian draws on glass itself, as Alt+Tab's, the snap layouts',
/// the performance numbers' and the preview of where a window held at an
/// edge goes are: its tint's element, its glass and its size.
pub struct Panel<'a> {
    pub id: &'a Id,
    pub glass: Glass,
    pub size: Size<f64, Logical>,
}

/// The panels Meridian draws on glass on `output`, while glass is on.
pub fn panels<'a>(shell: &'a crate::state::Shell, output: &Output) -> Vec<Panel<'a>> {
    if !shell.desktop.glass {
        return Vec::new();
    }
    let card = CardGlass::for_look(&shell.desktop.look);
    let switchers = [&shell.switcher, &shell.switcher_leaving]
        .into_iter()
        .flatten()
        .filter(|switcher| &switcher.output == output)
        .map(|switcher| Panel {
            id: &switcher.card.fill,
            glass: switcher.glass(shell.desktop.look.dark),
            size: switcher.panel.size,
        });
    let layouts = [&shell.snap_layouts, &shell.snap_layouts_leaving]
        .into_iter()
        .flatten()
        .filter(|layouts| &layouts.output == output)
        .map(|layouts| Panel {
            id: &layouts.card.fill,
            glass: card.under(
                layouts.panel.size.to_i32_round(),
                crate::snap_layouts::PANEL_RADIUS as i32,
            ),
            size: layouts.panel.size,
        });
    let scratchpad = shell
        .workspaces
        .scratchpad_shown(&output.name(), Instant::now())
        .map(|_| {
            let size = crate::shell::output_area(output).size;
            Panel {
                id: &shell.scratchpad.pane,
                glass: card.across(size),
                size: size.to_f64(),
            }
        });
    let now = Instant::now();
    let snapping = shell
        .snapping
        .as_ref()
        .filter(|snapping| &snapping.output == output)
        .map(|snapping| {
            let size = snapping.preview(now).size;
            Panel {
                id: &snapping.id,
                glass: card.under(size.to_i32_round(), crate::window::CORNER_RADIUS),
                size,
            }
        });
    let back = shell
        .back_arrow
        .as_ref()
        .filter(|arrow| &arrow.output == output)
        .map(|arrow| {
            let size = arrow.frame().size;
            Panel {
                id: &arrow.card.fill,
                glass: card.under(
                    size.to_i32_round(),
                    (crate::touch_gestures::ARROW_SIZE / 2.0) as i32,
                ),
                size,
            }
        });
    let performance = shell.performance.panel.as_ref().map(|panel| {
        let size = panel.card_size();
        Panel {
            id: &panel.ids.tint,
            glass: card.under(size.to_i32_round(), crate::performance::RADIUS as i32),
            size,
        }
    });
    switchers
        .chain(layouts)
        .chain(scratchpad)
        .chain(snapping)
        .chain(performance)
        .chain(back)
        .collect()
}

/// The glass of a surface that is gone, on a picture of it: a menu that
/// fades as it closes.
pub struct Pictured<'a> {
    /// The picture's element.
    pub id: &'a Id,
    pub glass: &'a Glass,
    /// Where the surface is in the picture, and the picture's size, both
    /// as it was taken.
    pub surface: Point<i32, Logical>,
    pub size: Size<f64, Logical>,
}

struct Found {
    index: usize,
    glass: Glass,
    placed: Vec<Placed>,
    walled: bool,
}

const WALLED: &str = "app-grid";

fn reach(halvings: u32) -> i32 {
    2 << halvings
}

/// How many times what is behind glass of `frost` is halved, and how far
/// each pass spreads, as clear as `clarity`, from 0 to 1, has it: the blur
/// loses up to `CLEAREST` halvings, and a part of one by spreading less, so
/// that it thins out smoothly.
fn thinned(frost: u32, clarity: f64) -> (u32, f32) {
    let halvings = (f64::from(frost) - CLEAREST * clarity.clamp(0.0, 1.0)).max(1.0);
    let whole = halvings.ceil();
    (whole as u32, 2f64.powf(halvings - whole) as f32)
}

/// Puts the blur of what is behind each glass surface, and each picture of
/// one, among the elements right under it, bottom first, so that glass over
/// glass shows it blurred. The elements from `wallpaper` on are the
/// wallpaper.
#[expect(
    clippy::too_many_arguments,
    reason = "the renderer, the shaders and what lies under the glass"
)]
pub fn frost(
    renderer: &mut GlesRenderer,
    shaders: &GlassShaders,
    output: &Output,
    glazed: &[WlSurface],
    pictured: &[Pictured<'_>],
    mut wallpaper: usize,
    clear: Color32F,
    (clarity, white): (f64, f32),
    panes: &mut Panes,
    elements: &mut Vec<OutputElement>,
) {
    let scale = Scale::from(output.current_scale().fractional_scale());
    let Some(size) = output.current_mode().map(|mode| mode.size) else {
        return;
    };
    let whole = Rectangle::from_size(size);
    let mut found: Vec<Found> = glazed
        .iter()
        .filter(|surface| surface.is_alive())
        .filter_map(|surface| find(surface, output, elements, scale))
        .chain(
            pictured
                .iter()
                .filter_map(|pictured| find_pictured(pictured, elements, scale)),
        )
        .collect();
    found.sort_by_key(|found| std::cmp::Reverse(found.index));
    panes
        .surfaces
        .retain(|key, _| found.iter().any(|found| elements[found.index].id() == key));

    for found in found {
        let below = found.index < wallpaper;
        let added = glaze(
            renderer,
            shaders,
            scale,
            whole,
            clear,
            (clarity, white),
            panes,
            elements,
            wallpaper,
            found,
        );
        if below {
            wallpaper += added;
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the renderer, the shaders and what lies under the glass"
)]
fn glaze(
    renderer: &mut GlesRenderer,
    shaders: &GlassShaders,
    scale: Scale<f64>,
    whole: Rectangle<i32, Physical>,
    clear: Color32F,
    (clarity, white): (f64, f32),
    panes: &mut Panes,
    elements: &mut Vec<OutputElement>,
    wallpaper: usize,
    Found {
        index,
        glass,
        placed,
        walled,
    }: Found,
) -> usize {
    let key = elements[index].id().clone();
    let Some(bounds) = placed
        .iter()
        .map(|shape| shape.extent().to_i32_up::<i32>())
        .reduce(Rectangle::merge)
    else {
        return 0;
    };
    let (halvings, spread) = thinned(glass.frost, clarity);
    let Some(needed) = grown(bounds, reach(halvings)).intersection(whole) else {
        return 0;
    };
    let fits = panes.surfaces.get(&key).is_some_and(|glazed| {
        let backdrop = &glazed.backdrop;
        (backdrop.halvings, backdrop.spread) == (halvings, spread)
            && backdrop.area.contains_rect(needed)
    });
    if !fits {
        let Some(area) = grown(needed, SLACK).intersection(whole) else {
            return 0;
        };
        let area = evened(area, 1 << halvings, whole);
        match Backdrop::new(renderer, area, (halvings, spread), scale) {
            Ok(backdrop) => {
                panes.surfaces.insert(
                    key.clone(),
                    Glazed {
                        backdrop,
                        ids: Vec::new(),
                        shown: Vec::new(),
                        contrast: Contrast::None,
                    },
                );
            }
            Err(error) => {
                tracing::warn!("cannot draw glass: {error}");
                return 0;
            }
        }
    }
    let Some(glazed) = panes.surfaces.get_mut(&key) else {
        return 0;
    };
    let behind = if walled {
        &elements[wallpaper.max(index + 1)..]
    } else {
        &elements[index + 1..]
    };
    if let Err(error) = glazed.backdrop.update(renderer, shaders, behind, clear) {
        tracing::warn!("cannot blur what is behind glass: {error}");
        return 0;
    }
    if glazed.shown != placed || glazed.contrast != glass.contrast {
        glazed.shown.clone_from(&placed);
        glazed.contrast = glass.contrast;
        glazed.backdrop.commit.increment();
    }
    glazed
        .ids
        .resize_with(placed.len().max(glazed.ids.len()), Id::new);
    // Bounded with its surface, as while its workspace slides.
    let bounds = match &elements[index] {
        OutputElement::Bounded(bounded) => Some(bounded.bounds()),
        _ => None,
    };
    let bound = |element| match bounds {
        Some(bounds) => OutputElement::Bounded(Bounded::new(element, bounds)),
        None => element,
    };
    // Topmost first, and a shape added later is over those before it.
    let panes: Vec<OutputElement> = placed
        .iter()
        .zip(&glazed.ids)
        .rev()
        .map(|(shape, id)| {
            let pane = OutputElement::Glass(GlassElement {
                id: id.clone(),
                commit: glazed.backdrop.commit,
                program: shaders.pane.clone(),
                blur: glazed.backdrop.blurred().clone(),
                area: glazed.backdrop.area,
                shape: *shape,
                contrast: glass.contrast,
                clarity: clarity as f32,
                white,
            });
            bound(pane)
        })
        .collect();
    let added = panes.len();
    elements.splice(index + 1..=index, panes);
    added
}

fn find(
    surface: &WlSurface,
    output: &Output,
    elements: &[OutputElement],
    scale: Scale<f64>,
) -> Option<Found> {
    let glass = glass_of(surface)?;
    let id = Id::from_wayland_resource(surface);
    let index = elements.iter().position(|element| *element.id() == id)?;
    let view = with_renderer_surface_state(surface, |state| state.view()).flatten()?;
    let walled = layer_map_for_output(output)
        .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
        .is_some_and(|layer| layer.namespace() == WALLED);
    place(
        index,
        &elements[index],
        glass,
        Point::default(),
        view.dst.to_f64(),
        scale,
    )
    .map(|found| Found { walled, ..found })
}

fn find_pictured(
    pictured: &Pictured<'_>,
    elements: &[OutputElement],
    scale: Scale<f64>,
) -> Option<Found> {
    let index = elements
        .iter()
        .position(|element| element.id() == pictured.id)?;
    place(
        index,
        &elements[index],
        pictured.glass.clone(),
        pictured.surface,
        pictured.size,
        scale,
    )
}

fn place(
    index: usize,
    element: &OutputElement,
    glass: Glass,
    surface: Point<i32, Logical>,
    size: Size<f64, Logical>,
    scale: Scale<f64>,
) -> Option<Found> {
    if size.w <= 0.0 || size.h <= 0.0 {
        return None;
    }
    let geometry = element.geometry(scale).to_f64();
    let stretch = (geometry.size.w / size.w, geometry.size.h / size.h);
    let alpha = element.alpha();
    let placed = glass
        .shapes
        .iter()
        .map(|shape| {
            let rect = shape.rect.to_f64();
            let (x, y) = (
                f64::from(surface.x) + rect.loc.x,
                f64::from(surface.y) + rect.loc.y,
            );
            Placed {
                rect: Rectangle::new(
                    (
                        geometry.loc.x + x * stretch.0,
                        geometry.loc.y + y * stretch.1,
                    )
                        .into(),
                    (rect.size.w * stretch.0, rect.size.h * stretch.1).into(),
                ),
                radii: shape
                    .radii
                    .map(|radius| f64::from(radius) * stretch.0.min(stretch.1)),
                opacity: shape.opacity * alpha,
            }
        })
        .collect();
    Some(Found {
        index,
        glass,
        placed,
        walled: false,
    })
}

/// A picture blurred as glass blurs what is behind it, at half its size and
/// encoded again, for what shows behind the overview's cards.
///
/// # Errors
/// When the GPU refuses a texture or a pass.
pub fn frosted(
    renderer: &mut GlesRenderer,
    shaders: &GlassShaders,
    picture: &GlesTexture,
) -> Result<GlesTexture, GlesError> {
    let size = picture.size();
    let mut chain = Chain::new(
        renderer,
        (size.w, size.h).into(),
        WALLPAPER_FROST,
        1.0,
        false,
    )?;
    chain.blur(renderer, shaders, picture)?;
    let blurred = chain.blurred();
    let half = blurred.size();
    let mut encoded: GlesTexture = renderer.create_buffer(Fourcc::Abgr8888, half)?;
    let whole = Rectangle::from_size(Size::<i32, Physical>::from((half.w, half.h)));
    let flat = (f64::from(half.w), f64::from(half.h));
    let mut target = renderer.bind(&mut encoded)?;
    let mut frame = renderer.render(&mut target, whole.size, Transform::Normal)?;
    frame.clear(Color32F::TRANSPARENT, &[whole])?;
    frame.render_texture_from_to(
        blurred,
        Rectangle::from_size(half.to_f64()),
        whole,
        &[whole],
        &[],
        Transform::Normal,
        1.0,
        Some(&shaders.pane),
        &pane_uniforms(
            whole.size.to_f64(),
            (0.0, 0.0),
            flat,
            [0.0; 4],
            Contrast::None,
            0.0,
            1.0,
        ),
    )?;
    let _ = frame.finish()?;
    drop(target);
    Ok(encoded)
}

fn grown(rect: Rectangle<i32, Physical>, by: i32) -> Rectangle<i32, Physical> {
    Rectangle::new(
        (rect.loc.x - by, rect.loc.y - by).into(),
        (rect.size.w + 2 * by, rect.size.h + 2 * by).into(),
    )
}

fn evened(
    area: Rectangle<i32, Physical>,
    unit: i32,
    limit: Rectangle<i32, Physical>,
) -> Rectangle<i32, Physical> {
    let span = |start: i32, size: i32, low: i32, length: i32| {
        let wanted = ((size + unit - 1) / unit * unit).min(length);
        let start = (start - (wanted - size) / 2).clamp(low, low + length - wanted);
        (start, wanted)
    };
    let (x, w) = span(area.loc.x, area.size.w, limit.loc.x, limit.size.w);
    let (y, h) = span(area.loc.y, area.size.h, limit.loc.y, limit.size.h);
    Rectangle::new((x, y).into(), (w, h).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evened_areas_halve_evenly_and_stay_on_the_output() {
        let output = Rectangle::from_size((800, 500).into());
        let area = evened(Rectangle::new((5, 7).into(), (100, 30).into()), 16, output);
        assert_eq!(area.size, (112, 32).into());
        assert!(output.contains_rect(area));

        let at_edge = evened(Rectangle::new((780, 0).into(), (20, 20).into()), 16, output);
        assert_eq!(at_edge, Rectangle::new((768, 0).into(), (32, 32).into()));
    }

    #[test]
    fn clearer_glass_is_halved_fewer_times_and_spreads_less() {
        let near = |(halvings, spread): (u32, f32), wanted: (u32, f32)| {
            halvings == wanted.0 && (spread - wanted.1).abs() < 1e-6
        };
        assert!(near(thinned(4, 0.0), (4, 1.0)));
        assert!(near(thinned(4, 0.5), (4, 2f32.powf(-0.75))));
        assert!(near(thinned(4, 1.0), (3, 2f32.powf(-0.5))));
        // Never less than one halving, and no clearer than the clearest.
        assert!(near(thinned(1, 1.0), (1, 1.0)));
        assert!(near(thinned(4, 3.0), (3, 2f32.powf(-0.5))));
    }

    #[test]
    fn an_output_too_small_to_even_takes_all_of_it() {
        let output = Rectangle::from_size((50, 50).into());
        let area = evened(output, 64, output);
        assert_eq!(area, output);
    }
}
