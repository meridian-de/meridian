//! Glass: what is behind a surface's glass is drawn again on its own, as
//! far out as the blur reaches, blurred, and shown under the surface cut to
//! each shape it asked for. The overview's blurred wallpaper goes through
//! the same blur.

pub(super) use meridian_renderer::glass::chain;
use meridian_renderer::glass::{SLACK, backdrop, evened, gauge, grown, pane, reach, thinned};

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
    pane::{Optics, Pane, pane_params},
};
use super::{OutputElement, Place, target::Target};
use crate::{
    canvas::with_canvas,
    compositor::with_states,
    geometry::{Logical, Physical, Point, Rectangle, Scale, Size},
    glass::{CardGlass, Glass, glass_of},
    outputs::Output,
    renderer::{self, programs::glass},
    scene::{self, Id},
    window::WindowId,
};

const SPARE_FOR: Duration = Duration::from_secs(30);
pub(super) const WALLPAPER_FROST: u32 = 5;

/// What an output keeps of the glass on it from frame to frame, by the
/// element of the surface it is under.
#[derive(Debug, Default)]
pub struct Panes {
    surfaces: HashMap<Id, Glazed>,
    spare: Option<(Backdrop, Instant)>,
    /// What is behind each canvas measured, by the canvas' floor.
    gauges: HashMap<Id, Gauge>,
    tints: HashMap<Id, Gauge>,
    tops: HashMap<WindowId, (Gauge, u64)>,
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
            .chain(self.tops.values().map(|(gauge, _)| gauge))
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
        let kept = self
            .surfaces
            .get_mut(&key)
            .map(|glazed| &mut glazed.backdrop)
            .filter(|backdrop| (backdrop.halvings, backdrop.spread) == blur);
        if let Some(backdrop) = kept {
            if backdrop.area.contains_rect(needed) {
                return Ok(());
            }
            // Glass moving, as a window's does on its way into the
            // overview, takes its backdrop along while it is large enough.
            if let Some(area) = moved_over(backdrop.area.size, needed, whole) {
                backdrop.move_to(area);
                return Ok(());
            }
        }
        let outgrew = self
            .surfaces
            .get(&key)
            .is_some_and(|glazed| (glazed.backdrop.halvings, glazed.backdrop.spread) == blur);
        let backdrop = if let Some(backdrop) = self.spare_for(needed, blur) {
            backdrop
        } else {
            Backdrop::new(
                renderer,
                backdrop_area(needed, whole, blur.0, outgrew),
                blur,
            )?
        };
        let glazed = Glazed {
            backdrop,
            ids: Vec::new(),
            insides: Vec::new(),
            behinds: Vec::new(),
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

fn backdrop_area(
    needed: Rectangle<i32, Physical>,
    whole: Rectangle<i32, Physical>,
    halvings: u32,
    outgrew: bool,
) -> Rectangle<i32, Physical> {
    let (across, down) = if outgrew {
        (
            (needed.size.w / 8).max(SLACK),
            (needed.size.h / 8).max(SLACK),
        )
    } else {
        (SLACK, SLACK)
    };
    let room = Rectangle::new(
        (needed.loc.x - across, needed.loc.y - down).into(),
        (needed.size.w + 2 * across, needed.size.h + 2 * down).into(),
    );
    let area = room.intersection(whole).unwrap_or(needed);
    evened(area, 1 << halvings, whole)
}

fn moved_over(
    size: Size<i32, Physical>,
    needed: Rectangle<i32, Physical>,
    whole: Rectangle<i32, Physical>,
) -> Option<Rectangle<i32, Physical>> {
    if size.w < needed.size.w
        || size.h < needed.size.h
        || size.w > whole.size.w
        || size.h > whole.size.h
    {
        return None;
    }
    let span = |start: i32, length: i32, wanted: i32, low: i32, room: i32| {
        (start - (wanted - length) / 2).clamp(low, low + room - wanted)
    };
    let x = span(
        needed.loc.x,
        needed.size.w,
        size.w,
        whole.loc.x,
        whole.size.w,
    );
    let y = span(
        needed.loc.y,
        needed.size.h,
        size.h,
        whole.loc.y,
        whole.size.h,
    );
    let area = Rectangle::new((x, y).into(), size);
    area.contains_rect(needed).then_some(area)
}

fn pixels(area: Rectangle<i32, Physical>) -> i64 {
    i64::from(area.size.w) * i64::from(area.size.h)
}

#[derive(Debug)]
struct Glazed {
    backdrop: Backdrop,
    ids: Vec<Id>,
    insides: Vec<Id>,
    behinds: Vec<Id>,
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
    let look = &shell.desktop.look;
    let card = CardGlass::for_look(look);
    #[expect(clippy::cast_possible_truncation, reason = "a corner's radius")]
    let rounded = |radius: f64| look.rounded(radius).round() as i32;
    let switchers = [&shell.switcher, &shell.switcher_leaving]
        .into_iter()
        .flatten()
        .filter(|switcher| &switcher.output == output)
        .map(|switcher| Panel {
            id: &switcher.card.fill,
            glass: switcher.glass(look),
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
                rounded(crate::snap_layouts::PANEL_RADIUS),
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
                glass: card.under(
                    size.to_i32_round(),
                    rounded(f64::from(crate::window::CORNER_RADIUS)),
                ),
                size,
                room: Some(place.physical_rect(snapping.room()).to_i32_up()),
            }
        });
    let performance = shell.performance.panel.as_ref().map(|panel| {
        let size = panel.card_size();
        Panel {
            id: &panel.ids.tint,
            glass: card.under(size.to_i32_round(), rounded(crate::performance::RADIUS)),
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
    within: Option<Rectangle<i32, Physical>>,
}

/// Puts the blur of what is behind each glass surface, each picture of one
/// and each pane of glass of a canvas among the elements right under it,
/// bottom first, so that glass over glass shows it blurred.
#[expect(
    clippy::too_many_arguments,
    reason = "the renderer, the output and what lies under the glass"
)]
pub fn frost(
    renderer: &mut Renderer,
    (output, target): (&Output, &Target),
    (glazed, canvases): (&[WlSurface], &[WlSurface]),
    pictured: &[Pictured<'_>],
    clear: [f32; 4],
    optics: Optics,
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
        .filter_map(|surface| find(surface, elements))
        .chain(
            pictured
                .iter()
                .filter_map(|pictured| find_pictured(pictured, elements)),
        )
        .chain(
            canvases
                .iter()
                .filter(|surface| surface.is_alive())
                .flat_map(|surface| find_in_canvas(surface, elements)),
        )
        .collect();
    for shape in found.iter_mut().flat_map(|found| &mut found.placed) {
        shape.at_edge = at_edge(shape.rect, whole);
    }
    glaze_all(
        renderer,
        (target, whole),
        found,
        (clear, optics),
        panes,
        elements,
    );
}

fn at_edge(rect: Rectangle<f64, Physical>, whole: Rectangle<i32, Physical>) -> [bool; 4] {
    let whole = whole.to_f64();
    // Within the pixel the edge is blended in.
    let near = 0.5;
    [
        rect.loc.y <= whole.loc.y + near,
        rect.loc.x + rect.size.w >= whole.loc.x + whole.size.w - near,
        rect.loc.y + rect.size.h >= whole.loc.y + whole.size.h - near,
        rect.loc.x <= whole.loc.x + near,
    ]
}

/// As [`frost`], the elements of a window drawn alone into a picture
/// `size` large, on nothing: its glass shows what the window draws under
/// it, and nothing past it.
pub fn frost_alone(
    renderer: &mut Renderer,
    target: &Target,
    size: Size<i32, Physical>,
    (glazed, canvases): (&[WlSurface], &[WlSurface]),
    optics: Optics,
    elements: &mut Vec<OutputElement>,
) {
    let found: Vec<Found> = glazed
        .iter()
        .filter(|surface| surface.is_alive())
        .filter_map(|surface| find(surface, elements))
        .chain(
            canvases
                .iter()
                .filter(|surface| surface.is_alive())
                .flat_map(|surface| find_in_canvas(surface, elements)),
        )
        .collect();
    glaze_all(
        renderer,
        (target, Rectangle::from_size(size)),
        found,
        ([0.0; 4], optics),
        &mut Panes::default(),
        elements,
    );
}

fn glaze_all(
    renderer: &mut Renderer,
    (target, whole): (&Target, Rectangle<i32, Physical>),
    mut found: Vec<Found>,
    (clear, optics): ([f32; 4], Optics),
    panes: &mut Panes,
    elements: &mut Vec<OutputElement>,
) {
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
        let index = next.index;
        let added = glaze(
            renderer, target, whole, clear, optics, panes, elements, next,
        );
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

/// One window's top to read: its rows with what the window, drawn alone,
/// shows near them, and its commits so far.
pub struct Top {
    pub id: WindowId,
    pub rows: Rectangle<i32, Physical>,
    pub commits: u64,
    pub elements: Vec<OutputElement>,
}

impl Panes {
    /// Whether window `id`'s top is to be drawn and read now: never read,
    /// committed to since it was drawn, or with a reading of it due.
    pub fn top_wanted(&self, id: WindowId, commits: u64, now: Instant) -> bool {
        self.tops.get(&id).is_none_or(|(gauge, drawn)| {
            *drawn != commits || gauge.due().is_some_and(|due| due <= now)
        })
    }

    /// Forgets the tops of windows other than `held`.
    pub fn keep_tops(&mut self, held: &[WindowId]) {
        self.tops.retain(|id, _| held.contains(id));
    }
}

/// Measures the color along the top of each window `tops` gives, over
/// `clear`: the windows whose color changed, and to what.
pub fn window_tops(
    renderer: &mut Renderer,
    clear: [f32; 4],
    tops: Vec<Top>,
    panes: &mut Panes,
) -> Vec<(WindowId, [u8; 3])> {
    let now = Instant::now();
    let mut told = Vec::new();
    for top in tops {
        if panes
            .tops
            .get(&top.id)
            .is_none_or(|(gauge, _)| gauge.area() != top.rows)
        {
            match Gauge::new(renderer, top.rows, Measure::Tint) {
                Ok(gauge) => {
                    panes.tops.insert(top.id, (gauge, top.commits));
                }
                Err(error) => {
                    tracing::warn!("cannot read the colour of a window: {error}");
                    continue;
                }
            }
        }
        let Some((gauge, drawn)) = panes.tops.get_mut(&top.id) else {
            continue;
        };
        *drawn = top.commits;
        if let Some(color) = gauge.measure(renderer, &top.elements, clear, now) {
            told.push((top.id, color));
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
    optics: Optics,
    panes: &mut Panes,
    elements: &mut Vec<OutputElement>,
    Found {
        index,
        behind,
        glass,
        placed,
        room,
        within,
    }: Found,
) -> usize {
    // A window's glass blurs only what is within the window, and glass in
    // a group that cuts what is in it only what is within the cut: what is
    // round them is not behind it, and the blur runs on at their edges as
    // it is there.
    let whole = within
        .and_then(|within| within.intersection(whole))
        .unwrap_or(whole);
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
    let refraction = if glass.bends {
        optics.refraction as f32
    } else {
        0.0
    };
    let bend = placed
        .iter()
        .map(|shape| shape.bend_reach(refraction, optics.bend))
        .max()
        .unwrap_or(0);
    let (halvings, spread) = thinned(glass.frost, optics.clarity);
    let Some(needed) = grown(bounds, reach(halvings) + bend).intersection(whole) else {
        return 0;
    };
    if let Err(error) = panes.fit(renderer, key, needed, whole, (halvings, spread)) {
        tracing::warn!("cannot draw glass: {error}");
        return 0;
    }
    let Some(glazed) = panes.surfaces.get_mut(&key) else {
        return 0;
    };
    if let Err(error) = glazed.backdrop.update(renderer, &elements[behind..], clear) {
        tracing::warn!("cannot blur what is behind glass: {error}");
        return 0;
    }
    glazed
        .ids
        .resize_with(placed.len().max(glazed.ids.len()), Id::new);
    glazed
        .insides
        .resize_with(placed.len().max(glazed.insides.len()), Id::new);
    glazed
        .behinds
        .resize_with(placed.len().max(glazed.behinds.len()), Id::new);
    // Topmost first, and a shape added later is over those before it.
    let backdrop = &glazed.backdrop;
    let can_cull_behind =
        placed.len() == 1 && behind == index + 1 && clear[3] >= 1.0 && *target == Target::SDR;
    let panes: Vec<OutputElement> = placed
        .iter()
        .zip(glazed.ids.iter().zip(&glazed.insides).zip(&glazed.behinds))
        .rev()
        .flat_map(|(shape, ((id, inside_id), behind_id))| {
            let sharp_behind = (can_cull_behind && shape.opacity > 0.0 && shape.opacity < 1.0)
                .then(|| {
                    let (texture, history) = backdrop.behind();
                    (*behind_id, texture.clone(), history.clone())
                });
            Pane {
                id: *id,
                inside_id: *inside_id,
                blur: backdrop.blurred().clone(),
                history: backdrop.history.clone(),
                area: backdrop.area,
                shape: *shape,
                contrast: glass.contrast,
                clarity: optics.clarity as f32,
                refraction,
                bend: optics.bend,
                white: target.white(),
                behind: sharp_behind,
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

fn find(surface: &WlSurface, elements: &[OutputElement]) -> Option<Found> {
    let glass = glass_of(surface)?;
    let id = scene::surface_id(surface);
    let index = elements.iter().position(|element| element.id == id)?;
    let view = scene::view(surface)?;
    place(
        index,
        &elements[index],
        glass,
        Point::default(),
        view.dst.to_f64(),
    )
}

fn find_in_canvas(surface: &WlSurface, elements: &[OutputElement]) -> Vec<Found> {
    let at = |id: Id| elements.iter().position(|element| element.id == id);
    with_states(surface, |states| {
        with_canvas(states, |canvas| {
            canvas
                .model
                .glass
                .iter()
                .filter_map(|pane| {
                    let index = at(pane.id)?;
                    let window = canvas.model.window.map(Rectangle::to_i32_round);
                    let within = match (window, elements[index].clip) {
                        (Some(window), Some(cut)) => window.intersection(cut),
                        (window, cut) => window.or(cut),
                    };
                    Some(Found {
                        index,
                        behind: index + 1,
                        glass: Glass {
                            shapes: Vec::new(),
                            contrast: pane.contrast,
                            frost: pane.frost,
                            bends: true,
                        },
                        placed: vec![Placed {
                            opacity: pane.placed.opacity * elements[index].alpha,
                            ..pane.placed
                        }],
                        room: None,
                        within,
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
                fade: 0.0,
                scale: stretch.0.min(stretch.1),
                at_edge: [false; 4],
            }
        })
        .collect();
    Some(Found {
        index,
        behind: index + 1,
        glass,
        placed,
        room: None,
        within: None,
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
            ([0.0; 4], 0.0),
            Contrast::None,
            0.0,
            1.0,
        ),
        Some(blurred),
        encoded,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backdrops_taken(from: i32, to: i32) -> usize {
        let whole = Rectangle::from_size((2880, 1800).into());
        let mut area: Option<Rectangle<i32, Physical>> = None;
        let mut taken = 0;
        for width in (from..=to).step_by(2) {
            let needed = Rectangle::new(((2880 - width) / 2, 800).into(), (width, 160).into());
            if area.is_none_or(|area| !area.contains_rect(needed)) {
                area = Some(backdrop_area(needed, whole, 4, area.is_some()));
                taken += 1;
            }
        }
        taken
    }

    #[test]
    fn glass_growing_all_the_while_takes_a_backdrop_every_few_frames() {
        assert!(
            backdrops_taken(1500, 2100) <= 4,
            "{}",
            backdrops_taken(1500, 2100)
        );
    }

    #[test]
    fn a_backdrop_moved_holds_its_glass_within_the_output() {
        let whole = Rectangle::from_size((2880, 1800).into());
        let size = Size::from((400, 200));
        for needed in [
            Rectangle::new((1000, 900).into(), (300, 150).into()),
            Rectangle::new((2700, 1700).into(), (180, 100).into()),
            Rectangle::new((0, 0).into(), (400, 200).into()),
        ] {
            let area = moved_over(size, needed, whole).expect("room for it");
            assert_eq!(area.size, size);
            assert!(area.contains_rect(needed), "{area:?} {needed:?}");
            assert!(whole.contains_rect(area), "{area:?}");
        }
        let larger = Rectangle::new((0, 0).into(), (401, 200).into());
        assert_eq!(moved_over(size, larger, whole), None);
    }

    #[test]
    fn a_backdrop_holds_what_its_glass_needs_within_the_output() {
        let whole = Rectangle::from_size((2880, 1800).into());
        let needed = Rectangle::new((2700, 10).into(), (170, 100).into());
        for outgrew in [false, true] {
            let area = backdrop_area(needed, whole, 4, outgrew);
            assert!(area.contains_rect(needed));
            assert!(whole.contains_rect(area));
        }
    }
}
