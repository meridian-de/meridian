//! Glass: what is behind a surface's glass is drawn again on its own, as
//! far out as the blur reaches, blurred, and shown under the surface cut to
//! each shape it asked for. The overview's blurred wallpaper goes through
//! the same blur.

pub(super) use meridian_renderer::glass::chain;
use meridian_renderer::glass::{backdrop, gauge, pane};

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use foldhash::HashMap;

use meridian_vulkan::{Renderer, Texture, VulkanError};
use wayland_server::{Resource, protocol::wl_surface::WlSurface};

pub use self::pane::{Contrast, Placed, Shape};
use self::{
    backdrop::Backdrop,
    chain::Chain,
    gauge::{Gauge, Measure},
    pane::{Pane, pane_params},
};
use super::{OutputElement, Place, target::Target};
use crate::{
    canvas::with_canvas,
    compositor::with_states,
    geometry::{Logical, Physical, Point, Rectangle, Scale, Size},
    glass::{CardGlass, Glass, MOST_FROST, glass_of},
    layers::map_of,
    outputs::Output,
    renderer::{self, programs::glass},
    scene::{self, Id},
    window::WindowId,
};

/// What is behind is drawn this much further out than the blur reaches, so
/// that glass growing a little, as a dock does while its icons grow, keeps
/// what it has.
const SLACK: i32 = 32;
const SPARE_FOR: Duration = Duration::from_secs(30);
pub(super) const WALLPAPER_FROST: u32 = 5;
const CLEAREST: f64 = 1.5;

/// What an output keeps of the glass on it from frame to frame, by the
/// element of the surface it is under.
#[derive(Debug, Default)]
pub struct Panes {
    surfaces: HashMap<Id, Glazed>,
    spare: Option<(Backdrop, Instant)>,
    /// What is behind each canvas measured, by the canvas' floor.
    gauges: HashMap<Id, Gauge>,
    tints: HashMap<Id, Gauge>,
    edges: HashMap<(WindowId, Along), (Gauge, u64)>,
    handle: Option<Gauge>,
    /// Home on a Mobile display while an app covers part of it, and kept
    /// as long as a backdrop of glass gone once home shows whole.
    pub home: Option<super::receded::Picture>,
}

impl Panes {
    /// When a gauge wants a frame, to read or to take up its reading.
    pub fn gauge_due(&self) -> Option<Instant> {
        self.gauges
            .values()
            .chain(self.tints.values())
            .chain(self.edges.values().map(|(gauge, _)| gauge))
            .chain(&self.handle)
            .filter_map(Gauge::due)
            .min()
    }

    /// When the first of the backdrop of glass gone and the picture of home
    /// no longer receding is let go of, if one is kept.
    pub fn spare_until(&self) -> Option<Instant> {
        self.spare
            .as_ref()
            .map(|(_, since)| *since)
            .into_iter()
            .chain(self.home.as_ref().and_then(|home| home.left))
            .min()
            .map(|since| since + SPARE_FOR)
    }

    /// Lets go of the backdrop of glass gone and the picture of home no
    /// longer receding once each was kept its while.
    pub fn let_go_of_spare(&mut self, now: Instant) {
        let over = |since: Instant| now.saturating_duration_since(since) >= SPARE_FOR;
        self.spare.take_if(|(_, since)| over(*since));
        self.home.take_if(|home| home.left.is_some_and(over));
    }

    pub fn let_go_of_spare_at_once(&mut self) {
        self.spare = None;
        self.home.take_if(|home| home.left.is_some());
    }

    fn keep(&mut self, backdrop: Backdrop, now: Instant) {
        if self
            .spare
            .as_ref()
            .is_none_or(|(spare, _)| pixels(spare.area) <= pixels(backdrop.area))
        {
            self.spare = Some((backdrop, now));
        }
    }

    fn fit(
        &mut self,
        renderer: &mut Renderer,
        key: Id,
        needed: Rectangle<i32, Physical>,
        whole: Rectangle<i32, Physical>,
        blur: (u32, f32),
    ) -> Result<(), VulkanError> {
        let fits = self.surfaces.get(&key).is_some_and(|glazed| {
            let backdrop = &glazed.backdrop;
            (backdrop.halvings, backdrop.spread) == blur && backdrop.area.contains_rect(needed)
        });
        if fits {
            return Ok(());
        }
        let backdrop = if let Some(backdrop) = self.spare_for(needed, blur) {
            backdrop
        } else {
            let area = grown(needed, SLACK).intersection(whole).unwrap_or(needed);
            Backdrop::new(renderer, evened(area, 1 << blur.0, whole), blur)?
        };
        let glazed = Glazed {
            backdrop,
            ids: Vec::new(),
            insides: Vec::new(),
        };
        if let Some(outgrown) = self.surfaces.insert(key, glazed) {
            self.keep(outgrown.backdrop, Instant::now());
        }
        Ok(())
    }

    fn spare_for(
        &mut self,
        needed: Rectangle<i32, Physical>,
        blur: (u32, f32),
    ) -> Option<Backdrop> {
        let (backdrop, _) = self.spare.take_if(|(spare, _)| {
            (spare.halvings, spare.spread) == blur
                && spare.area.contains_rect(needed)
                && pixels(spare.area) <= 2 * pixels(needed)
        })?;
        Some(backdrop)
    }
}

fn pixels(area: Rectangle<i32, Physical>) -> i64 {
    i64::from(area.size.w) * i64::from(area.size.h)
}

#[derive(Debug)]
struct Glazed {
    backdrop: Backdrop,
    ids: Vec<Id>,
    insides: Vec<Id>,
}

/// A panel Meridian draws on glass itself, as Alt+Tab's, the snap layouts',
/// the performance numbers', the preview of where a window held at an edge
/// goes and the glass over home on a Mobile display are: its tint's
/// element, its glass and its size.
pub struct Panel<'a> {
    pub id: &'a Id,
    pub glass: Glass,
    pub size: Size<f64, Logical>,
    /// All it covers while it grows, in the output's pixels, so that what
    /// is behind is kept and blurred for all of it once.
    pub room: Option<Rectangle<i32, Physical>>,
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
            room: None,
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
            room: None,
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
                room: None,
            }
        });
    let size = crate::shell::output_area(output).size;
    let home = Panel {
        id: &shell.home_glass,
        glass: card.across(size),
        size: size.to_f64(),
        room: None,
    };
    let now = Instant::now();
    let snapping = shell
        .snapping
        .as_ref()
        .filter(|snapping| &snapping.output == output)
        .map(|snapping| {
            let size = snapping.preview(now).size;
            let place = Place {
                origin: crate::shell::output_area(output).loc,
                scale: Scale::from(output.current_scale()),
                area: None,
            };
            Panel {
                id: &snapping.id,
                glass: card.under(size.to_i32_round(), crate::window::CORNER_RADIUS),
                size,
                room: Some(place.physical_rect(snapping.room()).to_i32_up()),
            }
        });
    let performance = shell.performance.panel.as_ref().map(|panel| {
        let size = panel.card_size();
        Panel {
            id: &panel.ids.tint,
            glass: card.under(size.to_i32_round(), crate::performance::RADIUS as i32),
            size,
            room: None,
        }
    });
    let rotate = shell.rotate_button.shown(output, now).map(|area| Panel {
        id: &shell.rotate_button.ids.fill,
        glass: card.under(
            area.size.to_i32_round(),
            (crate::rotation::SIZE / 2.0) as i32,
        ),
        size: area.size,
        room: None,
    });
    switchers
        .chain(layouts)
        .chain(scratchpad)
        .chain([home])
        .chain(snapping)
        .chain(performance)
        .chain(rotate)
        .collect()
}

/// The glass of a surface that is gone, on a picture of it: a menu that
/// fades as it closes.
pub struct Pictured<'a> {
    /// The picture's element.
    pub id: Id,
    pub glass: &'a Glass,
    /// Where the surface is in the picture, and the picture's size, both
    /// as it was taken.
    pub surface: Point<i32, Logical>,
    pub size: Size<f64, Logical>,
    pub room: Option<Rectangle<i32, Physical>>,
}

struct Found {
    index: usize,
    behind: usize,
    glass: Glass,
    placed: Vec<Placed>,
    room: Option<Rectangle<i32, Physical>>,
    walled: bool,
}

const WALLED: &str = "app-grid";

fn reach(halvings: u32) -> i32 {
    2 << halvings
}

/// Makes and lets go of what the most frosted glass across all of
/// `output` is drawn through, and a picture as large. The memory they took,
/// which the kernel clears as it first hands it out, stays kept for the
/// pictures after them, so the first overview or app grid to open does not
/// wait on it.
///
/// # Errors
/// When the GPU has no memory for them.
pub fn warm(renderer: &mut Renderer, output: &Output) -> Result<(), VulkanError> {
    let Some(size) = output.current_mode().map(|mode| mode.size) else {
        return Ok(());
    };
    let whole = Rectangle::from_size(output.current_transform().transform_size(size));
    Backdrop::new(renderer, whole, thinned(MOST_FROST, 0.0))?;
    renderer::picture(renderer, "group picture", (whole.size.w, whole.size.h))?;
    Ok(())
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

/// Puts the blur of what is behind each glass surface, each picture of one
/// and each pane of glass of a canvas among the elements right under it,
/// bottom first, so that glass over glass shows it blurred. The elements
/// from `wallpaper` on are the wallpaper.
#[expect(
    clippy::too_many_arguments,
    reason = "the renderer, the output and what lies under the glass"
)]
pub fn frost(
    renderer: &mut Renderer,
    (output, target): (&Output, &Target),
    (glazed, canvases): (&[WlSurface], &[WlSurface]),
    pictured: &[Pictured<'_>],
    mut wallpaper: usize,
    clear: [f32; 4],
    clarity: f64,
    panes: &mut Panes,
    elements: &mut Vec<OutputElement>,
) {
    let Some(size) = output.current_mode().map(|mode| mode.size) else {
        return;
    };
    let whole = Rectangle::from_size(output.current_transform().transform_size(size));
    let mut found: Vec<Found> = glazed
        .iter()
        .filter(|surface| surface.is_alive())
        .filter_map(|surface| find(surface, output, elements))
        .chain(
            pictured
                .iter()
                .filter_map(|pictured| find_pictured(pictured, elements)),
        )
        .chain(
            canvases
                .iter()
                .filter(|surface| surface.is_alive())
                .flat_map(|surface| find_in_canvas(surface, output, elements)),
        )
        .collect();
    found.sort_by_key(|found| std::cmp::Reverse(found.index));
    let now = Instant::now();
    let gone: Vec<Id> = panes
        .surfaces
        .keys()
        .filter(|key| !found.iter().any(|found| elements[found.index].id == **key))
        .copied()
        .collect();
    for key in gone {
        if let Some(glazed) = panes.surfaces.remove(&key) {
            panes.keep(glazed.backdrop, now);
        }
    }
    panes.let_go_of_spare(now);

    let mut found = VecDeque::from(found);
    while let Some(next) = found.pop_front() {
        let below = next.index < wallpaper;
        let index = next.index;
        let added = glaze(
            renderer, target, whole, clear, clarity, panes, elements, wallpaper, next,
        );
        if below {
            wallpaper += added;
        }
        // The panes went in under it: what is behind glass above that
        // reached past it starts that much further down.
        for above in &mut found {
            if above.behind > index {
                above.behind += added;
            }
        }
    }
}

/// Measures what is behind each canvas with a gauge on `output`, among
/// its `elements` before any glass goes in: the canvases to tell, and the
/// lightness to tell each.
pub fn gauge(
    renderer: &mut Renderer,
    output: &Output,
    canvases: &[WlSurface],
    clear: [f32; 4],
    panes: &mut Panes,
    elements: &[OutputElement],
) -> Vec<(WlSurface, u8)> {
    let Some(size) = output.current_mode().map(|mode| mode.size) else {
        return Vec::new();
    };
    let whole = Rectangle::from_size(output.current_transform().transform_size(size));
    let now = Instant::now();
    let mut seen = Vec::new();
    let mut told = Vec::new();
    for surface in canvases.iter().filter(|surface| surface.is_alive()) {
        let found = with_states(surface, |states| {
            with_canvas(states, |canvas| {
                let placed = canvas.model.gauge.as_ref()?.placed?;
                let floor = elements
                    .iter()
                    .position(|element| element.id == canvas.model.floor)?;
                Some((canvas.model.floor, floor, placed))
            })
            .flatten()
        });
        let Some((key, floor, placed)) = found else {
            continue;
        };
        let Some(area) = placed.to_i32_up().intersection(whole) else {
            continue;
        };
        seen.push(key);
        if panes
            .gauges
            .get(&key)
            .is_none_or(|gauge| gauge.area() != area)
        {
            match Gauge::new(renderer, area, Measure::Light) {
                Ok(gauge) => {
                    panes.gauges.insert(key, gauge);
                }
                Err(error) => {
                    tracing::warn!("cannot measure what is behind a canvas: {error}");
                    continue;
                }
            }
        }
        let Some(gauge) = panes.gauges.get_mut(&key) else {
            continue;
        };
        if let Some([light, ..]) = gauge.measure(renderer, &elements[floor + 1..], clear, now) {
            told.push((surface.clone(), light));
        }
    }
    panes.gauges.retain(|key, _| seen.contains(key));
    told
}

/// Reads the color along the top of the window each canvas on `output`
/// asks about, among its `elements` before any glass goes in, `rows`
/// telling which rows of which window, if any, a canvas' rectangle in the
/// layout is over: the canvases to tell, and what to tell each.
pub fn tint(
    renderer: &mut Renderer,
    output: &Output,
    canvases: &[WlSurface],
    (clear, elements): ([f32; 4], &[OutputElement]),
    panes: &mut Panes,
    rows: impl Fn(&WlSurface, Rectangle<f64, Logical>) -> Option<Rectangle<f64, Logical>>,
) -> Vec<(WlSurface, Option<[u8; 3]>)> {
    let Some(size) = output.current_mode().map(|mode| mode.size) else {
        return Vec::new();
    };
    let whole = Rectangle::from_size(output.current_transform().transform_size(size));
    let (scale, origin) = (output.current_scale(), output.current_location().to_f64());
    let now = Instant::now();
    let mut seen = Vec::new();
    let mut told = Vec::new();
    for surface in canvases.iter().filter(|surface| surface.is_alive()) {
        let found = with_states(surface, |states| {
            with_canvas(states, |canvas| {
                let placed = canvas.model.tint.as_ref()?.placed?;
                let floor = elements
                    .iter()
                    .position(|element| element.id == canvas.model.floor)?;
                Some((canvas.model.floor, floor, placed))
            })
            .flatten()
        });
        let Some((key, floor, placed)) = found else {
            continue;
        };
        let at = placed.to_logical(scale);
        let at = Rectangle::new(at.loc + origin, at.size);
        let area = rows(surface, at).and_then(|rows| {
            Rectangle::new(rows.loc - origin, rows.size)
                .to_physical_precise_round(scale)
                .intersection(whole)
        });
        let Some(area) = area else {
            told.push((surface.clone(), None));
            continue;
        };
        seen.push(key);
        if panes
            .tints
            .get(&key)
            .is_none_or(|gauge| gauge.area() != area)
        {
            match Gauge::new(renderer, area, Measure::Tint) {
                Ok(gauge) => {
                    panes.tints.insert(key, gauge);
                }
                Err(error) => {
                    tracing::warn!("cannot read the colour of a window: {error}");
                    continue;
                }
            }
        }
        let Some(gauge) = panes.tints.get_mut(&key) else {
            continue;
        };
        if let Some(color) = gauge.measure(renderer, &elements[floor + 1..], clear, now) {
            told.push((surface.clone(), Some(color)));
        }
    }
    panes.tints.retain(|key, _| seen.contains(key));
    told
}

/// Measures how light what is under the gesture handle is, `area` of the
/// output, among the `elements` drawn under it over `clear`: when a
/// reading is taken up and it moved. None of it is kept where `area` is
/// none, the handle not shown.
pub fn under_handle(
    renderer: &mut Renderer,
    clear: [f32; 4],
    panes: &mut Panes,
    area: Option<Rectangle<i32, Physical>>,
    elements: &[OutputElement],
) -> Option<u8> {
    let Some(area) = area else {
        panes.handle = None;
        return None;
    };
    if panes
        .handle
        .as_ref()
        .is_none_or(|gauge| gauge.area() != area)
    {
        match Gauge::new(renderer, area, Measure::Light) {
            Ok(gauge) => panes.handle = Some(gauge),
            Err(error) => {
                tracing::warn!("cannot measure what is under the gesture handle: {error}");
                return None;
            }
        }
    }
    let gauge = panes.handle.as_mut()?;
    gauge
        .measure(renderer, elements, clear, Instant::now())
        .map(|[light, ..]| light)
}

/// Which edge of a window a color is read along.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Along {
    Top,
    Bottom,
}

/// One window's edges to read: the rows along each with what the window,
/// drawn alone, shows near them, and its commits so far.
pub struct Edges {
    pub id: WindowId,
    pub rows: Vec<(Along, Rectangle<i32, Physical>, Vec<OutputElement>)>,
    pub commits: u64,
}

impl Panes {
    /// Whether window `id`'s edges `along` are to be drawn and read now:
    /// one never read, committed to since it was drawn, or with a reading
    /// of it due.
    pub fn edges_wanted(&self, id: WindowId, along: &[Along], commits: u64, now: Instant) -> bool {
        along.iter().any(|&along| {
            self.edges.get(&(id, along)).is_none_or(|(gauge, drawn)| {
                *drawn != commits || gauge.due().is_some_and(|due| due <= now)
            })
        })
    }

    /// Forgets the edges of windows other than those `held`.
    pub fn keep_edges(&mut self, held: &[(WindowId, Along)]) {
        self.edges.retain(|edge, _| held.contains(edge));
    }
}

/// Measures the color along each edge of each window `edges` gives, over
/// `clear`: the edges whose color changed, and to what.
pub fn window_edges(
    renderer: &mut Renderer,
    clear: [f32; 4],
    edges: Vec<Edges>,
    panes: &mut Panes,
) -> Vec<(WindowId, Along, [u8; 3])> {
    let now = Instant::now();
    let mut told = Vec::new();
    for window in edges {
        for (along, rows, elements) in window.rows {
            let key = (window.id, along);
            if panes
                .edges
                .get(&key)
                .is_none_or(|(gauge, _)| gauge.area() != rows)
            {
                match Gauge::new(renderer, rows, Measure::Tint) {
                    Ok(gauge) => {
                        panes.edges.insert(key, (gauge, window.commits));
                    }
                    Err(error) => {
                        tracing::warn!("cannot read the colour of a window: {error}");
                        continue;
                    }
                }
            }
            let Some((gauge, drawn)) = panes.edges.get_mut(&key) else {
                continue;
            };
            *drawn = window.commits;
            if let Some(color) = gauge.measure(renderer, &elements, clear, now) {
                told.push((window.id, along, color));
            }
        }
    }
    told
}

#[expect(
    clippy::too_many_arguments,
    reason = "the renderer, the output and what lies under the glass"
)]
fn glaze(
    renderer: &mut Renderer,
    target: &Target,
    whole: Rectangle<i32, Physical>,
    clear: [f32; 4],
    clarity: f64,
    panes: &mut Panes,
    elements: &mut Vec<OutputElement>,
    wallpaper: usize,
    Found {
        index,
        behind,
        glass,
        placed,
        walled,
        room,
    }: Found,
) -> usize {
    let key = elements[index].id;
    // Cut as its surface is, as while its workspace slides.
    let clip = elements[index].clip;
    let bound = |element: OutputElement| match clip {
        Some(clip) => element.clipped(clip),
        None => element,
    };
    let Some(bounds) = placed
        .iter()
        .map(|shape| shape.extent().to_i32_up())
        .chain(room)
        .reduce(Rectangle::merge)
    else {
        return 0;
    };
    let (halvings, spread) = thinned(glass.frost, clarity);
    let Some(needed) = grown(bounds, reach(halvings)).intersection(whole) else {
        return 0;
    };
    if let Err(error) = panes.fit(renderer, key, needed, whole, (halvings, spread)) {
        tracing::warn!("cannot draw glass: {error}");
        return 0;
    }
    let Some(glazed) = panes.surfaces.get_mut(&key) else {
        return 0;
    };
    let behind = if walled {
        &elements[wallpaper.max(index + 1)..]
    } else {
        &elements[behind..]
    };
    if let Err(error) = glazed.backdrop.update(renderer, behind, clear) {
        tracing::warn!("cannot blur what is behind glass: {error}");
        return 0;
    }
    glazed
        .ids
        .resize_with(placed.len().max(glazed.ids.len()), Id::new);
    glazed
        .insides
        .resize_with(placed.len().max(glazed.insides.len()), Id::new);
    // Topmost first, and a shape added later is over those before it.
    let backdrop = &glazed.backdrop;
    let panes: Vec<OutputElement> = placed
        .iter()
        .zip(glazed.ids.iter().zip(&glazed.insides))
        .rev()
        .flat_map(|(shape, (id, inside_id))| {
            Pane {
                id: *id,
                inside_id: *inside_id,
                blur: backdrop.blurred().clone(),
                history: backdrop.history.clone(),
                area: backdrop.area,
                shape: *shape,
                contrast: glass.contrast,
                clarity: clarity as f32,
                white: target.white(),
            }
            .elements()
            .into_iter()
            .map(bound)
        })
        .collect();
    let added = panes.len();
    elements.splice(index + 1..=index, panes);
    added
}

fn find(surface: &WlSurface, output: &Output, elements: &[OutputElement]) -> Option<Found> {
    let glass = glass_of(surface)?;
    let id = scene::surface_id(surface);
    let index = elements.iter().position(|element| element.id == id)?;
    let view = scene::view(surface)?;
    let walled = map_of(output)
        .layer_of(surface)
        .is_some_and(|layer| layer.namespace() == WALLED);
    place(
        index,
        &elements[index],
        glass,
        Point::default(),
        view.dst.to_f64(),
    )
    .map(|found| Found { walled, ..found })
}

fn find_in_canvas(surface: &WlSurface, output: &Output, elements: &[OutputElement]) -> Vec<Found> {
    let at = |id: Id| elements.iter().position(|element| element.id == id);
    let walled = map_of(output)
        .layer_of(surface)
        .is_some_and(|layer| layer.namespace() == WALLED);
    with_states(surface, |states| {
        with_canvas(states, |canvas| {
            let Some(floor) = at(canvas.model.floor) else {
                return Vec::new();
            };
            canvas
                .model
                .glass
                .iter()
                .filter_map(|pane| {
                    let index = at(pane.id)?;
                    Some(Found {
                        index,
                        behind: floor + 1,
                        glass: Glass {
                            shapes: Vec::new(),
                            contrast: pane.contrast,
                            frost: pane.frost,
                        },
                        placed: vec![Placed {
                            opacity: pane.placed.opacity * elements[index].alpha,
                            ..pane.placed
                        }],
                        room: None,
                        walled,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
    })
}

fn find_pictured(pictured: &Pictured<'_>, elements: &[OutputElement]) -> Option<Found> {
    let index = elements
        .iter()
        .position(|element| element.id == pictured.id)?;
    place(
        index,
        &elements[index],
        pictured.glass.clone(),
        pictured.surface,
        pictured.size,
    )
    .map(|found| Found {
        room: pictured.room,
        ..found
    })
}

fn place(
    index: usize,
    element: &OutputElement,
    glass: Glass,
    surface: Point<i32, Logical>,
    size: Size<f64, Logical>,
) -> Option<Found> {
    if size.w <= 0.0 || size.h <= 0.0 {
        return None;
    }
    let geometry = element.geometry.to_f64();
    let stretch = (geometry.size.w / size.w, geometry.size.h / size.h);
    let alpha = element.alpha;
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
        behind: index + 1,
        glass,
        placed,
        room: None,
        walled: false,
    })
}

/// A picture blurred as glass blurs what is behind it, at half its size and
/// encoded again, for what shows behind the overview's cards.
///
/// # Errors
/// When the GPU refuses a texture or a pass.
pub fn frosted(renderer: &mut Renderer, picture: &Texture) -> Result<Texture, VulkanError> {
    let (width, height) = picture.size();
    let size = Size::from((width.cast_signed(), height.cast_signed()));
    let mut chain = Chain::new(renderer, size, WALLPAPER_FROST, 1.0, false)?;
    chain.blur(renderer, picture, &[Rectangle::from_size(size)])?;
    let (width, height) = chain.blurred().size();
    let encoded = renderer::texture(
        renderer,
        "frosted wallpaper",
        (width.cast_signed(), height.cast_signed()),
    )?;
    encode(renderer, chain.blurred(), &encoded)?;
    Ok(encoded)
}

/// Draws `blurred`, in light, into `encoded`, as large, encoded again to be
/// drawn as a picture.
///
/// # Errors
/// When the GPU refuses the pass.
fn encode(
    renderer: &mut Renderer,
    blurred: &Texture,
    encoded: &Texture,
) -> Result<(), VulkanError> {
    let (width, height) = blurred.size();
    let size = Size::<f64, Physical>::from((f64::from(width), f64::from(height)));
    scene::pass(
        renderer,
        &glass::SHADER,
        &pane_params(
            size,
            (0.0, 0.0),
            (size.w, size.h),
            [0.0; 4],
            Contrast::None,
            0.0,
            1.0,
        ),
        Some(blurred),
        encoded,
    )?;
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
