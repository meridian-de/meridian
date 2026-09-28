//! Glass: what is behind a surface's glass is drawn again on its own, as
//! much of it as the blur reaches, halved a few times and doubled back, and
//! shown under the surface.

use std::collections::HashMap;

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, Frame, Offscreen, Renderer, Texture,
            damage::{self, OutputDamageTracker},
            element::{
                Element, Id, Kind, RenderElement, UnderlyingStorage,
                utils::{Relocate, RelocateRenderElement},
            },
            gles::{
                GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture, Uniform,
                UniformName, UniformType,
            },
            utils::{CommitCounter, with_renderer_surface_state},
        },
    },
    output::Output,
    reexports::wayland_server::{Resource, protocol::wl_surface::WlSurface},
    utils::{
        Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform, user_data::UserDataMap,
    },
};

use super::{OutputElement, bounded::Bounded};
use crate::glass::{Contrast, Glass, glass_of};

const SAMPLED: &str = include_str!("shaders/sampled.glsl");
const COVERAGE: &str = include_str!("shaders/coverage.glsl");
const DITHER: &str = include_str!("shaders/dither.glsl");
/// What is behind is drawn this much further out than the blur reaches, so
/// that glass growing a little, as a dock does while its icons grow, keeps
/// what it has.
const SLACK: i32 = 32;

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
        let source = |source: &str| {
            source
                .replace("//_SAMPLED_", SAMPLED)
                .replace("//_COVERAGE_", COVERAGE)
                .replace("//_DITHER_", DITHER)
        };
        let texel = [UniformName::new("texel", UniformType::_2f)];
        let down = |defines: &str| {
            source(include_str!("shaders/blur_down.frag")).replace("//_FIRST_", defines)
        };
        Ok(Self {
            first: renderer.compile_custom_texture_shader(down("#define FIRST"), &texel)?,
            down: renderer.compile_custom_texture_shader(down(""), &texel)?,
            up: renderer.compile_custom_texture_shader(
                source(include_str!("shaders/blur_up.frag")),
                &texel,
            )?,
            pane: renderer.compile_custom_texture_shader(
                source(include_str!("shaders/glass.frag")),
                &[
                    UniformName::new("blur_size", UniformType::_2f),
                    UniformName::new("shape_origin", UniformType::_2f),
                    UniformName::new("shape_size", UniformType::_2f),
                    UniformName::new("radius", UniformType::_1f),
                    UniformName::new("contrast", UniformType::_1f),
                ],
            )?,
        })
    }
}

/// What an output keeps of the glass on it from frame to frame, by the
/// element it is under.
#[derive(Debug, Default)]
pub struct Panes {
    backdrops: HashMap<Id, Backdrop>,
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

#[derive(Debug)]
struct Backdrop {
    area: Rectangle<i32, Physical>,
    frost: u32,
    damage: OutputDamageTracker,
    behind: GlesTexture,
    drawn: bool,
    steps: Vec<GlesTexture>,
    commit: CommitCounter,
    ids: Vec<Id>,
    shown: Vec<Placed>,
    contrast: Contrast,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Placed {
    rect: Rectangle<f64, Physical>,
    radius: f64,
    opacity: f32,
}

struct Found {
    index: usize,
    glass: Glass,
    placed: Vec<Placed>,
}

fn reach(frost: u32) -> i32 {
    2 << frost
}

/// Puts the blur of what is behind each glass surface, and each picture of
/// one, among the elements right under it, bottom first, so that glass over
/// glass shows it blurred.
#[allow(clippy::too_many_arguments)]
pub fn frost(
    renderer: &mut GlesRenderer,
    shaders: &GlassShaders,
    output: &Output,
    glazed: &[WlSurface],
    pictured: &[Pictured<'_>],
    clear: Color32F,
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
        .filter_map(|surface| find(surface, elements, scale))
        .chain(
            pictured
                .iter()
                .filter_map(|pictured| find_pictured(pictured, elements, scale)),
        )
        .collect();
    found.sort_by_key(|found| std::cmp::Reverse(found.index));
    panes
        .backdrops
        .retain(|key, _| found.iter().any(|found| elements[found.index].id() == key));

    for Found {
        index,
        glass,
        placed,
    } in found
    {
        let key = elements[index].id().clone();
        let Some(bounds) = placed
            .iter()
            .map(|shape| shape.rect.to_i32_up::<i32>())
            .reduce(Rectangle::merge)
        else {
            continue;
        };
        let reach = reach(glass.frost);
        let Some(needed) = grown(bounds, reach).intersection(whole) else {
            continue;
        };
        let fits = panes.backdrops.get(&key).is_some_and(|backdrop| {
            backdrop.frost == glass.frost && backdrop.area.contains_rect(needed)
        });
        if !fits {
            let Some(area) = grown(needed, SLACK).intersection(whole) else {
                continue;
            };
            let area = evened(area, 1 << glass.frost, whole);
            match Backdrop::new(renderer, area, glass.frost, scale) {
                Ok(backdrop) => {
                    panes.backdrops.insert(key.clone(), backdrop);
                }
                Err(error) => {
                    tracing::warn!("cannot draw glass: {error}");
                    continue;
                }
            }
        }
        let Some(backdrop) = panes.backdrops.get_mut(&key) else {
            continue;
        };
        if let Err(error) = backdrop.update(renderer, shaders, &elements[index + 1..], clear) {
            tracing::warn!("cannot blur what is behind glass: {error}");
            continue;
        }
        if backdrop.shown != placed || backdrop.contrast != glass.contrast {
            backdrop.shown.clone_from(&placed);
            backdrop.contrast = glass.contrast;
            backdrop.commit.increment();
        }
        backdrop
            .ids
            .resize_with(placed.len().max(backdrop.ids.len()), Id::new);
        // Bounded with its surface, as while its workspace slides.
        let bounds = match &elements[index] {
            OutputElement::Bounded(bounded) => Some(bounded.bounds()),
            _ => None,
        };
        let panes = placed.iter().zip(&backdrop.ids).map(|(shape, id)| {
            let pane = OutputElement::Glass(GlassElement {
                id: id.clone(),
                commit: backdrop.commit,
                program: shaders.pane.clone(),
                blur: backdrop.steps[0].clone(),
                area: backdrop.area,
                shape: *shape,
                contrast: glass.contrast,
            });
            match bounds {
                Some(bounds) => OutputElement::Bounded(Bounded::new(pane, bounds)),
                None => pane,
            }
        });
        let at = index + 1;
        elements.splice(at..at, panes.collect::<Vec<_>>());
    }
}

fn find(surface: &WlSurface, elements: &[OutputElement], scale: Scale<f64>) -> Option<Found> {
    let glass = glass_of(surface)?;
    let id = Id::from_wayland_resource(surface);
    let index = elements.iter().position(|element| *element.id() == id)?;
    let view = with_renderer_surface_state(surface, |state| state.view()).flatten()?;
    place(
        index,
        &elements[index],
        glass,
        Point::default(),
        view.dst.to_f64(),
        scale,
    )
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
                radius: f64::from(shape.radius) * stretch.0.min(stretch.1),
                opacity: shape.opacity * alpha,
            }
        })
        .collect();
    Some(Found {
        index,
        glass,
        placed,
    })
}

impl Backdrop {
    fn new(
        renderer: &mut GlesRenderer,
        area: Rectangle<i32, Physical>,
        frost: u32,
        scale: Scale<f64>,
    ) -> Result<Self, GlesError> {
        let mut texture = |format: Fourcc, size: Size<i32, Physical>| {
            renderer.create_buffer(format, (size.w.max(1), size.h.max(1)).into())
        };
        let mut steps = Vec::new();
        let mut step = area.size;
        for _ in 0..=frost {
            steps.push(texture(Fourcc::Abgr16161616f, step)?);
            step = ((step.w + 1) / 2, (step.h + 1) / 2).into();
        }
        Ok(Self {
            area,
            frost,
            damage: OutputDamageTracker::new(area.size, scale, Transform::Normal),
            behind: texture(Fourcc::Abgr8888, area.size)?,
            drawn: false,
            steps,
            commit: CommitCounter::default(),
            ids: Vec::new(),
            shown: Vec::new(),
            contrast: Contrast::None,
        })
    }

    fn update(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: &GlassShaders,
        below: &[OutputElement],
        clear: Color32F,
    ) -> Result<(), GlesError> {
        let offset = Point::from((-self.area.loc.x, -self.area.loc.y));
        let below: Vec<_> = below
            .iter()
            .map(|element| RelocateRenderElement::from_element(element, offset, Relocate::Relative))
            .collect();
        let age = usize::from(self.drawn);
        let mut target = renderer.bind(&mut self.behind)?;
        let drawn = self
            .damage
            .render_output(renderer, &mut target, age, &below, clear);
        self.drawn = drawn.is_ok();
        let changed = match drawn {
            Ok(result) => result.damage.is_some_and(|damage| !damage.is_empty()),
            Err(damage::Error::Rendering(error)) => return Err(error),
            Err(damage::Error::OutputNoMode(_)) => return Err(GlesError::UnknownSize),
        };
        drop(target);
        if changed {
            self.blur(renderer, shaders)?;
            self.commit.increment();
        }
        Ok(())
    }

    fn blur(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: &GlassShaders,
    ) -> Result<(), GlesError> {
        let mut from = self.behind.clone();
        for (index, step) in self.steps[1..].iter_mut().enumerate() {
            let program = if index == 0 {
                &shaders.first
            } else {
                &shaders.down
            };
            pass(renderer, program, &from, step)?;
            from = step.clone();
        }
        let doubled = self.steps.len() - 1;
        for step in self.steps[..doubled].iter_mut().rev() {
            pass(renderer, &shaders.up, &from, step)?;
            from = step.clone();
        }
        Ok(())
    }
}

const BACKDROP_FROST: u32 = 5;

/// A picture blurred as glass blurs what is behind it, at half its size,
/// for what shows behind the overview's cards.
///
/// # Errors
/// When the GPU refuses a texture or a pass.
pub fn frosted(
    renderer: &mut GlesRenderer,
    shaders: &GlassShaders,
    picture: &GlesTexture,
) -> Result<GlesTexture, GlesError> {
    let mut levels = Vec::new();
    let mut size = picture.size();
    for _ in 0..BACKDROP_FROST {
        size = ((size.w + 1) / 2, (size.h + 1) / 2).into();
        levels.push(
            renderer.create_buffer(Fourcc::Abgr16161616f, (size.w.max(1), size.h.max(1)).into())?,
        );
    }
    let mut from = picture.clone();
    for (index, level) in levels.iter_mut().enumerate() {
        let program = if index == 0 {
            &shaders.first
        } else {
            &shaders.down
        };
        pass(renderer, program, &from, level)?;
        from = level.clone();
    }
    let doubled = levels.len() - 1;
    for level in levels[..doubled].iter_mut().rev() {
        pass(renderer, &shaders.up, &from, level)?;
        from = level.clone();
    }
    let size = from.size();
    let mut encoded: GlesTexture =
        renderer.create_buffer(Fourcc::Abgr8888, (size.w.max(1), size.h.max(1)).into())?;
    let whole = Rectangle::from_size(Size::<i32, Physical>::from((size.w, size.h)));
    let mut target = renderer.bind(&mut encoded)?;
    let mut frame = renderer.render(&mut target, whole.size, Transform::Normal)?;
    frame.clear(Color32F::TRANSPARENT, &[whole])?;
    frame.render_texture_from_to(
        &from,
        Rectangle::from_size(size.to_f64()),
        whole,
        &[whole],
        &[],
        Transform::Normal,
        1.0,
        Some(&shaders.pane),
        &[
            Uniform::new("blur_size", (size.w as f32, size.h as f32)),
            Uniform::new("shape_origin", (0.0_f32, 0.0_f32)),
            Uniform::new("shape_size", (size.w as f32, size.h as f32)),
            Uniform::new("radius", 0.0_f32),
            Uniform::new("contrast", 0.0_f32),
        ],
    )?;
    let _ = frame.finish()?;
    drop(target);
    Ok(encoded)
}

fn pass(
    renderer: &mut GlesRenderer,
    program: &GlesTexProgram,
    from: &GlesTexture,
    into: &mut GlesTexture,
) -> Result<(), GlesError> {
    let source = from.size();
    let size = into.size();
    let whole = Rectangle::from_size(Size::<i32, Physical>::from((size.w, size.h)));
    let mut target = renderer.bind(into)?;
    let mut frame = renderer.render(&mut target, whole.size, Transform::Normal)?;
    frame.clear(Color32F::TRANSPARENT, &[whole])?;
    frame.render_texture_from_to(
        from,
        Rectangle::from_size(source.to_f64()),
        whole,
        &[whole],
        &[],
        Transform::Normal,
        1.0,
        Some(program),
        &[Uniform::new(
            "texel",
            (1.0 / source.w as f32, 1.0 / source.h as f32),
        )],
    )?;
    let _ = frame.finish()?;
    Ok(())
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

/// The blur behind one shape of glass.
#[derive(Debug, Clone)]
pub struct GlassElement {
    id: Id,
    commit: CommitCounter,
    program: GlesTexProgram,
    blur: GlesTexture,
    area: Rectangle<i32, Physical>,
    shape: Placed,
    contrast: Contrast,
}

impl Element for GlassElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        let geometry = self.geometry(Scale::from(1.0));
        Rectangle::new(
            (
                f64::from(geometry.loc.x - self.area.loc.x),
                f64::from(geometry.loc.y - self.area.loc.y),
            )
                .into(),
            (f64::from(geometry.size.w), f64::from(geometry.size.h)).into(),
        )
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.shape.rect.to_i32_up()
    }

    fn alpha(&self) -> f32 {
        self.shape.opacity
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for GlassElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let origin = self.shape.rect.loc - self.area.loc.to_f64();
        let contrast: f32 = match self.contrast {
            Contrast::None => 0.0,
            Contrast::Dark => 1.0,
            Contrast::Light => 2.0,
        };
        frame.render_texture_from_to(
            &self.blur,
            src,
            dst,
            damage,
            &[],
            Transform::Normal,
            self.shape.opacity,
            Some(&self.program),
            &[
                Uniform::new(
                    "blur_size",
                    (self.area.size.w as f32, self.area.size.h as f32),
                ),
                Uniform::new("shape_origin", (origin.x as f32, origin.y as f32)),
                Uniform::new(
                    "shape_size",
                    (self.shape.rect.size.w as f32, self.shape.rect.size.h as f32),
                ),
                Uniform::new("radius", self.shape.radius as f32),
                Uniform::new("contrast", contrast),
            ],
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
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
    fn an_output_too_small_to_even_takes_all_of_it() {
        let output = Rectangle::from_size((50, 50).into());
        let area = evened(output, 64, output);
        assert_eq!(area, output);
    }
}
